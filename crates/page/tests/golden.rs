//! Golden snapshots rendered from captures recorded in Chrome (`tests/chrome.rs`).
//! Regenerate the `.txt` files with `UPDATE_GOLDEN=1 cargo test -p bagent-page --test golden`.

use std::path::{Path, PathBuf};

use bagent_core::{Snapshot, SnapshotOpts};
use bagent_page::{Capture, RefMap, render};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn load(name: &str) -> Capture {
    let raw = std::fs::read_to_string(dir().join(format!("{name}.capture.json"))).unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn interactive() -> SnapshotOpts {
    SnapshotOpts {
        interactive: true,
        ..Default::default()
    }
}

fn snap(name: &str, opts: &SnapshotOpts) -> Snapshot {
    render(&load(name), opts, &RefMap::new()).unwrap().0
}

fn golden(name: &str, mode: &str, opts: &SnapshotOpts) {
    let text = snap(name, opts).text + "\n";
    let path = dir().join(format!("{name}.{mode}.txt"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(text, want, "{}", path.display());
}

#[test]
fn golden_renders() {
    for name in ["form", "iframe", "clickable"] {
        golden(name, "full", &SnapshotOpts::default());
        golden(name, "interactive", &interactive());
    }
}

#[test]
fn form_interactive_fits_token_budget() {
    let s = snap("form", &interactive());
    let tokens = s.text.len().div_ceil(4);
    assert!(tokens <= 400, "{tokens} tokens:\n{}", s.text);
}

#[test]
fn interactive_lines_use_agent_browser_format() {
    let s = snap("form", &interactive());
    for line in s.text.lines() {
        let l = line.trim_start();
        assert!(l.starts_with("- "), "{line}");
        assert!(l.contains("[") && l.contains("ref=e"), "{line}");
    }
    assert!(
        s.text.contains(r#"- textbox "Full name" [required, ref=e"#),
        "{}",
        s.text
    );
    assert!(
        s.text
            .contains(r#"- checkbox "I accept the terms" [checked=false, ref=e"#)
    );
}

#[test]
fn snapshot_refs_index_the_text() {
    let s = snap("form", &interactive());
    assert_eq!(s.url, "file:///fixtures/form.html");
    assert_eq!(s.title, "Apply");
    for r in &s.refs {
        assert!(
            s.text.contains(&format!("ref={}]", r.r#ref.id()))
                || s.text.contains(&format!("ref={},", r.r#ref.id()))
        );
    }
    assert!(
        s.refs
            .iter()
            .any(|r| r.role == "button" && r.name == "Submit application")
    );
}

#[test]
fn iframe_content_is_inlined_with_frame_refs() {
    let s = snap("iframe", &interactive());
    let iframe_line = s.text.lines().position(|l| l.contains("- Iframe")).unwrap();
    let pay = s
        .text
        .lines()
        .position(|l| l.contains(r#"button "Pay""#))
        .unwrap();
    assert!(pay > iframe_line, "{}", s.text);
    let pay_ref = s.refs.iter().find(|r| r.name == "Pay").unwrap();
    assert!(
        pay_ref.frame_id.is_some(),
        "frame refs carry their frame id"
    );
}

#[test]
fn cursor_interactive_elements_get_refs() {
    let s = snap("clickable", &interactive());
    assert!(s.text.contains(r#""Open settings""#), "{}", s.text);
    assert!(
        s.text.contains("clickable [cursor:pointer, onclick]"),
        "{}",
        s.text
    );
    assert!(s.text.contains("Focusable panel"), "{}", s.text);
    assert!(s.text.contains("editable [contenteditable]"), "{}", s.text);
    assert!(
        s.text.contains(r#"- radio "Pro plan" [checked=true"#),
        "{}",
        s.text
    );
    // The card is the control; its <span> only inherits cursor:pointer.
    assert_eq!(
        s.text.matches("Nested text inherits").count(),
        1,
        "{}",
        s.text
    );
}

#[test]
fn resnapshot_of_same_document_keeps_refs_and_staging_is_isolated() {
    let cap = load("form");
    let (a, live) = render(&cap, &interactive(), &RefMap::new()).unwrap();
    let (b, _) = render(&cap, &interactive(), &live).unwrap();
    assert_eq!(a.text, b.text);

    let mut moved = cap.clone();
    moved.frame.loader = Some("other-document".into());
    moved.frame.loader_after = moved.frame.loader.clone();
    let (c, _) = render(&moved, &interactive(), &live).unwrap();
    assert!(c.refs.iter().all(|r| r.r#ref.0 as usize > a.refs.len()));
    assert_eq!(
        live.len(),
        a.refs.len(),
        "staged render left the live map alone"
    );
}
