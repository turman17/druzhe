//! Line diff between two snapshot texts, so a caller can send only what changed.
//!
//! Ported from agent-browser (Apache-2.0, https://github.com/vercel-labs/agent-browser,
//! `cli/src/native/diff.rs`, `diff_snapshots`).

use similar::{ChangeTag, TextDiff};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnapshotDiff {
    /// Unified diff with 3 lines of context; empty when unchanged.
    pub diff: String,
    pub additions: usize,
    pub removals: usize,
    pub unchanged: usize,
}

impl SnapshotDiff {
    pub fn changed(&self) -> bool {
        self.additions > 0 || self.removals > 0
    }
}

pub fn diff_snapshots(before: &str, after: &str) -> SnapshotDiff {
    if before == after {
        return SnapshotDiff {
            unchanged: before.lines().count(),
            ..Default::default()
        };
    }
    let d = TextDiff::from_lines(before, after);
    let mut out = SnapshotDiff::default();
    for c in d.iter_all_changes() {
        match c.tag() {
            ChangeTag::Insert => out.additions += 1,
            ChangeTag::Delete => out.removals += 1,
            ChangeTag::Equal => out.unchanged += 1,
        }
    }
    out.diff = d
        .unified_diff()
        .context_radius(3)
        .header("before", "after")
        .to_string();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_is_unchanged() {
        let d = diff_snapshots("a\nb\n", "a\nb\n");
        assert!(!d.changed());
        assert_eq!(d.unchanged, 2);
        assert!(d.diff.is_empty());
    }

    #[test]
    fn reports_changed_lines() {
        let before = "- button \"Go\" [ref=e1]\n- checkbox \"Agree\" [checked=false, ref=e2]\n";
        let after = "- button \"Go\" [ref=e1]\n- checkbox \"Agree\" [checked=true, ref=e2]\n";
        let d = diff_snapshots(before, after);
        assert_eq!((d.additions, d.removals, d.unchanged), (1, 1, 1));
        assert!(
            d.diff
                .contains("-- checkbox \"Agree\" [checked=false, ref=e2]")
        );
        assert!(
            d.diff
                .contains("+- checkbox \"Agree\" [checked=true, ref=e2]")
        );
    }
}
