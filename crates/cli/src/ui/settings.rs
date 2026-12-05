//! `Settings` for the dashboard: a view of config.toml that never carries a secret, and the
//! write path, which accepts API keys only as `env:NAME` references.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::{ChromeMode, Config, ProviderConfig};

const KINDS: [&str; 5] = ["anthropic", "openai", "openrouter", "ollama", "gemini"];

#[derive(Debug, Deserialize)]
pub struct Settings {
    pub providers: Vec<Provider>,
    pub tiers: TierSettings,
    pub allowlist: Allowlist,
    /// Read token usage from the agents' session logs; absent keeps the current choice.
    #[serde(default)]
    pub read_agent_logs: Option<bool>,
    /// Also show approvals in a native dialog; absent keeps the current choice.
    #[serde(default)]
    pub native_dialog: Option<bool>,
    /// Folders `upload` may read from (absolute or `~/`); absent keeps the current list.
    #[serde(default)]
    pub upload_dirs: Option<Vec<PathBuf>>,
}

#[derive(Debug, Deserialize)]
pub struct Provider {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TierSettings {
    pub cheap: String,
    pub top: String,
    pub vision: String,
}

#[derive(Debug, Deserialize)]
pub struct Allowlist {
    pub default_origins: Vec<String>,
}

fn env_name(key: &str) -> Option<&str> {
    key.strip_prefix("env:").filter(|n| {
        !n.is_empty()
            && !n.starts_with(|c: char| c.is_ascii_digit())
            && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

fn key_present(key: Option<&str>) -> bool {
    match key {
        Some(k) => match k.strip_prefix("env:") {
            Some(var) => std::env::var_os(var).is_some_and(|v| !v.is_empty()),
            None => true,
        },
        None => false,
    }
}

/// The config as `Settings`. A literal key shows as `null` with `key_present: true`.
pub fn view(c: &Config) -> Value {
    let providers: Vec<Value> = c
        .providers
        .iter()
        .map(|(id, p)| {
            let key = p.api_key.as_deref();
            json!({
                "id": id,
                "kind": p.kind,
                "base_url": p.base_url,
                "api_key": key.filter(|k| env_name(k).is_some()),
                "key_present": key_present(key),
            })
        })
        .collect();
    let tier = |t: &Option<String>| t.clone().unwrap_or_else(|| "auto".into());
    json!({
        "providers": providers,
        "tiers": {
            "cheap": tier(&c.tiers.cheap),
            "top": tier(&c.tiers.top),
            "vision": tier(&c.tiers.vision),
        },
        // The guard blocks every origin outside a non-empty allowlist; it never asks.
        "allowlist": {"default_origins": c.guard.allowlist, "ask_on_new_origin": false},
        "read_agent_logs": c.usage.read_agent_logs,
        "native_dialog": c.approvals.native_dialog,
        "upload_dirs": c.guard.upload_dirs,
    })
}

/// Applies `s` to `c`. Errors are for the user (400). `own` are Druzhe's own folders, never
/// upload folders.
pub fn apply(c: &mut Config, s: Settings, own: &[PathBuf]) -> Result<()> {
    let mut providers = std::collections::BTreeMap::new();
    for p in s.providers {
        if p.id.is_empty() || p.id.contains('/') {
            bail!("provider id {:?} must be non-empty and have no '/'", p.id);
        }
        if !KINDS.contains(&p.kind.as_str()) {
            bail!("provider {}: unknown kind {:?}", p.id, p.kind);
        }
        let api_key = match p.api_key {
            Some(k) if env_name(&k).is_some() => Some(k),
            Some(_) => bail!("provider {}: api_key must be an env:NAME reference", p.id),
            // A literal key set by hand in config.toml is shown as null; keep it.
            None => c.providers.get(&p.id).and_then(|old| old.api_key.clone()),
        };
        let prev = providers.insert(
            p.id.clone(),
            ProviderConfig {
                kind: p.kind,
                api_key,
                base_url: p.base_url.filter(|u| !u.is_empty()),
                // Not editable in the UI; keep a hand-written one.
                script: c.providers.get(&p.id).and_then(|old| old.script.clone()),
            },
        );
        if prev.is_some() {
            bail!("provider {} is listed twice", p.id);
        }
    }
    let tier = |name: &str, v: String| -> Result<Option<String>> {
        if v == "auto" {
            return Ok(None);
        }
        match v.split_once('/') {
            Some((id, model)) if providers.contains_key(id) && !model.is_empty() => Ok(Some(v)),
            _ => bail!("tiers.{name} must be \"auto\" or \"<provider id>/<model>\", got {v:?}"),
        }
    };
    let tiers = crate::config::Tiers {
        cheap: tier("cheap", s.tiers.cheap)?,
        top: tier("top", s.tiers.top)?,
        vision: tier("vision", s.tiers.vision)?,
    };
    bagent_guard::OriginAllowlist::new(&s.allowlist.default_origins).context("allowlist")?;
    if let Some(dirs) = &s.upload_dirs {
        // A folder already listed stays, even if it is gone; a new one must be a real folder
        // and never the home folder or the root.
        let home = crate::config::home();
        for d in dirs.iter().filter(|d| !c.guard.upload_dirs.contains(d)) {
            crate::config::upload_dir(d, home.as_deref(), own).context("upload folders")?;
        }
    }
    c.providers = providers;
    c.tiers = tiers;
    c.guard.allowlist = s.allowlist.default_origins;
    if let Some(on) = s.read_agent_logs {
        c.usage.read_agent_logs = on;
    }
    if let Some(on) = s.native_dialog {
        c.approvals.native_dialog = on;
    }
    if let Some(dirs) = s.upload_dirs {
        c.guard.upload_dirs = dirs;
    }
    Ok(())
}

pub fn connection_mode(c: &Config) -> &'static str {
    match c.chrome.mode {
        ChromeMode::Extension => "extension",
        ChromeMode::Auto | ChromeMode::Direct => "auto_connect",
    }
}

pub fn set_connection_mode(c: &mut Config, mode: &str) -> Result<()> {
    c.chrome.mode = match mode {
        // Keep `direct` if that is what the user pinned.
        "auto_connect" if c.chrome.mode == ChromeMode::Direct => ChromeMode::Direct,
        "auto_connect" => ChromeMode::Auto,
        "extension" => ChromeMode::Extension,
        other => bail!("mode must be \"auto_connect\" or \"extension\", got {other:?}"),
    };
    Ok(())
}

/// Writes config.toml through a temp file and a rename, so a reader never sees half a file.
pub fn save(path: &Path, c: &Config) -> Result<()> {
    let dir = path.parent().context("config path has no parent")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".config.toml.{}.tmp", std::process::id()));
    std::fs::write(&tmp, toml::to_string_pretty(c)?)?;
    std::fs::rename(&tmp, path).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(v: Value) -> Settings {
        serde_json::from_value(v).unwrap()
    }

    fn body(key: Value) -> Value {
        json!({
            "providers": [{"id": "anthropic", "kind": "anthropic", "base_url": null, "api_key": key}],
            "tiers": {"cheap": "auto", "top": "anthropic/claude-opus-5-5", "vision": "auto"},
            "allowlist": {"default_origins": ["example.com"], "ask_on_new_origin": false},
        })
    }

    #[test]
    fn view_hides_literal_keys() {
        let c = Config::parse(
            "[providers.a]\nkind = \"openai\"\napi_key = \"sk-secret\"\n\
             [providers.b]\nkind = \"anthropic\"\napi_key = \"env:BAGENT_TEST_SURELY_UNSET\"\n",
        )
        .unwrap();
        let v = view(&c);
        assert!(!v.to_string().contains("sk-secret"), "{v}");
        assert_eq!(v["providers"][0]["api_key"], Value::Null);
        assert_eq!(v["providers"][0]["key_present"], true);
        assert_eq!(v["providers"][1]["api_key"], "env:BAGENT_TEST_SURELY_UNSET");
        assert_eq!(v["providers"][1]["key_present"], false);
        assert_eq!(v["tiers"]["top"], "auto");
    }

    #[test]
    fn apply_takes_env_refs_only() {
        let mut c = Config::default();
        assert!(apply(&mut c, settings(body(json!("sk-literal"))), &[]).is_err());
        assert!(apply(&mut c, settings(body(json!("env:"))), &[]).is_err());
        apply(&mut c, settings(body(json!("env:ANTHROPIC_API_KEY"))), &[]).unwrap();
        assert_eq!(
            c.providers["anthropic"].api_key.as_deref(),
            Some("env:ANTHROPIC_API_KEY")
        );
        assert_eq!(c.tiers.top.as_deref(), Some("anthropic/claude-opus-5-5"));
        assert_eq!(c.guard.allowlist, ["example.com"]);
    }

    #[test]
    fn apply_keeps_a_hand_written_literal_and_checks_tiers() {
        let mut c =
            Config::parse("[providers.anthropic]\nkind = \"anthropic\"\napi_key = \"sk-x\"\n")
                .unwrap();
        apply(&mut c, settings(body(Value::Null)), &[]).unwrap();
        assert_eq!(c.providers["anthropic"].api_key.as_deref(), Some("sk-x"));
        let mut b = body(Value::Null);
        b["tiers"]["cheap"] = json!("nope/model");
        assert!(apply(&mut c, settings(b), &[]).is_err());
    }

    #[test]
    fn upload_folders_are_checked_when_added_and_kept_when_absent() {
        let dir = std::env::temp_dir().join(format!("bagent-ui-updirs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = Config::parse("[guard]\nupload_dirs = [\"~/gone\"]").unwrap();
        apply(&mut c, settings(body(Value::Null)), &[]).unwrap();
        assert_eq!(c.guard.upload_dirs, [PathBuf::from("~/gone")]);
        let with = |dirs: Value| {
            let mut b = body(Value::Null);
            b["upload_dirs"] = dirs;
            settings(b)
        };
        for bad in [
            json!(["/"]),
            json!(["~"]),
            json!(["relative"]),
            json!(["/no/such/dir"]),
        ] {
            assert!(apply(&mut c, with(bad.clone()), &[]).is_err(), "{bad}");
        }
        assert_eq!(view(&c)["upload_dirs"], json!(["~/gone"]));
        apply(&mut c, with(json!(["~/gone", dir])), &[]).unwrap();
        assert_eq!(c.guard.upload_dirs, [PathBuf::from("~/gone"), dir.clone()]);
        apply(&mut c, with(json!([dir])), &[]).unwrap();
        assert_eq!(c.guard.upload_dirs, std::slice::from_ref(&dir));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_is_atomic_and_parses_back() {
        let dir = std::env::temp_dir().join(format!("bagent-ui-settings-{}", std::process::id()));
        let path = dir.join("config.toml");
        let mut c = Config::default();
        set_connection_mode(&mut c, "extension").unwrap();
        save(&path, &c).unwrap();
        assert_eq!(
            Config::load(&path).unwrap().chrome.mode,
            ChromeMode::Extension
        );
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "temp file left behind"
        );
        assert!(set_connection_mode(&mut c, "bogus").is_err());
    }
}
