//! The Druzhe skill (skills/druzhe), embedded and installed into each agent's skills folder,
//! like Fetchira's. Codex and Gemini CLI both load `~/.agents/skills`, so one copy there
//! serves both; Gemini gets `~/.gemini/skills` only when `.agents` isn't used. Our copies
//! carry `MARKER`; a `druzhe` skill without it is someone else's and is never overwritten.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

const SKILL: &str = include_str!("../../../skills/druzhe/SKILL.md");
const REFERENCES: &str = include_str!("../../../skills/druzhe/references.md");

/// The skill's folder name in every destination.
pub const NAME: &str = "druzhe";
/// Marks a skill folder Druzhe wrote (and so may update or remove).
pub const MARKER: &str =
    "<!-- druzhe-skill: written by `druzhe connect`; it is replaced on update -->";

/// The skill's files with `MARKER` added: after SKILL.md's frontmatter (which must come
/// first), and at the top of references.md.
pub fn files() -> [(&'static str, String); 2] {
    [
        ("SKILL.md", mark_after_frontmatter(SKILL)),
        ("references.md", format!("{MARKER}\n\n{REFERENCES}")),
    ]
}

fn mark_after_frontmatter(text: &str) -> String {
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---\n")
    {
        let split = 4 + end + "\n---\n".len();
        return format!("{}{MARKER}\n{}", &text[..split], &text[split..]);
    }
    format!("{MARKER}\n\n{text}")
}

/// `<parent>/skills/druzhe`, e.g. `~/.claude/skills/druzhe`.
pub fn dir(parent: &Path) -> PathBuf {
    parent.join("skills").join(NAME)
}

/// What is at a skill folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Missing,
    /// Ours and identical to the embedded files.
    Current,
    /// Ours, from another version.
    Stale,
    /// Someone else's (or a symlink): left alone.
    Foreign,
}

pub fn state(dir: &Path) -> State {
    match std::fs::symlink_metadata(dir) {
        Err(_) => return State::Missing,
        Ok(m) if !m.is_dir() => return State::Foreign,
        Ok(_) => {}
    }
    let read = |name: &str| {
        let p = dir.join(name);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_file() => std::fs::read_to_string(p).ok(),
            _ => None,
        }
    };
    match read("SKILL.md") {
        Some(s) if s.contains(MARKER) => {
            if files()
                .iter()
                .all(|(n, body)| read(n).as_deref() == Some(body))
            {
                State::Current
            } else {
                State::Stale
            }
        }
        Some(_) => State::Foreign,
        None if std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none()) => State::Missing,
        None => State::Foreign,
    }
}

/// Writes the skill into `dir` unless someone else's is there; returns the state it found.
pub fn install(dir: &Path) -> Result<State> {
    let found = state(dir);
    match found {
        State::Current => return Ok(found),
        State::Foreign => bail!(
            "{} holds a `{NAME}` skill Druzhe didn't write; left alone",
            dir.display()
        ),
        State::Missing | State::Stale => {}
    }
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    for (name, body) in files() {
        let p = dir.join(name);
        std::fs::write(&p, body).with_context(|| format!("write {}", p.display()))?;
    }
    Ok(found)
}

/// Removes the skill from `dir` if it is ours; true when it removed it.
pub fn remove(dir: &Path) -> Result<bool> {
    match state(dir) {
        State::Current | State::Stale => {
            std::fs::remove_dir_all(dir).with_context(|| format!("remove {}", dir.display()))?;
            Ok(true)
        }
        State::Missing | State::Foreign => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::temp_dir;

    #[test]
    fn the_marker_follows_the_frontmatter() {
        let [(_, skill), (_, refs)] = files();
        assert!(skill.starts_with("---\nname: druzhe\n"), "{skill}");
        let body = skill.split_once("\n---\n").unwrap().1;
        assert!(body.starts_with(MARKER), "{body}");
        assert!(refs.starts_with(MARKER));
        assert_eq!(
            mark_after_frontmatter("plain"),
            format!("{MARKER}\n\nplain")
        );
    }

    #[test]
    fn installs_updates_and_removes_only_its_own_skill() {
        let home = temp_dir("skills");
        let d = dir(&home.join(".claude"));
        assert_eq!(state(&d), State::Missing);
        assert_eq!(install(&d).unwrap(), State::Missing);
        assert_eq!(state(&d), State::Current);
        assert_eq!(install(&d).unwrap(), State::Current);

        std::fs::write(d.join("references.md"), format!("{MARKER}\nold")).unwrap();
        assert_eq!(state(&d), State::Stale);
        assert_eq!(install(&d).unwrap(), State::Stale);
        assert_eq!(state(&d), State::Current);

        assert!(remove(&d).unwrap());
        assert!(!d.exists());
        assert!(!remove(&d).unwrap());
    }

    #[test]
    fn someone_elses_skill_is_left_alone() {
        let home = temp_dir("skills-foreign");
        let d = dir(&home.join(".agents"));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), "---\nname: druzhe\n---\nmine\n").unwrap();
        assert_eq!(state(&d), State::Foreign);
        let e = install(&d).unwrap_err().to_string();
        assert!(e.contains("left alone"), "{e}");
        assert!(!remove(&d).unwrap());
        assert_eq!(
            std::fs::read_to_string(d.join("SKILL.md")).unwrap(),
            "---\nname: druzhe\n---\nmine\n"
        );
        // A folder with other files but no SKILL.md is not ours either.
        let other = dir(&home.join(".cursor"));
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("notes.txt"), "x").unwrap();
        assert_eq!(state(&other), State::Foreign);
    }
}
