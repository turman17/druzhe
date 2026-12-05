//! Edits the profile (`profile.toml`, the vault) for the user: the extension's options page
//! and the dashboard. A value goes back only to the user who asked to see it; agents only
//! ever see `{{profile.key}}`.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};

fn load(path: &Path) -> Result<toml::Table> {
    match std::fs::read_to_string(path) {
        // The toml error can quote the offending line, which may hold a secret.
        Ok(s) => s
            .parse::<toml::Table>()
            .map_err(|_| anyhow!("invalid TOML in {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

/// Writes through a private temp file and a rename, so a reader never sees half a file.
fn save(path: &Path, t: &toml::Table) -> Result<()> {
    let dir = path.parent().context("profile path has no parent")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".profile.toml.{}.tmp", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(&tmp)?;
    f.write_all(toml::to_string_pretty(t)?.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// `a` or `a.b`: letters, digits, `_` and `-` between the dots, as placeholders write them.
fn check_key(key: &str) -> Result<()> {
    let ok = !key.is_empty()
        && key.split('.').all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
    if !ok {
        bail!("{key:?} is not a profile key: use letters, digits, _ and -, with . between parts");
    }
    Ok(())
}

/// The value of `key` (a scalar, or a `{ value, origins }` table's value).
pub fn value(path: &Path, key: &str) -> Result<String> {
    check_key(key)?;
    let t = load(path)?;
    let mut v = None;
    let mut here = Some(&t);
    for p in key.split('.') {
        v = here.and_then(|t| t.get(p));
        here = v.and_then(toml::Value::as_table);
    }
    let v = match v {
        Some(toml::Value::Table(t)) => t.get("value"),
        v => v,
    };
    match v {
        Some(toml::Value::String(s)) => Ok(s.clone()),
        Some(v @ (toml::Value::Integer(_) | toml::Value::Float(_) | toml::Value::Boolean(_))) => {
            Ok(v.to_string())
        }
        _ => bail!("no profile value {key:?}"),
    }
}

/// Sets `key` to `value`, keeping the sites it is bound to.
pub fn set(path: &Path, key: &str, value: &str) -> Result<()> {
    check_key(key)?;
    let mut t = load(path)?;
    let (parents, leaf) = match key.rsplit_once('.') {
        Some((p, l)) => (p.split('.').collect(), l),
        None => (Vec::new(), key),
    };
    let mut here = &mut t;
    for p in parents {
        let next = here
            .entry(p)
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        here = match next {
            toml::Value::Table(t) if !t.contains_key("value") => t,
            _ => bail!("{p:?} in {key:?} already holds a value"),
        };
    }
    match here.get_mut(leaf) {
        Some(toml::Value::Table(bound)) if bound.contains_key("value") => {
            bound.insert("value".into(), value.into());
        }
        Some(toml::Value::Table(_)) => bail!("{key:?} is a group of keys, not a value"),
        _ => {
            here.insert(leaf.into(), value.into());
        }
    }
    save(path, &t)
}

/// Removes `key`.
pub fn delete(path: &Path, key: &str) -> Result<()> {
    check_key(key)?;
    let mut t = load(path)?;
    let (parents, leaf) = match key.rsplit_once('.') {
        Some((p, l)) => (p.split('.').collect(), l),
        None => (Vec::new(), key),
    };
    let mut here = &mut t;
    for p in parents {
        here = here
            .get_mut(p)
            .and_then(toml::Value::as_table_mut)
            .ok_or_else(|| anyhow!("no profile value {key:?}"))?;
    }
    if here.remove(leaf).is_none() {
        bail!("no profile value {key:?}");
    }
    save(path, &t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("bagent-profile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("profile.toml")
    }

    #[test]
    fn set_show_and_delete_keep_bindings_and_stay_private() {
        let p = temp("edit");
        std::fs::write(
            &p,
            "card = { value = \"4242\", origins = [\"pay.test\"] }\n",
        )
        .unwrap();
        set(&p, "email", "me@x.test").unwrap();
        set(&p, "card", "5555").unwrap();
        set(&p, "address.city", "Kyiv").unwrap();
        assert_eq!(value(&p, "email").unwrap(), "me@x.test");
        assert_eq!(value(&p, "card").unwrap(), "5555");
        assert_eq!(value(&p, "address.city").unwrap(), "Kyiv");
        let v = bagent_guard::Vault::load(&p).unwrap();
        assert!(v.bound_to("card", "https://pay.test"), "binding kept");
        let mut keys = v.keys();
        keys.sort();
        assert_eq!(keys, ["address.city", "card", "email"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        delete(&p, "email").unwrap();
        assert!(value(&p, "email").is_err());
        assert!(delete(&p, "email").is_err());
        assert!(set(&p, "address", "x").is_err(), "a group is not a value");
        for bad in ["", "a b", "a..b", "{{profile.x}}"] {
            assert!(set(&p, bad, "x").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_broken_file_never_echoes_its_text() {
        let p = temp("broken");
        std::fs::write(&p, "secret = \"hunter2\nnope").unwrap();
        let e = value(&p, "secret").unwrap_err().to_string();
        assert!(!e.contains("hunter2"), "{e}");
    }
}
