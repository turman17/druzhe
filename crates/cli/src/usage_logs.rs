//! Exact token usage of the user's agents, read from their own session logs: Claude Code's
//! `~/.claude/projects/*/*.jsonl` and Codex's `~/.codex/sessions/**/rollout-*.jsonl`. Only
//! the model calls that called a Druzhe tool, and the call after each (which reads its
//! result), are counted. Only metadata is read: model, usage, tool names, timestamps. The
//! first 80 characters of the user's request are read back for display and never stored.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use bagent_llm::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Druzhe's MCP server, under its name and its old one.
const SERVERS: [&str; 2] = ["druzhe", "bagent"];

/// A gap this long between Druzhe calls starts a new segment (and a new task).
pub const IDLE_MS: u64 = 10 * 60 * 1000;

/// Characters of the user's request shown as a task's title.
pub const TITLE_CHARS: usize = 80;

const CACHE_VERSION: u32 = 1;

/// Where the agents keep their logs.
#[derive(Debug, Clone)]
pub struct Roots {
    /// Claude Code's `projects` dir.
    pub claude: PathBuf,
    /// Codex's `sessions` dir.
    pub codex: PathBuf,
}

impl Roots {
    /// `CLAUDE_CONFIG_DIR` and `CODEX_HOME` move the agents' dirs, as for `crate::agents`.
    pub fn new(home: &Path, claude_dir: Option<&Path>, codex_home: Option<&Path>) -> Self {
        Self {
            claude: claude_dir
                .map_or_else(|| home.join(".claude"), Path::to_path_buf)
                .join("projects"),
            codex: codex_home
                .map_or_else(|| home.join(".codex"), Path::to_path_buf)
                .join("sessions"),
        }
    }

    pub fn exist(&self) -> bool {
        self.claude.is_dir() || self.codex.is_dir()
    }
}

/// Model calls of one agent session around its Druzhe calls, with no gap over [`IDLE_MS`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    /// `Claude Code` or `Codex`.
    pub agent: String,
    /// The log file's stem: the agent's session id.
    pub session: String,
    pub start_ms: u64,
    pub end_ms: u64,
    /// Model calls that called a Druzhe tool.
    pub calls: u32,
    /// Usage by model.
    pub models: BTreeMap<String, Usage>,
    /// Byte offset of the user's request before it, read back for the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_at: Option<u64>,
    /// The request's first [`TITLE_CHARS`] characters; never cached.
    #[serde(skip)]
    pub title: Option<String>,
}

impl Segment {
    pub fn usage(&self) -> Usage {
        self.models
            .values()
            .fold(Usage::default(), |a, u| add(a, *u))
    }

    /// USD at list prices; models without a price count 0.
    pub fn cost_usd(&self) -> f64 {
        self.models.iter().filter_map(|(m, u)| u.cost(m)).sum()
    }
}

pub fn add(a: Usage, b: Usage) -> Usage {
    Usage {
        input_tokens: a.input_tokens + b.input_tokens,
        output_tokens: a.output_tokens + b.output_tokens,
        cache_read_tokens: a.cache_read_tokens + b.cache_read_tokens,
        cache_write_tokens: a.cache_write_tokens + b.cache_write_tokens,
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Cache {
    version: u32,
    files: HashMap<PathBuf, Cached>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Cached {
    mtime_ms: u64,
    len: u64,
    segments: Vec<Segment>,
}

/// The segments of every log modified since `since_ms` that end at or after it, oldest
/// first. Files are parsed once per change: `cache` (JSON, no text) keeps their segments.
pub fn scan(roots: &Roots, since_ms: u64, cache: &Path) -> Vec<Segment> {
    let mut c: Cache = std::fs::read(cache)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|c: &Cache| c.version == CACHE_VERSION)
        .unwrap_or_default();
    let before = c.files.len();
    c.files.retain(|p, _| p.exists());
    let mut changed = c.files.len() != before;
    let mut out = Vec::new();
    for (agent, files) in [
        ("Claude Code", claude_files(&roots.claude)),
        ("Codex", codex_files(&roots.codex)),
    ] {
        for path in files {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            if mtime_ms < since_ms {
                continue;
            }
            let fresh = c
                .files
                .get(&path)
                .is_some_and(|f| f.mtime_ms == mtime_ms && f.len == meta.len());
            if !fresh {
                let segments = parse_file(agent, &path).unwrap_or_else(|e| {
                    tracing::debug!("usage log {} skipped: {e}", path.display());
                    Vec::new()
                });
                c.files.insert(
                    path.clone(),
                    Cached {
                        mtime_ms,
                        len: meta.len(),
                        segments,
                    },
                );
                changed = true;
            }
            for s in &c.files[&path].segments {
                if s.end_ms >= since_ms {
                    let mut s = s.clone();
                    s.title = s.prompt_at.and_then(|at| title_at(agent, &path, at));
                    out.push(s);
                }
            }
        }
    }
    c.version = CACHE_VERSION;
    if changed && let Err(e) = save_cache(cache, &c) {
        tracing::warn!("usage cache not saved: {e}");
    }
    out.sort_by_key(|s| s.start_ms);
    out
}

fn save_cache(path: &Path, c: &Cache) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(c)?)?;
    std::fs::rename(tmp, path)
}

fn jsonl_in(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
}

/// `projects/*/*.jsonl`, and the subagents' `projects/*/<session>/subagents/*.jsonl`.
fn claude_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for project in jsonl_in(root).filter(|p| p.is_dir()) {
        for p in jsonl_in(&project) {
            if p.is_dir() {
                out.extend(jsonl_in(&p.join("subagents")).filter(|p| is_jsonl(p)));
            } else if is_jsonl(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// `sessions/**/rollout-*.jsonl`.
fn codex_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for p in jsonl_in(&d) {
            if p.is_dir() {
                dirs.push(p);
            } else if is_jsonl(&p)
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("rollout-"))
            {
                out.push(p);
            }
        }
    }
    out
}

fn is_jsonl(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "jsonl")
}

fn is_druzhe_tool(name: &str) -> bool {
    name.strip_prefix("mcp__").is_some_and(|rest| {
        SERVERS
            .iter()
            .any(|s| rest.strip_prefix(s).is_some_and(|r| r.starts_with("__")))
    })
}

/// A log that never names a Druzhe tool has nothing to count: skip parsing it. Read in
/// chunks, as logs reach hundreds of MB.
fn mentions_druzhe(path: &Path) -> std::io::Result<bool> {
    const CHUNK: usize = 1 << 20;
    let finders: Vec<_> = SERVERS
        .iter()
        .map(|s| memchr::memmem::Finder::new(format!("mcp__{s}").as_bytes()).into_owned())
        .collect();
    let keep = finders.iter().map(|f| f.needle().len()).max().unwrap_or(0);
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; CHUNK + keep];
    let mut tail = 0;
    loop {
        let n = f.read(&mut buf[tail..])?;
        if n == 0 {
            return Ok(false);
        }
        let end = tail + n;
        if finders.iter().any(|x| x.find(&buf[..end]).is_some()) {
            return Ok(true);
        }
        // Keep the last bytes: a name may straddle two reads.
        tail = keep.min(end);
        buf.copy_within(end - tail..end, 0);
    }
}

fn parse_file(agent: &str, path: &Path) -> std::io::Result<Vec<Segment>> {
    if !mentions_druzhe(path)? {
        return Ok(Vec::new());
    }
    let session = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let calls = match agent {
        "Codex" => codex_calls(path)?,
        _ => claude_calls(path)?,
    };
    Ok(segments(agent, &session, calls))
}

/// One model call: when, which model, its usage, whether it called Druzhe, and the offset of
/// the user's request it answers.
#[derive(Debug)]
struct ModelCall {
    ts_ms: u64,
    model: String,
    usage: Usage,
    druzhe: bool,
    prompt_at: Option<u64>,
}

/// Lines of `path` with their byte offsets, skipping any that aren't JSON.
fn lines(path: &Path) -> std::io::Result<impl Iterator<Item = (u64, Value)>> {
    let mut r = BufReader::new(std::fs::File::open(path)?);
    let mut at = 0u64;
    Ok(std::iter::from_fn(move || {
        loop {
            let mut line = Vec::new();
            let n = r.read_until(b'\n', &mut line).ok()?;
            if n == 0 {
                return None;
            }
            let start = at;
            at += n as u64;
            if let Ok(v) = serde_json::from_slice::<Value>(&line) {
                return Some((start, v));
            }
        }
    }))
}

fn ts_ms(v: &Value) -> Option<u64> {
    parse_utc_ms(v.get("timestamp")?.as_str()?)
}

/// Unix ms of a UTC `YYYY-MM-DDTHH:MM:SS[.fff]Z`, as both agents write them.
pub(crate) fn parse_utc_ms(s: &str) -> Option<u64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.splitn(3, ':').map(|p| p.parse::<i64>().ok());
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next()??);
    let ms: i64 = format!("{frac:0<3}").get(..3)?.parse().ok()?;
    // Howard Hinnant's days-from-civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(((days * 24 + hh) * 60 + mm) * 60 * 1000 + ss * 1000 + ms).ok()
}

/// A request the user typed: not a tool result, not a wrapper such as `<command-name>`.
fn claude_prompt(v: &Value) -> Option<&str> {
    if v["type"] != "user" || v["isMeta"] == true {
        return None;
    }
    let c = &v["message"]["content"];
    let text = match c.as_str() {
        Some(s) => s,
        None => c
            .as_array()?
            .iter()
            .find(|p| p["type"] == "text")?
            .get("text")?
            .as_str()?,
    };
    let text = text.trim_start();
    (!text.is_empty() && !text.starts_with('<')).then_some(text)
}

/// Claude Code writes one line per content block of a reply, each with the reply's whole
/// usage: replies are merged by `message.id` so each is counted once.
fn claude_calls(path: &Path) -> std::io::Result<Vec<ModelCall>> {
    let mut out: Vec<ModelCall> = Vec::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut prompt_at = None;
    for (at, v) in lines(path)? {
        if claude_prompt(&v).is_some() {
            prompt_at = Some(at);
            continue;
        }
        if v["type"] != "assistant" {
            continue;
        }
        let m = &v["message"];
        let model = m["model"].as_str().unwrap_or_default();
        if model.is_empty() || model == "<synthetic>" {
            continue;
        }
        let druzhe = m["content"].as_array().is_some_and(|c| {
            c.iter()
                .any(|p| p["type"] == "tool_use" && p["name"].as_str().is_some_and(is_druzhe_tool))
        });
        let id = m["id"].as_str().unwrap_or_default().to_string();
        if let Some(&i) = by_id.get(&id).filter(|_| !id.is_empty()) {
            out[i].druzhe |= druzhe;
            continue;
        }
        let u = &m["usage"];
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        by_id.insert(id, out.len());
        out.push(ModelCall {
            ts_ms: ts_ms(&v).unwrap_or(0),
            model: model.into(),
            usage: Usage {
                input_tokens: n("input_tokens"),
                output_tokens: n("output_tokens"),
                cache_read_tokens: n("cache_read_input_tokens"),
                cache_write_tokens: n("cache_creation_input_tokens"),
            },
            druzhe,
            prompt_at,
        });
    }
    Ok(out)
}

/// A Codex request: the user's text, not the injected `<environment_context>` or AGENTS.md.
fn codex_prompt(v: &Value) -> Option<&str> {
    let p = &v["payload"];
    if v["type"] != "response_item" || p["type"] != "message" || p["role"] != "user" {
        return None;
    }
    p["content"].as_array()?.iter().find_map(|c| {
        let t = c["text"].as_str()?.trim_start();
        (c["type"] == "input_text"
            && !t.is_empty()
            && !t.starts_with('<')
            && !t.starts_with("# AGENTS.md"))
        .then_some(t)
    })
}

/// Codex logs a running `total_token_usage` after each model call; a call's usage is the
/// difference from the one before. MCP calls are `function_call`s whose `namespace` is
/// `mcp__<server>`.
fn codex_calls(path: &Path) -> std::io::Result<Vec<ModelCall>> {
    let mut out = Vec::new();
    let mut model = String::new();
    let mut prev = Usage::default();
    let mut druzhe = false;
    let mut prompt_at = None;
    for (at, v) in lines(path)? {
        let p = &v["payload"];
        if codex_prompt(&v).is_some() {
            prompt_at = Some(at);
        } else if v["type"] == "turn_context" {
            if let Some(m) = p["model"].as_str() {
                model = m.into();
            }
        } else if v["type"] == "response_item"
            && p["type"].as_str().is_some_and(|t| t.ends_with("call"))
        {
            let ns = p["namespace"].as_str().unwrap_or_default();
            let name = p["name"].as_str().unwrap_or_default();
            druzhe |= is_druzhe_tool(&format!("{ns}__x")) || is_druzhe_tool(name);
        } else if v["type"] == "event_msg" && p["type"] == "token_count" {
            let t = &p["info"]["total_token_usage"];
            if !t.is_object() {
                continue;
            }
            let n = |k: &str| t[k].as_u64().unwrap_or(0);
            let cached = n("cached_input_tokens");
            // OpenAI counts cached tokens inside input_tokens.
            let total = Usage {
                input_tokens: n("input_tokens").saturating_sub(cached),
                output_tokens: n("output_tokens"),
                cache_read_tokens: cached,
                cache_write_tokens: n("cache_write_input_tokens"),
            };
            let usage = Usage {
                input_tokens: total.input_tokens.saturating_sub(prev.input_tokens),
                output_tokens: total.output_tokens.saturating_sub(prev.output_tokens),
                cache_read_tokens: total
                    .cache_read_tokens
                    .saturating_sub(prev.cache_read_tokens),
                cache_write_tokens: total
                    .cache_write_tokens
                    .saturating_sub(prev.cache_write_tokens),
            };
            prev = total;
            out.push(ModelCall {
                ts_ms: ts_ms(&v).unwrap_or(0),
                model: model.clone(),
                usage,
                druzhe,
                prompt_at,
            });
            druzhe = false;
        }
    }
    Ok(out)
}

/// The calls that called Druzhe and the call after each, grouped by idle gaps.
fn segments(agent: &str, session: &str, calls: Vec<ModelCall>) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let mut after_druzhe = false;
    for c in calls {
        let counted = c.druzhe || after_druzhe;
        after_druzhe = c.druzhe;
        if !counted {
            continue;
        }
        let joins = out
            .last()
            .is_some_and(|s| c.ts_ms.saturating_sub(s.end_ms) <= IDLE_MS);
        if !joins {
            out.push(Segment {
                agent: agent.into(),
                session: session.into(),
                start_ms: c.ts_ms,
                end_ms: c.ts_ms,
                calls: 0,
                models: BTreeMap::new(),
                prompt_at: c.prompt_at,
                title: None,
            });
        }
        let s = out.last_mut().expect("pushed above");
        s.end_ms = s.end_ms.max(c.ts_ms);
        s.calls += u32::from(c.druzhe);
        let u = s.models.entry(c.model).or_default();
        *u = add(*u, c.usage);
    }
    out
}

/// The first [`TITLE_CHARS`] characters of the request at `at`, read now and never kept.
fn title_at(agent: &str, path: &Path, at: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(at)).ok()?;
    let mut line = Vec::new();
    BufReader::new(f).read_until(b'\n', &mut line).ok()?;
    let v: Value = serde_json::from_slice(&line).ok()?;
    let text = match agent {
        "Codex" => codex_prompt(&v)?,
        _ => claude_prompt(&v)?,
    };
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(one_line.chars().take(TITLE_CHARS).collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testkit::temp_dir;
    use serde_json::json;

    fn write_lines(path: &Path, lines: &[Value]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(path, body).unwrap();
    }

    fn assistant(id: &str, ts: &str, tool: Option<&str>, usage: [u64; 4]) -> Value {
        let content = match tool {
            Some(t) => json!([{"type": "tool_use", "id": "tu", "name": t, "input": {}}]),
            None => json!([{"type": "text", "text": "SECRET ASSISTANT TEXT"}]),
        };
        json!({
            "type": "assistant", "timestamp": ts,
            "message": {
                "id": id, "model": "claude-sonnet-5-5", "content": content,
                "usage": {
                    "input_tokens": usage[0], "output_tokens": usage[1],
                    "cache_read_input_tokens": usage[2], "cache_creation_input_tokens": usage[3],
                },
            },
        })
    }

    fn user(ts: &str, text: &str) -> Value {
        json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": text}})
    }

    fn tool_result(ts: &str) -> Value {
        json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "tu", "content": "SECRET TOOL OUTPUT"}]}})
    }

    /// A Claude Code session: an unrelated reply, then a reply split in two lines (text, then
    /// a Druzhe call) that must count once, its follow-up, and a reply that is not counted.
    pub(crate) fn claude_fixture(home: &Path) {
        let long = format!("Book a table for two at Larchwick {}", "x".repeat(200));
        write_lines(
            &home.join(".claude/projects/-p/sess-1.jsonl"),
            &[
                user(
                    "2026-12-01T10:00:00Z",
                    "<command-name>/clear</command-name>",
                ),
                user("2026-12-01T10:00:01Z", &long),
                assistant("m1", "2026-12-01T10:00:02Z", Some("Bash"), [1, 1, 1, 1]),
                tool_result("2026-12-01T10:00:03Z"),
                assistant("m2", "2026-12-01T10:00:04Z", None, [10, 20, 1000, 500]),
                assistant(
                    "m2",
                    "2026-12-01T10:00:05Z",
                    Some("mcp__druzhe__tab_open"),
                    [10, 20, 1000, 500],
                ),
                tool_result("2026-12-01T10:00:06Z"),
                assistant(
                    "m3",
                    "2026-12-01T10:00:07Z",
                    Some("mcp__bagent__act"),
                    [5, 30, 2000, 100],
                ),
                tool_result("2026-12-01T10:00:08Z"),
                assistant("m4", "2026-12-01T10:00:09Z", None, [2, 40, 3000, 0]),
                assistant("m5", "2026-12-01T10:00:10Z", None, [7, 7, 7, 7]),
            ],
        );
    }

    /// A Codex session: three model calls; the second calls Druzhe.
    pub(crate) fn codex_fixture(home: &Path) {
        let tc = |ts: &str, input: u64, cached: u64, output: u64| {
            json!({"timestamp": ts, "type": "event_msg", "payload": {"type": "token_count",
                "info": {"total_token_usage": {"input_tokens": input,
                "cached_input_tokens": cached, "cache_write_input_tokens": 0,
                "output_tokens": output, "reasoning_output_tokens": 0,
                "total_tokens": input + output}}}})
        };
        write_lines(
            &home.join(".codex/sessions/2026/12/01/rollout-2026-12-01T11-00-00-abc.jsonl"),
            &[
                json!({"timestamp": "2026-12-01T11:00:00Z", "type": "turn_context",
                    "payload": {"model": "gpt-6.2-sol"}}),
                json!({"timestamp": "2026-12-01T11:00:00Z", "type": "response_item",
                    "payload": {"type": "message", "role": "user", "content": [
                        {"type": "input_text", "text": "<environment_context>x</environment_context>"}]}}),
                json!({"timestamp": "2026-12-01T11:00:00Z", "type": "response_item",
                    "payload": {"type": "message", "role": "user", "content": [
                        {"type": "input_text", "text": "Check my order status"}]}}),
                tc("2026-12-01T11:00:01Z", 1000, 0, 10),
                json!({"timestamp": "2026-12-01T11:00:02Z", "type": "response_item",
                    "payload": {"type": "function_call", "name": "snapshot",
                    "namespace": "mcp__druzhe", "arguments": "{}", "call_id": "c1"}}),
                tc("2026-12-01T11:00:02Z", 3000, 800, 30),
                tc("2026-12-01T11:00:03Z", 6000, 2800, 100),
                tc("2026-12-01T11:00:04Z", 10000, 5000, 200),
            ],
        );
    }

    fn roots(home: &Path) -> Roots {
        Roots::new(home, None, None)
    }

    #[test]
    fn claude_counts_druzhe_replies_and_their_follow_up_once_each() {
        let home = temp_dir("usage-claude");
        claude_fixture(&home);
        let s = scan(&roots(&home), 0, &home.join("cache.json"));
        assert_eq!(s.len(), 1);
        let s = &s[0];
        assert_eq!(s.agent, "Claude Code");
        assert_eq!(s.session, "sess-1");
        assert_eq!(s.calls, 2);
        // m2 + m3 (Druzhe calls) + m4 (follow-up); m1 and m5 are not counted.
        assert_eq!(
            s.usage(),
            Usage {
                input_tokens: 17,
                output_tokens: 90,
                cache_read_tokens: 6000,
                cache_write_tokens: 600,
            }
        );
        // Sonnet 5.5: 2 in, 10 out, 0.20 read, 2.5 write per million.
        let want = (17.0 * 2.0 + 90.0 * 10.0 + 6000.0 * 0.2 + 600.0 * 2.5) / 1e6;
        assert!((s.cost_usd() - want).abs() < 1e-12, "{}", s.cost_usd());
        let title = s.title.as_deref().unwrap();
        assert!(title.starts_with("Book a table for two at Larchwick"));
        assert_eq!(title.chars().count(), TITLE_CHARS);
        assert_eq!(s.start_ms, 1_796_119_204_000);
        assert_eq!(
            parse_utc_ms("2026-12-02T17:01:00.612Z"),
            Some(1_796_230_860_612)
        );
    }

    #[test]
    fn codex_counts_the_call_that_called_druzhe_and_the_next() {
        let home = temp_dir("usage-codex");
        codex_fixture(&home);
        let s = scan(&roots(&home), 0, &home.join("cache.json"));
        assert_eq!(s.len(), 1);
        let s = &s[0];
        assert_eq!(s.agent, "Codex");
        // Calls 2 and 3: totals 1000/0/10 → 3000/800/30 → 6000/2800/100.
        assert_eq!(
            s.usage(),
            Usage {
                input_tokens: 2200,
                output_tokens: 90,
                cache_read_tokens: 2800,
                cache_write_tokens: 0,
            }
        );
        assert_eq!(s.models.keys().collect::<Vec<_>>(), ["gpt-6.2-sol"]);
        let want = (2200.0 * 2.0 + 90.0 * 10.0 + 2800.0 * 0.1) / 1e6;
        assert!((s.cost_usd() - want).abs() < 1e-12);
        assert_eq!(s.title.as_deref(), Some("Check my order status"));
    }

    #[test]
    fn idle_gaps_split_segments_and_old_files_are_skipped() {
        let home = temp_dir("usage-gaps");
        let path = home.join(".claude/projects/-p/sess-2.jsonl");
        write_lines(
            &path,
            &[
                assistant(
                    "a",
                    "2026-12-01T10:00:00Z",
                    Some("mcp__druzhe__read"),
                    [1, 1, 0, 0],
                ),
                assistant(
                    "b",
                    "2026-12-01T10:11:00Z",
                    Some("mcp__druzhe__read"),
                    [1, 1, 0, 0],
                ),
            ],
        );
        let s = scan(&roots(&home), 0, &home.join("cache.json"));
        assert_eq!(s.len(), 2);
        // Each Druzhe reply's follow-up is the next Druzhe reply, 11 minutes later: own segment.
        assert_eq!((s[0].calls, s[1].calls), (1, 1));
        let future = crate::now_ms() + 3_600_000;
        assert!(scan(&roots(&home), future, &home.join("cache.json")).is_empty());
    }

    #[test]
    fn the_cache_keeps_no_text_and_is_used_until_the_file_changes() {
        let home = temp_dir("usage-cache");
        claude_fixture(&home);
        let cache = home.join("cache.json");
        let first = scan(&roots(&home), 0, &cache);
        let body = std::fs::read_to_string(&cache).unwrap();
        for secret in ["Larchwick", "SECRET", "Book a table"] {
            assert!(!body.contains(secret), "cache holds {secret:?}");
        }
        // A tampered cache entry is what the next scan returns while the file is unchanged.
        let tampered = body.replace("\"calls\":2", "\"calls\":7");
        std::fs::write(&cache, tampered).unwrap();
        assert_eq!(scan(&roots(&home), 0, &cache)[0].calls, 7);
        // A changed file is parsed again.
        let path = home.join(".claude/projects/-p/sess-1.jsonl");
        let mut body = std::fs::read_to_string(&path).unwrap();
        body.push('\n');
        std::fs::write(&path, body).unwrap();
        assert_eq!(scan(&roots(&home), 0, &cache)[0].calls, first[0].calls);
    }

    #[test]
    fn logs_without_druzhe_yield_nothing() {
        let home = temp_dir("usage-none");
        write_lines(
            &home.join(".claude/projects/-p/s.jsonl"),
            &[assistant(
                "a",
                "2026-12-01T10:00:00Z",
                Some("Bash"),
                [1, 1, 1, 1],
            )],
        );
        assert!(scan(&roots(&home), 0, &home.join("c.json")).is_empty());
        assert!(!is_druzhe_tool("mcp__druzhex__act"));
        assert!(is_druzhe_tool("mcp__bagent__act"));
    }
}
