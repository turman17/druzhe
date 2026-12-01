use std::fmt;
use std::path::{Path, PathBuf};

use bagent_core::{Action, Error, Result};

/// User profile values (`profile.toml`) for `{{profile.key}}` placeholders. Values never
/// appear in `Debug`; resolved output is wrapped in [`Resolved`] so it can't be logged by
/// accident.
pub struct Vault {
    table: toml::Table,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vault")
            .field("keys", &self.table.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// A value with vault secrets substituted in. `Debug` is redacted and there is no `Display`
/// or `Serialize`; use [`Resolved::expose`] only to hand the value to the browser.
pub struct Resolved<T>(T);

impl<T> Resolved<T> {
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> fmt::Debug for Resolved<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Resolved(<redacted>)")
    }
}

impl Vault {
    /// `$XDG_CONFIG_HOME/browser-agent/profile.toml`, else `~/.config/browser-agent/profile.toml`.
    pub fn default_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("browser-agent").join("profile.toml"))
    }

    pub fn load(path: &Path) -> Result<Self> {
        let s = std::fs::read_to_string(path)?;
        // The toml error can quote the offending line, which may hold a secret.
        let table = s
            .parse::<toml::Table>()
            .map_err(|_| Error::Parse(format!("invalid TOML in {}", path.display())))?;
        Ok(Self { table })
    }

    pub fn from_toml(s: &str) -> Result<Self> {
        let table = s
            .parse::<toml::Table>()
            .map_err(|_| Error::Parse("invalid profile TOML".into()))?;
        Ok(Self { table })
    }

    fn lookup(&self, key: &str) -> Result<String> {
        let missing = || Error::NotFound(format!("profile key {key:?}"));
        let mut parts = key.split('.');
        let mut v = self.table.get(parts.next().ok_or_else(missing)?);
        for p in parts {
            v = v.and_then(|v| v.as_table()).and_then(|t| t.get(p));
        }
        match v.ok_or_else(missing)? {
            toml::Value::String(s) => Ok(s.clone()),
            toml::Value::Integer(i) => Ok(i.to_string()),
            toml::Value::Float(f) => Ok(f.to_string()),
            toml::Value::Boolean(b) => Ok(b.to_string()),
            _ => Err(Error::Parse(format!("profile key {key:?} is not a scalar"))),
        }
    }

    /// Replaces every `{{profile.key}}` (inner whitespace allowed) in one pass; substituted
    /// values are not scanned again. Other `{{...}}` text is left alone. A missing key fails.
    pub fn resolve_str(&self, s: &str) -> Result<Resolved<String>> {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = after.find("}}") else {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            };
            match after[..end].trim().strip_prefix("profile.") {
                Some(key) => out.push_str(&self.lookup(key)?),
                None => out.push_str(&rest[start..start + 2 + end + 2]),
            }
            rest = &after[end + 2..];
        }
        out.push_str(rest);
        Ok(Resolved(out))
    }

    /// Resolves the string fields of an action right before it runs. Keep the original
    /// action for flows and the audit log.
    pub fn resolve_action(&self, action: &Action) -> Result<Resolved<Action>> {
        let r = |s: &String| self.resolve_str(s).map(|v| v.0);
        let all = |v: &Vec<String>| v.iter().map(r).collect::<Result<Vec<_>>>();
        let mut a = action.clone();
        match &mut a {
            Action::Navigate { url } => *url = r(url)?,
            Action::Fill { value, .. } => *value = r(value)?,
            Action::Type { text, .. } => *text = r(text)?,
            Action::Select { values, .. } => *values = all(values)?,
            Action::Upload { paths, .. } => *paths = all(paths)?,
            Action::Click { .. }
            | Action::Check { .. }
            | Action::Press { .. }
            | Action::Scroll { .. }
            | Action::Wait { .. } => {}
        }
        Ok(Resolved(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Ref;

    const PROFILE: &str = r#"
        email = "me@x.test"
        phone = 5551234
        password = "hunter2"
        evil = "{{profile.password}}"
        [address]
        city = "Kyiv"
    "#;

    fn vault() -> Vault {
        Vault::from_toml(PROFILE).unwrap()
    }

    #[test]
    fn resolves_placeholders() {
        let v = vault();
        let r = v
            .resolve_str("{{profile.email}} / {{ profile.phone }} / {{profile.address.city}}")
            .unwrap();
        assert_eq!(r.expose(), "me@x.test / 5551234 / Kyiv");
    }

    #[test]
    fn leaves_other_text_alone() {
        let v = vault();
        for s in ["plain", "{{other.x}}", "%var%", "open {{ only", "{{}}"] {
            assert_eq!(v.resolve_str(s).unwrap().expose(), s);
        }
    }

    #[test]
    fn missing_key_is_an_error() {
        let v = vault();
        assert!(matches!(
            v.resolve_str("{{profile.nope}}"),
            Err(Error::NotFound(_))
        ));
        assert!(v.resolve_str("{{profile.address}}").is_err());
    }

    #[test]
    fn values_are_not_rescanned() {
        let v = vault();
        assert_eq!(
            v.resolve_str("{{profile.evil}}").unwrap().expose(),
            "{{profile.password}}"
        );
    }

    #[test]
    fn values_never_in_debug() {
        let v = vault();
        let dbg = format!("{v:?}");
        assert!(
            dbg.contains("password") && !dbg.contains("hunter2"),
            "{dbg}"
        );
        let r = v.resolve_str("{{profile.password}}").unwrap();
        assert!(!format!("{r:?}").contains("hunter2"));
    }

    #[test]
    fn parse_errors_do_not_echo_the_file() {
        let err = Vault::from_toml("password = hunter2 oops").unwrap_err();
        assert!(!err.to_string().contains("hunter2"));
        let p = std::env::temp_dir().join(format!("bagent-vault-{}.toml", std::process::id()));
        std::fs::write(&p, "password = hunter2 oops").unwrap();
        let err = Vault::load(&p).unwrap_err();
        std::fs::remove_file(&p).unwrap();
        assert!(!err.to_string().contains("hunter2"));
    }

    #[test]
    fn loads_from_injected_path() {
        let p = std::env::temp_dir().join(format!("bagent-vault-ok-{}.toml", std::process::id()));
        std::fs::write(&p, PROFILE).unwrap();
        let v = Vault::load(&p).unwrap();
        std::fs::remove_file(&p).unwrap();
        assert_eq!(
            v.resolve_str("{{profile.email}}").unwrap().expose(),
            "me@x.test"
        );
        assert!(Vault::load(&p).is_err());
    }

    #[test]
    fn resolves_action_fields_without_touching_original() {
        let v = vault();
        let a = Action::Fill {
            target: Ref(1).into(),
            value: "{{profile.email}}".into(),
        };
        let r = v.resolve_action(&a).unwrap();
        assert_eq!(
            r.expose(),
            &Action::Fill {
                target: Ref(1).into(),
                value: "me@x.test".into()
            }
        );
        assert!(matches!(&a, Action::Fill { value, .. } if value == "{{profile.email}}"));
        let up = Action::Upload {
            target: Ref(2).into(),
            paths: vec!["{{profile.nope}}".into()],
        };
        assert!(v.resolve_action(&up).is_err());
    }
}
