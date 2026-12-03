//! Learned approvals: what each button on a site was seen to do when clicked, and the user's
//! standing choice for it. Kept in `effects.json` only the user can read (0600).
//!
//! An element is known by its site, role and accessible name (never a ref id or a name a
//! caller wrote), so a page that renames a button gets a new, unknown entry. One observed
//! data-changing request makes it `commits` for good; only the user's own choice relaxes it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bagent_core::relay::Remember;
use bagent_core::{Action, Effects, Element, Result};
use serde::{Deserialize, Serialize};

use crate::vault::write_private;

/// What clicking an element was seen to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// No data-changing request: it only changes the page (opens a dialog, a preview).
    UiOnly,
    /// It sent data to the site.
    Commits,
}

/// One remembered element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Learned {
    pub origin: String,
    pub role: String,
    /// Normalized accessible name.
    pub name: String,
    /// It belongs to a form.
    #[serde(default)]
    pub form: bool,
    /// `None` until an act on it was observed (the user chose before it ever ran).
    pub kind: Option<Kind>,
    /// The first data-changing request of the last act that sent any, e.g. `POST /stories`.
    pub last: Option<String>,
    /// Acts observed.
    pub seen: u32,
    /// The user's standing choice.
    pub user: Option<Remember>,
}

/// A [`Learned`] with its key, as listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedEntry {
    pub key: String,
    #[serde(flatten)]
    pub learned: Learned,
}

/// How memory decides an activation, before the classifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rule {
    /// The user chose "always allow on this site".
    UserAllow,
    /// The user chose "always ask".
    UserAsk,
    /// Seen sending data; holds what it sent last.
    Commits(String),
    /// Seen sending nothing.
    UiOnly,
    /// Never seen: the classifier decides.
    Unknown,
}

/// The element an action activates, as memory knows it; `None` when it can't be learned
/// (not a click or check, or the element has no name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sig {
    origin: String,
    role: String,
    name: String,
    form: bool,
}

impl Sig {
    pub(crate) fn of(action: &Action, el: Option<&Element>, origin: &str) -> Option<Self> {
        if !matches!(action, Action::Click { .. } | Action::Check { .. }) {
            return None;
        }
        let e = el?;
        let name = normalize(&e.name);
        if name.is_empty() || origin.is_empty() {
            return None;
        }
        let role = if e.role.is_empty() { &e.tag } else { &e.role };
        Some(Self {
            origin: origin.to_string(),
            role: role.clone(),
            name,
            form: e.in_form,
        })
    }

    fn key(&self) -> String {
        let form = if self.form { " in form" } else { "" };
        format!("{} {} {:?}{form}", self.origin, self.role, self.name)
    }
}

/// Lowercase, single-spaced, capped: the same button reads the same across visits.
fn normalize(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .chars()
        .take(100)
        .collect()
}

#[derive(Debug, Default)]
pub struct EffectsMemory {
    path: Option<PathBuf>,
    map: Mutex<BTreeMap<String, Learned>>,
}

impl EffectsMemory {
    /// Memory that is never saved (tests, one-off runs).
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Loads `path` if it exists; changes are written back to it.
    pub fn load(path: &Path) -> Result<Self> {
        let map = match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            path: Some(path.to_path_buf()),
            map: Mutex::new(map),
        })
    }

    pub fn list(&self) -> Vec<LearnedEntry> {
        crate::lock(&self.map)
            .iter()
            .map(|(k, v)| LearnedEntry {
                key: k.clone(),
                learned: v.clone(),
            })
            .collect()
    }

    /// Forgets one element; false if it was not remembered.
    pub fn forget(&self, key: &str) -> Result<bool> {
        let mut map = crate::lock(&self.map);
        if map.remove(key).is_none() {
            return Ok(false);
        }
        self.save(&map)?;
        Ok(true)
    }

    pub(crate) fn rule(&self, sig: &Sig) -> Rule {
        let map = crate::lock(&self.map);
        let Some(l) = map.get(&sig.key()) else {
            return Rule::Unknown;
        };
        match (l.user, l.kind) {
            (Some(Remember::Allow), _) => Rule::UserAllow,
            (Some(Remember::Ask), _) => Rule::UserAsk,
            (None, Some(Kind::Commits)) => {
                Rule::Commits(l.last.clone().unwrap_or_else(|| "data".into()))
            }
            (None, Some(Kind::UiOnly)) => Rule::UiOnly,
            (None, None) => Rule::Unknown,
        }
    }

    /// What the last act sent, when it was seen to send anything.
    pub(crate) fn last(&self, sig: &Sig) -> Option<String> {
        crate::lock(&self.map)
            .get(&sig.key())
            .filter(|l| l.kind == Some(Kind::Commits))
            .and_then(|l| l.last.clone())
    }

    /// Records what an act on `sig` was seen to do. `commits` is sticky.
    pub(crate) fn observe(&self, sig: &Sig, effects: &Effects) -> Result<()> {
        let mut map = crate::lock(&self.map);
        let l = map.entry(sig.key()).or_insert_with(|| Learned::new(sig));
        l.seen = l.seen.saturating_add(1);
        if let Some(m) = effects.mutations.first() {
            l.kind = Some(Kind::Commits);
            l.last = Some(m.clone());
        } else if l.kind.is_none() {
            l.kind = Some(Kind::UiOnly);
        }
        self.save(&map)
    }

    /// Records the user's standing choice for `sig`.
    pub(crate) fn set_user(&self, sig: &Sig, choice: Remember) -> Result<()> {
        let mut map = crate::lock(&self.map);
        map.entry(sig.key())
            .or_insert_with(|| Learned::new(sig))
            .user = Some(choice);
        self.save(&map)
    }

    fn save(&self, map: &BTreeMap<String, Learned>) -> Result<()> {
        match &self.path {
            Some(p) => write_private(p, &serde_json::to_vec_pretty(map)?),
            None => Ok(()),
        }
    }
}

impl Learned {
    fn new(sig: &Sig) -> Self {
        Self {
            origin: sig.origin.clone(),
            role: sig.role.clone(),
            name: sig.name.clone(),
            form: sig.form,
            kind: None,
            last: None,
            seen: 0,
            user: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::Target;

    fn button(name: &str) -> Element {
        Element {
            role: "button".into(),
            name: name.into(),
            text: name.into(),
            tag: "button".into(),
            submits: false,
            in_form: false,
            search: false,
            new_tab: false,
            origin: None,
            missing: vec![],
        }
    }

    fn click() -> Action {
        Action::Click {
            target: Target::Ref("e1".parse().unwrap()),
        }
    }

    fn sig(name: &str) -> Sig {
        Sig::of(&click(), Some(&button(name)), "https://x.test").unwrap()
    }

    fn sent(m: &[&str]) -> Effects {
        Effects {
            mutations: m.iter().map(|s| s.to_string()).collect(),
            navigated: false,
        }
    }

    #[test]
    fn only_named_clicks_and_checks_are_learned() {
        let b = button("Publish");
        assert!(Sig::of(&click(), Some(&b), "https://x.test").is_some());
        assert!(Sig::of(&click(), None, "https://x.test").is_none());
        assert!(Sig::of(&click(), Some(&button("  ")), "https://x.test").is_none());
        let upload = Action::Upload {
            target: Target::Ref("e1".parse().unwrap()),
            paths: vec![],
        };
        assert!(Sig::of(&upload, Some(&b), "https://x.test").is_none());
        let press = Action::Press {
            key: "Enter".into(),
        };
        assert!(Sig::of(&press, Some(&b), "https://x.test").is_none());
        // The same button, however its name is spaced or cased.
        assert_eq!(sig("Publish  Now").key(), sig("publish now").key());
        assert_ne!(sig("Publish").key(), sig("Publish now").key());
    }

    #[test]
    fn commits_is_sticky_and_ui_only_is_learned() {
        let m = EffectsMemory::in_memory();
        let s = sig("Publish now");
        assert_eq!(m.rule(&s), Rule::Unknown);
        m.observe(&s, &sent(&[])).unwrap();
        assert_eq!(m.rule(&s), Rule::UiOnly);
        m.observe(&s, &sent(&["POST /publish", "PUT /x"])).unwrap();
        assert_eq!(m.rule(&s), Rule::Commits("POST /publish".into()));
        m.observe(&s, &sent(&[])).unwrap();
        assert_eq!(m.rule(&s), Rule::Commits("POST /publish".into()));
        assert_eq!(m.last(&s).as_deref(), Some("POST /publish"));
        let l = &m.list()[0];
        assert_eq!(l.learned.seen, 3);
        assert_eq!(l.key, "https://x.test button \"publish now\"");
    }

    #[test]
    fn the_users_choice_wins_and_forget_resets() {
        let m = EffectsMemory::in_memory();
        let s = sig("Send");
        m.set_user(&s, Remember::Allow).unwrap();
        assert_eq!(m.list()[0].learned.kind, None);
        m.observe(&s, &sent(&["POST /send"])).unwrap();
        assert_eq!(m.rule(&s), Rule::UserAllow);
        m.set_user(&s, Remember::Ask).unwrap();
        assert_eq!(m.rule(&s), Rule::UserAsk);
        let key = m.list()[0].key.clone();
        assert!(m.forget(&key).unwrap());
        assert!(!m.forget(&key).unwrap());
        assert_eq!(m.rule(&s), Rule::Unknown);
    }

    #[test]
    fn saved_privately_and_reloaded() {
        let dir = std::env::temp_dir().join(format!("bagent-effects-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("effects.json");
        let m = EffectsMemory::load(&path).unwrap();
        m.observe(&sig("Publish"), &sent(&[])).unwrap();
        m.observe(&sig("Publish now"), &sent(&["POST /p"])).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let again = EffectsMemory::load(&path).unwrap();
        assert_eq!(again.rule(&sig("Publish")), Rule::UiOnly);
        assert_eq!(
            again.rule(&sig("Publish now")),
            Rule::Commits("POST /p".into())
        );
        let list = again.list();
        let ui = list.iter().find(|e| e.learned.name == "publish").unwrap();
        let v = serde_json::to_value(ui).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "key": "https://x.test button \"publish\"",
                "origin": "https://x.test", "role": "button", "name": "publish", "form": false,
                "kind": "ui_only", "last": null, "seen": 1, "user": null,
            })
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
