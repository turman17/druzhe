//! Line diff between two snapshot texts, so a caller can send only what changed, headed by
//! a summary of the controls an action revealed, added or removed.
//!
//! Ported from agent-browser (Apache-2.0, https://github.com/vercel-labs/agent-browser,
//! `cli/src/native/diff.rs`, `diff_snapshots`).

use std::collections::BTreeMap;

use similar::{ChangeTag, TextDiff};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnapshotDiff {
    /// Unified diff with 3 lines of context; empty when unchanged.
    pub diff: String,
    pub additions: usize,
    pub removals: usize,
    pub unchanged: usize,
    /// What happened to the controls, e.g. `revealed 3: e7 button "Browse File", …`; empty
    /// when no control appeared, went or came on screen.
    pub summary: String,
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
    out.summary = summary(before, after);
    out.diff = d
        .unified_diff()
        .context_radius(3)
        .header("before", "after")
        .to_string();
    out
}

/// Lists shown per kind of change in the summary.
const SUMMARY_ITEMS: usize = 6;

/// Each control line by ref: its `role "name"` and whether it is off-screen.
fn controls(text: &str) -> BTreeMap<&str, (&str, bool)> {
    text.lines()
        .filter_map(|l| {
            let at = l.find("ref=")? + 4;
            let id = l[at..].split([',', ']']).next()?;
            let line = l.trim_start().trim_start_matches("- ");
            let label = line.split(" [").next().unwrap_or(line);
            Some((id, (label, l.contains("offscreen"))))
        })
        .collect()
}

/// `revealed …; new …; gone …; hidden …`: controls that came on screen, appeared, went or
/// moved off screen. An agent reads what an unnamed button opened from this.
fn summary(before: &str, after: &str) -> String {
    let (b, a) = (controls(before), controls(after));
    let mut kinds: [(&str, Vec<String>); 4] = Default::default();
    kinds[0].0 = "revealed";
    kinds[1].0 = "new";
    kinds[2].0 = "gone";
    kinds[3].0 = "hidden";
    let item = |id: &str, label: &str| format!("{id} {label}");
    for (id, &(label, off)) in &a {
        match b.get(id) {
            None if !off => kinds[1].1.push(item(id, label)),
            Some(&(_, true)) if !off => kinds[0].1.push(item(id, label)),
            Some(&(_, false)) if off => kinds[3].1.push(item(id, label)),
            _ => {}
        }
    }
    for (id, &(label, _)) in &b {
        if !a.contains_key(id) {
            kinds[2].1.push(item(id, label));
        }
    }
    kinds
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| {
            let shown = v
                .iter()
                .take(SUMMARY_ITEMS)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            match v.len().checked_sub(SUMMARY_ITEMS).filter(|&n| n > 0) {
                Some(more) => format!("{k} {}: {shown}, … (+{more} more)", v.len()),
                None => format!("{k} {}: {shown}", v.len()),
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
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

    #[test]
    fn summary_says_what_came_on_screen_appeared_and_went() {
        let before = "- button [ref=e1]\n- button \"Browse File\" [offscreen, ref=e7]\n\
                      - link \"Old\" [ref=e3]\n- button \"Save\" [ref=e4]\n";
        let after = "- button [ref=e1]\n- button \"Browse File\" [ref=e7]\n\
                     - textbox \"Tags\" [ref=e9]: x\n- button \"Save\" [offscreen, ref=e4]\n";
        assert_eq!(
            diff_snapshots(before, after).summary,
            "revealed 1: e7 button \"Browse File\"; new 1: e9 textbox \"Tags\"; \
             gone 1: e3 link \"Old\"; hidden 1: e4 button \"Save\""
        );
        assert_eq!(diff_snapshots(before, before).summary, "");
    }

    #[test]
    fn a_long_summary_names_the_first_few() {
        let before: String = (1..=9)
            .map(|i| format!("- button \"B{i}\" [offscreen, ref=e{i}]\n"))
            .collect();
        let after = before.replace("offscreen, ", "");
        let s = diff_snapshots(&before, &after).summary;
        assert!(s.starts_with("revealed 9: e1 button \"B1\", "), "{s}");
        assert!(s.ends_with(", … (+3 more)"), "{s}");
    }
}
