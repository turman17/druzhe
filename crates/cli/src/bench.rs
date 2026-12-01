//! `bagent bench <tasks.toml>`: runs each task N times through the daemon, the first run
//! learning a flow and the rest replaying it, and writes a JSON + markdown report. Method and
//! the manual Claude in Chrome comparison: docs/bench.md.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::{Command, RunArgs};
use crate::config::Paths;
use crate::daemon::Client;

fn default_runs() -> u32 {
    3
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchFile {
    /// Runs per task unless the task sets its own.
    #[serde(default = "default_runs")]
    pub runs: u32,
    #[serde(rename = "task")]
    pub tasks: Vec<BenchTask>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchTask {
    pub name: String,
    /// The `bagent run` task text; `${VAR}` takes the environment variable.
    pub task: String,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    #[serde(default)]
    pub allow: Vec<String>,
    pub runs: Option<u32>,
}

impl BenchFile {
    pub fn parse(s: &str) -> Result<Self> {
        let mut f: Self = toml::from_str(s)?;
        for t in &mut f.tasks {
            t.task = expand_env(&t.task).with_context(|| format!("task {}", t.name))?;
        }
        Ok(f)
    }
}

fn expand_env(s: &str) -> Result<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find('}')
            .ok_or_else(|| anyhow!("unclosed ${{ in {s:?}"))?;
        let var = &after[..end];
        out.push_str(&std::env::var(var).map_err(|_| anyhow!("env var {var} is not set"))?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchRow {
    pub task: String,
    /// 1-based.
    pub run: u32,
    /// `learn` for the first run, `replay` after.
    pub mode: String,
    pub ok: bool,
    pub status: String,
    pub llm_calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_usd: f64,
    pub wall_secs: f64,
    /// Host mode: tool-output tokens (chars / 4) the host model would read. `None` until
    /// the MCP tools path exists to measure it.
    pub host_tokens: Option<u64>,
}

/// The flow a bench task learns into, so a bench never replays a flow of the user's.
fn flow_name(task: &BenchTask) -> String {
    format!("bench-{}", task.name)
}

/// Runs every task; `progress` sees each row as it finishes.
pub async fn run(
    client: &mut Client,
    file: &BenchFile,
    mut progress: impl FnMut(&BenchRow),
) -> Result<Vec<BenchRow>> {
    let mut rows = Vec::new();
    for t in &file.tasks {
        let flow = flow_name(t);
        // Start from scratch so run 1 really learns; failing means there was no such flow.
        client
            .call(Command::FlowDelete { name: flow.clone() })
            .await?;
        for n in 1..=t.runs.unwrap_or(file.runs) {
            let args = RunArgs {
                task: t.task.clone(),
                flow: Some(flow.clone()),
                vars: t.vars.clone(),
                allow: t.allow.clone(),
                ..RunArgs::default()
            };
            let started = Instant::now();
            let resp = client.call(Command::Run(args)).await?;
            let wall_secs = started.elapsed().as_secs_f64();
            let d = match (resp.success, resp.data) {
                (true, Some(d)) => d,
                _ => json!({"status": format!("error: {}", resp.error.unwrap_or_default())}),
            };
            let u = |k: &str| d[k].as_u64().unwrap_or(0);
            let row = BenchRow {
                task: t.name.clone(),
                run: n,
                mode: if n == 1 { "learn" } else { "replay" }.into(),
                ok: d["ok"] == true,
                status: d["status"].as_str().unwrap_or("?").into(),
                llm_calls: u("llm_calls"),
                input_tokens: u("input_tokens"),
                output_tokens: u("output_tokens"),
                cache_read_tokens: u("cache_read_tokens"),
                cache_write_tokens: u("cache_write_tokens"),
                cost_usd: d["cost_usd"].as_f64().unwrap_or(0.0),
                wall_secs,
                host_tokens: None,
            };
            progress(&row);
            rows.push(row);
        }
    }
    Ok(rows)
}

pub fn markdown(date: &str, rows: &[BenchRow]) -> String {
    let mut s = format!(
        "# Bench {date}\n\nStandalone `bagent run`; run 1 learns the flow, later runs replay it. \
         Method: docs/bench.md.\n\n\
         | task | run | mode | ok | llm calls | input | output | cache read | cache write | $ | wall s | host tokens |\n\
         |---|---|---|---|---|---|---|---|---|---|---|---|\n"
    );
    for r in rows {
        let host = r.host_tokens.map_or("n/a".into(), |t| t.to_string());
        s.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {:.4} | {:.1} | {} |\n",
            r.task,
            r.run,
            r.mode,
            if r.ok { "yes" } else { "no" },
            r.llm_calls,
            r.input_tokens,
            r.output_tokens,
            r.cache_read_tokens,
            r.cache_write_tokens,
            r.cost_usd,
            r.wall_secs,
            host
        ));
    }
    s.push_str("\nhost tokens: n/a until the MCP tools path can be measured.\n");
    s
}

/// Writes `<dir>/<date>.md` and `.json`, adding `-2`, `-3`... rather than overwriting.
pub fn write_report(dir: &Path, date: &str, rows: &[BenchRow]) -> Result<(PathBuf, PathBuf)> {
    std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    let stem = (1..)
        .map(|n| match n {
            1 => date.to_string(),
            n => format!("{date}-{n}"),
        })
        .find(|s| !dir.join(format!("{s}.md")).exists() && !dir.join(format!("{s}.json")).exists())
        .unwrap_or_else(|| unreachable!("unbounded range"));
    let md = dir.join(format!("{stem}.md"));
    let js = dir.join(format!("{stem}.json"));
    std::fs::write(&md, markdown(date, rows))?;
    let v: Value = json!({"date": date, "rows": rows});
    std::fs::write(&js, serde_json::to_string_pretty(&v)?)?;
    Ok((md, js))
}

/// Today's UTC date as `YYYY-MM-DD`.
pub fn today() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    date_from_days((secs / 86_400) as i64)
}

/// Days since 1970-01-01 to a civil date (H. Hinnant's algorithm).
fn date_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `bagent bench` in the terminal.
pub async fn cli(paths: &Paths, file: &Path, out: &Path, json: bool) -> Result<i32> {
    let text = std::fs::read_to_string(file).with_context(|| file.display().to_string())?;
    let spec = BenchFile::parse(&text)?;
    if spec.tasks.is_empty() {
        bail!("{} has no [[task]]", file.display());
    }
    let mut client = Client::connect_or_spawn(paths).await?;
    let rows = run(&mut client, &spec, |r| {
        if json {
            println!("{}", serde_json::to_string(r).unwrap_or_default());
        } else {
            println!(
                "{} #{} {}: {} ({} calls, ${:.4}, {:.1}s)",
                r.task, r.run, r.mode, r.status, r.llm_calls, r.cost_usd, r.wall_secs
            );
        }
    })
    .await?;
    let (md, js) = write_report(out, &today(), &rows)?;
    println!("wrote {} and {}", md.display(), js.display());
    Ok(if rows.iter().all(|r| r.ok) { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(date_from_days(0), "1970-01-01");
        assert_eq!(date_from_days(19_782), "2024-02-29");
        assert_eq!(date_from_days(20_788), "2026-12-01");
    }

    #[test]
    fn task_runs_override_the_default() {
        let f =
            BenchFile::parse("runs = 2\n[[task]]\nname = \"a\"\ntask = \"x\"\nruns = 5").unwrap();
        assert_eq!((f.runs, f.tasks[0].runs), (2, Some(5)));
    }
}
