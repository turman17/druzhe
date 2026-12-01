//! SQLite flow store: CRUD, versioned patches, lookup by name or URL, run metrics, JSON export.

use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use bagent_core::{Flow, Step};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use sqlx::{Sqlite, Transaction};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("flow not found: {0}")]
    NotFound(String),
    #[error("flow {id} is no longer at version {expected}")]
    VersionConflict { id: String, expected: u32 },
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// One replay run and what it cost. `healed_steps` counts steps that needed an LLM to recover.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunRecord {
    pub id: Option<i64>,
    pub flow_id: String,
    pub flow_version: u32,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub ok: bool,
    pub llm_calls: u32,
    pub tokens: u64,
    pub cost_usd: f64,
    pub healed_steps: u32,
    pub error: Option<String>,
}

/// Handle to the flow database. Cheap to clone; all clones share one pool.
#[derive(Clone)]
pub struct FlowStore {
    pool: SqlitePool,
}

type FlowRow = (String, String, u32, String, String, i64, i64);
type RunRow = (
    i64,
    String,
    u32,
    i64,
    Option<i64>,
    bool,
    u32,
    i64,
    f64,
    u32,
    Option<String>,
);

// sqlx 0.9 only takes `&'static str` SQL, so shared fragments are spliced with `concat!`.
macro_rules! select_flows {
    ($tail:literal) => {
        concat!(
            "SELECT id, name, version, url_patterns, vars, created_at, updated_at FROM flows ",
            $tail
        )
    };
}

impl FlowStore {
    /// Opens (creating if missing) a database such as `sqlite:///path/flows.db` and migrates it.
    pub async fn open(url: &str) -> Result<Self> {
        let opts = SqliteConnectOptions::from_str(url)?.create_if_missing(true);
        Self::connect(SqlitePoolOptions::new(), opts).await
    }

    /// Private in-memory database, for tests and throwaway runs.
    pub async fn in_memory() -> Result<Self> {
        // Each connection to :memory: is a separate database, so pin the pool to one
        // connection that never expires.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None);
        Self::connect(pool, SqliteConnectOptions::from_str("sqlite::memory:")?).await
    }

    async fn connect(pool: SqlitePoolOptions, opts: SqliteConnectOptions) -> Result<Self> {
        let pool = pool.connect_with(opts.foreign_keys(true)).await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }

    /// Stores a new flow at its own `version`. Fails if the id or name is taken.
    pub async fn insert(&self, flow: &Flow) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO flows (id, name, version, url_patterns, vars, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&flow.id)
        .bind(&flow.name)
        .bind(flow.version)
        .bind(serde_json::to_string(&flow.url_patterns)?)
        .bind(serde_json::to_string(&flow.vars)?)
        .bind(flow.created_at)
        .bind(flow.updated_at)
        .execute(&mut *tx)
        .await?;
        insert_steps(&mut tx, &flow.id, flow.version, &flow.steps).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn get(&self, id: &str) -> Result<Option<Flow>> {
        let row = self.flow_row(select_flows!("WHERE id = ?"), id).await?;
        self.hydrate(row, None).await
    }

    /// A past version's steps under the flow's current name, patterns and vars.
    pub async fn get_version(&self, id: &str, version: u32) -> Result<Option<Flow>> {
        let row = self.flow_row(select_flows!("WHERE id = ?"), id).await?;
        match row {
            Some(r) if (1..=r.2).contains(&version) => self.hydrate(Some(r), Some(version)).await,
            _ => Ok(None),
        }
    }

    pub async fn by_name(&self, name: &str) -> Result<Option<Flow>> {
        let row = self.flow_row(select_flows!("WHERE name = ?"), name).await?;
        self.hydrate(row, None).await
    }

    /// Flows with any URL pattern matching `url` (`*` matches any run of characters).
    pub async fn match_url(&self, url: &str) -> Result<Vec<Flow>> {
        let mut out = Vec::new();
        for f in self.list().await? {
            if f.url_patterns.iter().any(|p| glob_match(p, url)) {
                out.push(f);
            }
        }
        Ok(out)
    }

    pub async fn list(&self) -> Result<Vec<Flow>> {
        let rows: Vec<FlowRow> = sqlx::query_as(select_flows!("ORDER BY name"))
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.extend(self.hydrate(Some(r), None).await?);
        }
        Ok(out)
    }

    /// Replaces the steps as a new version; the previous version stays readable.
    pub async fn patch(&self, id: &str, steps: Vec<Step>) -> Result<Flow> {
        self.bump(id, None, &steps, None).await
    }

    /// Like `patch`, but only if the flow is still at `expected`; a concurrent edit or
    /// patch gives `VersionConflict` and nothing is written.
    pub async fn patch_if(&self, id: &str, expected: u32, steps: Vec<Step>) -> Result<Flow> {
        self.bump(id, Some(expected), &steps, None).await
    }

    /// `patch_if` that also replaces the URL patterns and vars, for re-recording a flow whose
    /// steps changed which vars they use.
    pub async fn replace_if(
        &self,
        id: &str,
        expected: u32,
        steps: Vec<Step>,
        url_patterns: &[String],
        vars: &[String],
    ) -> Result<Flow> {
        self.bump(id, Some(expected), &steps, Some((url_patterns, vars)))
            .await
    }

    async fn bump(
        &self,
        id: &str,
        expected: Option<u32>,
        steps: &[Step],
        meta: Option<(&[String], &[String])>,
    ) -> Result<Flow> {
        let mut tx = self.pool.begin().await?;
        // The bump is the transaction's first statement, so it takes the write lock at once:
        // no read-then-write race between concurrent patches.
        let version: Option<u32> = match expected {
            None => sqlx::query_scalar(
                "UPDATE flows SET version = version + 1, updated_at = MAX(updated_at, ?)
                 WHERE id = ? RETURNING version",
            )
            .bind(now())
            .bind(id),
            Some(v) => sqlx::query_scalar(
                "UPDATE flows SET version = version + 1, updated_at = MAX(updated_at, ?)
                 WHERE id = ? AND version = ? RETURNING version",
            )
            .bind(now())
            .bind(id)
            .bind(v),
        }
        .fetch_optional(&mut *tx)
        .await?;
        let Some(version) = version else {
            let exists: Option<u32> = sqlx::query_scalar("SELECT version FROM flows WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
            return Err(match (exists, expected) {
                (Some(_), Some(expected)) => StoreError::VersionConflict {
                    id: id.into(),
                    expected,
                },
                _ => StoreError::NotFound(id.into()),
            });
        };
        if let Some((patterns, vars)) = meta {
            sqlx::query("UPDATE flows SET url_patterns = ?, vars = ? WHERE id = ?")
                .bind(serde_json::to_string(patterns)?)
                .bind(serde_json::to_string(vars)?)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        insert_steps(&mut tx, id, version, steps).await?;
        tx.commit().await?;
        self.get_version(id, version)
            .await?
            .ok_or_else(|| StoreError::NotFound(id.into()))
    }

    /// Deletes the flow with all its versions and runs. Returns false if it did not exist.
    pub async fn delete(&self, id: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM flows WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Stores a run and returns its id; `run.id` is ignored.
    pub async fn record_run(&self, run: &RunRecord) -> Result<i64> {
        let res = sqlx::query(
            "INSERT INTO runs (flow_id, flow_version, started_at, finished_at, ok, llm_calls,
                               tokens, cost_usd, healed_steps, error)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&run.flow_id)
        .bind(run.flow_version)
        .bind(run.started_at)
        .bind(run.finished_at)
        .bind(run.ok)
        .bind(run.llm_calls)
        // SQLite integers are signed; no real run gets near i64::MAX tokens.
        .bind(i64::try_from(run.tokens).unwrap_or(i64::MAX))
        .bind(run.cost_usd)
        .bind(run.healed_steps)
        .bind(&run.error)
        .execute(&self.pool)
        .await?;
        Ok(res.last_insert_rowid())
    }

    /// Runs of a flow, oldest first.
    pub async fn runs(&self, flow_id: &str) -> Result<Vec<RunRecord>> {
        let rows: Vec<RunRow> = sqlx::query_as(
            "SELECT id, flow_id, flow_version, started_at, finished_at, ok, llm_calls, tokens,
                    cost_usd, healed_steps, error
             FROM runs WHERE flow_id = ? ORDER BY started_at, id",
        )
        .bind(flow_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| RunRecord {
                id: Some(r.0),
                flow_id: r.1,
                flow_version: r.2,
                started_at: r.3,
                finished_at: r.4,
                ok: r.5,
                llm_calls: r.6,
                tokens: u64::try_from(r.7).unwrap_or(0),
                cost_usd: r.8,
                healed_steps: r.9,
                error: r.10,
            })
            .collect())
    }

    /// The current version as pretty JSON of `bagent_core::Flow`.
    pub async fn export_json(&self, id: &str) -> Result<String> {
        let flow = self
            .get(id)
            .await?
            .ok_or_else(|| StoreError::NotFound(id.into()))?;
        Ok(serde_json::to_string_pretty(&flow)?)
    }

    /// Inserts a flow exported by `export_json`, keeping its id, version and timestamps.
    pub async fn import_json(&self, json: &str) -> Result<Flow> {
        let flow: Flow = serde_json::from_str(json)?;
        self.insert(&flow).await?;
        Ok(flow)
    }

    async fn flow_row(&self, sql: &'static str, value: &str) -> Result<Option<FlowRow>> {
        Ok(sqlx::query_as(sql)
            .bind(value)
            .fetch_optional(&self.pool)
            .await?)
    }

    async fn hydrate(&self, row: Option<FlowRow>, version: Option<u32>) -> Result<Option<Flow>> {
        let Some((id, name, current, url_patterns, vars, created_at, updated_at)) = row else {
            return Ok(None);
        };
        let version = version.unwrap_or(current);
        let raw: Vec<String> = sqlx::query_scalar(
            "SELECT step FROM steps WHERE flow_id = ? AND version = ? ORDER BY idx",
        )
        .bind(&id)
        .bind(version)
        .fetch_all(&self.pool)
        .await?;
        let steps = raw
            .iter()
            .map(|s| serde_json::from_str(s))
            .collect::<Result<_, _>>()?;
        Ok(Some(Flow {
            id,
            name,
            version,
            url_patterns: serde_json::from_str(&url_patterns)?,
            vars: serde_json::from_str(&vars)?,
            steps,
            created_at,
            updated_at,
        }))
    }
}

async fn insert_steps(
    tx: &mut Transaction<'_, Sqlite>,
    flow_id: &str,
    version: u32,
    steps: &[Step],
) -> Result<()> {
    for (idx, step) in steps.iter().enumerate() {
        sqlx::query("INSERT INTO steps (flow_id, version, idx, step) VALUES (?, ?, ?, ?)")
            .bind(flow_id)
            .bind(version)
            .bind(i64::try_from(idx).unwrap_or(i64::MAX))
            .bind(serde_json::to_string(step)?)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// `*` matches any run of characters (including `/`); everything else is literal.
fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    // Last `*` seen and the text position it is currently absorbing up to; lets us backtrack.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::{Action, Locator, Postcondition, Target};

    fn step(css: &str) -> Step {
        Step {
            action: Action::Click {
                target: Target::Locator(Locator::css(css)),
            },
            locators: vec![Locator::role("button", "Go"), Locator::css(css)],
            postcondition: Some(Postcondition::UrlMatches("*/done".into())),
            irreversible: false,
            note: None,
        }
    }

    fn flow(id: &str, name: &str, patterns: &[&str]) -> Flow {
        Flow {
            id: id.into(),
            name: name.into(),
            version: 1,
            url_patterns: patterns.iter().map(|p| p.to_string()).collect(),
            vars: vec!["cv".into()],
            steps: vec![step("#a"), step("#b")],
            created_at: 1_764_547_200,
            updated_at: 1_764_547_200,
        }
    }

    async fn store() -> FlowStore {
        FlowStore::in_memory().await.unwrap()
    }

    #[test]
    fn glob_matches_stars_anywhere() {
        assert!(glob_match("https://x.test/*", "https://x.test/a/b"));
        assert!(glob_match(
            "*/confirmation",
            "https://x.test/jobs/1/confirmation"
        ));
        assert!(glob_match(
            "https://*.x.test/*/edit",
            "https://a.x.test/doc/9/edit"
        ));
        assert!(glob_match("exact", "exact"));
        assert!(!glob_match("exact", "exactly"));
        assert!(!glob_match(
            "https://x.test/*/edit",
            "https://x.test/doc/view"
        ));
    }

    #[tokio::test]
    async fn insert_then_get_returns_same_flow() {
        let s = store().await;
        let f = flow("f1", "apply", &["https://x.test/*"]);
        s.insert(&f).await.unwrap();
        assert_eq!(s.get("f1").await.unwrap(), Some(f));
        assert_eq!(s.get("nope").await.unwrap(), None);
    }

    #[tokio::test]
    async fn duplicate_name_is_rejected() {
        let s = store().await;
        s.insert(&flow("f1", "apply", &[])).await.unwrap();
        assert!(s.insert(&flow("f2", "apply", &[])).await.is_err());
    }

    #[tokio::test]
    async fn lookup_by_name() {
        let s = store().await;
        s.insert(&flow("f1", "apply", &[])).await.unwrap();
        s.insert(&flow("f2", "login", &[])).await.unwrap();
        assert_eq!(
            s.by_name("login").await.unwrap().map(|f| f.id),
            Some("f2".into())
        );
        assert_eq!(s.by_name("missing").await.unwrap(), None);
    }

    #[tokio::test]
    async fn lookup_by_url_pattern() {
        let s = store().await;
        s.insert(&flow(
            "gh",
            "greenhouse",
            &["https://boards.greenhouse.io/*/jobs/*"],
        ))
        .await
        .unwrap();
        s.insert(&flow("lv", "lever", &["https://jobs.lever.co/*"]))
            .await
            .unwrap();
        let ids = |v: Vec<Flow>| v.into_iter().map(|f| f.id).collect::<Vec<_>>();
        assert_eq!(
            ids(s
                .match_url("https://boards.greenhouse.io/acme/jobs/42")
                .await
                .unwrap()),
            vec!["gh"]
        );
        assert_eq!(
            ids(s.match_url("https://jobs.lever.co/acme/1").await.unwrap()),
            vec!["lv"]
        );
        assert!(
            s.match_url("https://boards.greenhouse.io/acme")
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn patch_bumps_version_and_keeps_history() {
        let s = store().await;
        let f = flow("f1", "apply", &[]);
        s.insert(&f).await.unwrap();
        let patched = s.patch("f1", vec![step("#c")]).await.unwrap();
        assert_eq!(patched.version, 2);
        assert_eq!(patched.steps, vec![step("#c")]);
        assert!(patched.updated_at >= f.updated_at);
        assert_eq!(s.get("f1").await.unwrap(), Some(patched));
        assert_eq!(
            s.get_version("f1", 1).await.unwrap().map(|v| v.steps),
            Some(f.steps)
        );
    }

    #[tokio::test]
    async fn patch_missing_flow_is_not_found() {
        let s = store().await;
        assert!(matches!(
            s.patch("nope", vec![]).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn patch_if_rejects_a_stale_version() {
        let s = store().await;
        let f = flow("f1", "apply", &[]);
        s.insert(&f).await.unwrap();
        s.patch("f1", vec![step("#b")]).await.unwrap();
        assert!(matches!(
            s.patch_if("f1", 1, vec![step("#c")]).await,
            Err(StoreError::VersionConflict { expected: 1, .. })
        ));
        let current = s.get("f1").await.unwrap().unwrap();
        assert_eq!((current.version, current.steps), (2, vec![step("#b")]));
        let patched = s.patch_if("f1", 2, vec![step("#c")]).await.unwrap();
        assert_eq!(patched.version, 3);
        assert!(matches!(
            s.patch_if("nope", 1, vec![]).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn replace_if_updates_vars_and_patterns_atomically() {
        let s = store().await;
        s.insert(&flow("f1", "apply", &["https://a.test/*"]))
            .await
            .unwrap();
        let (pats, vars) = (vec!["https://b.test/*".to_string()], vec!["q".to_string()]);
        assert!(matches!(
            s.replace_if("f1", 2, vec![step("#c")], &pats, &vars).await,
            Err(StoreError::VersionConflict { .. })
        ));
        assert_eq!(s.get("f1").await.unwrap().unwrap().vars, ["cv"]);
        let f = s
            .replace_if("f1", 1, vec![step("#c")], &pats, &vars)
            .await
            .unwrap();
        assert_eq!((f.version, f.url_patterns, f.vars), (2, pats, vars));
    }

    #[tokio::test]
    async fn concurrent_patches_each_get_a_version() {
        let dir = std::env::temp_dir().join(format!("bagent-flow-cc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let url = format!("sqlite://{}", dir.join("flows.db").display());
        let s = FlowStore::open(&url).await.unwrap();
        s.insert(&flow("f1", "apply", &[])).await.unwrap();
        let tasks: Vec<_> = (0..8)
            .map(|i| {
                let s = s.clone();
                tokio::spawn(async move { s.patch("f1", vec![step(&format!("#{i}"))]).await })
            })
            .collect();
        for t in tasks {
            t.await.unwrap().unwrap();
        }
        assert_eq!(s.get("f1").await.unwrap().unwrap().version, 9);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn list_and_delete() {
        let s = store().await;
        s.insert(&flow("f1", "a", &[])).await.unwrap();
        s.insert(&flow("f2", "b", &[])).await.unwrap();
        s.record_run(&RunRecord {
            flow_id: "f1".into(),
            flow_version: 1,
            ..Default::default()
        })
        .await
        .unwrap();
        assert_eq!(s.list().await.unwrap().len(), 2);
        assert!(s.delete("f1").await.unwrap());
        assert!(!s.delete("f1").await.unwrap());
        assert_eq!(s.get("f1").await.unwrap(), None);
        assert!(s.runs("f1").await.unwrap().is_empty());
        assert_eq!(s.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn runs_store_metrics() {
        let s = store().await;
        s.insert(&flow("f1", "apply", &[])).await.unwrap();
        let run = RunRecord {
            id: None,
            flow_id: "f1".into(),
            flow_version: 1,
            started_at: 100,
            finished_at: Some(130),
            ok: true,
            llm_calls: 2,
            tokens: 3_400,
            cost_usd: 0.0125,
            healed_steps: 1,
            error: None,
        };
        let id = s.record_run(&run).await.unwrap();
        let failed = RunRecord {
            started_at: 200,
            ok: false,
            error: Some("timeout".into()),
            ..run.clone()
        };
        s.record_run(&failed).await.unwrap();
        let runs = s.runs("f1").await.unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(
            runs[0],
            RunRecord {
                id: Some(id),
                ..run
            }
        );
        assert_eq!(runs[1].error.as_deref(), Some("timeout"));
    }

    #[tokio::test]
    async fn run_for_unknown_flow_is_rejected() {
        let s = store().await;
        let r = RunRecord {
            flow_id: "nope".into(),
            flow_version: 1,
            ..Default::default()
        };
        assert!(s.record_run(&r).await.is_err());
    }

    #[tokio::test]
    async fn json_export_import_round_trip() {
        let a = store().await;
        let f = flow("f1", "apply", &["https://x.test/*"]);
        a.insert(&f).await.unwrap();
        let patched = a.patch("f1", vec![step("#c"), step("#d")]).await.unwrap();
        let json = a.export_json("f1").await.unwrap();
        assert_eq!(serde_json::from_str::<Flow>(&json).unwrap(), patched);

        let b = store().await;
        assert_eq!(b.import_json(&json).await.unwrap(), patched);
        assert_eq!(b.get("f1").await.unwrap(), Some(patched));
        assert!(matches!(
            a.export_json("nope").await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn import_rejects_bad_json() {
        let s = store().await;
        assert!(matches!(s.import_json("{").await, Err(StoreError::Json(_))));
    }

    #[tokio::test]
    async fn open_file_db_persists() {
        let dir = std::env::temp_dir().join(format!("bagent-flow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("flows.db");
        let url = format!("sqlite://{}", path.display());
        let f = flow("f1", "apply", &[]);
        FlowStore::open(&url)
            .await
            .unwrap()
            .insert(&f)
            .await
            .unwrap();
        assert_eq!(
            FlowStore::open(&url)
                .await
                .unwrap()
                .get("f1")
                .await
                .unwrap(),
            Some(f)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
