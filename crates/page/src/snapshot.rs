//! Snapshot rendering: AX tree + cursor-interactive scan -> agent-browser line format with
//! durable refs. Pure over a `Capture`, so recorded captures make golden tests.
//!
//! Ported from agent-browser (Apache-2.0, https://github.com/vercel-labs/agent-browser,
//! `cli/src/native/snapshot.rs`: build_tree, assign_refs, hint_targets, render_tree,
//! compact_tree, iframe inlining). Changed: CDP I/O split out into `capture.rs`, refs are
//! `bagent_core::Ref`, the link `url=` option and per-node frame contexts are dropped.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bagent_core::{Error, RefInfo, Result, Snapshot, SnapshotOpts};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ax::{AxNode, AxProperty};
use crate::refs::{RefEntry, RefMap};

pub(crate) const INTERACTIVE_ROLES: &[&str] = &[
    "button",
    "link",
    "textbox",
    "checkbox",
    "radio",
    "combobox",
    "listbox",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "searchbox",
    "slider",
    "spinbutton",
    "switch",
    "tab",
    "treeitem",
    "DisclosureTriangle",
    "ColorWell",
    "Iframe",
];

const TABLE_CELL_ROLES: &[&str] = &["cell", "gridcell", "columnheader", "rowheader"];

const CONTENT_ROLES: &[&str] = &[
    "heading",
    "listitem",
    "article",
    "region",
    "main",
    "navigation",
];

const ZERO_WIDTH_CHARS: &[char] = &['\u{FEFF}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}'];

/// Child frames are inlined up to this depth.
pub(crate) const MAX_IFRAME_DEPTH: usize = 4;

/// Everything a snapshot needs from the browser, captured in one pass. Serializable so tests
/// can replay recorded pages without Chrome.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Capture {
    pub url: String,
    pub title: String,
    pub page_session: Option<String>,
    pub frame: FrameCapture,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameCapture {
    /// `None` for the top document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    /// CDP session the frame was read through (its own for out-of-process iframes).
    pub session: Option<String>,
    /// Loader before and after reading the tree; differing means it navigated mid-snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader_after: Option<String>,
    pub nodes: Vec<AxNode>,
    /// Cursor-interactive elements by backend node id (top document only).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cursor: BTreeMap<i64, CursorInfo>,
    /// Disambiguation hints by backend node id, for controls with empty or shared labels.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hints: BTreeMap<i64, String>,
    /// Backend ids laid out where no scrolling reaches: past the page's left or right edge or
    /// above its top, like a side panel slid shut (top document only).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub offscreen: BTreeSet<i64>,
    /// Backend ids that look chosen by styling alone (a filled pill among white ones; top
    /// document only).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub chosen: BTreeSet<i64>,
    /// Backend ids under the scope selector, mapped to the page-order index of their match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<BTreeMap<i64, usize>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildFrame>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChildFrame {
    /// Backend id of the `<iframe>` element in the parent frame.
    pub backend_node_id: i64,
    /// `title` or `name` attribute, shown when the iframe has no accessible name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<FrameCapture>,
}

/// An element that acts as a control without an interactive role (cursor:pointer, onclick,
/// tabindex, contenteditable).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorInfo {
    /// `clickable`, `focusable` or `editable`.
    pub kind: String,
    pub hints: Vec<String>,
    /// Trimmed textContent, used as the label when the accessible name is empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// `radio` or `checkbox` when it wraps a hidden input of that type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_checked: Option<String>,
    /// Native tag (a, summary, ...); dropped when the AX tree already gives it an interactive role.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native: bool,
}

impl CursorInfo {
    /// Parses one item produced by the cursor scan script.
    pub fn from_scan(v: &Value) -> Self {
        let flag = |k: &str| v[k].as_bool().unwrap_or(false);
        let (pointer, onclick, tabindex, editable) = (
            flag("hasCursorPointer"),
            flag("hasOnClick"),
            flag("hasTabIndex"),
            flag("isEditable"),
        );
        let kind = if pointer || onclick {
            "clickable"
        } else if editable {
            "editable"
        } else {
            "focusable"
        };
        let hints = [
            (pointer, "cursor:pointer"),
            (onclick, "onclick"),
            (tabindex, "tabindex"),
            (editable, "contenteditable"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, h)| h.to_string())
        .collect();
        Self {
            kind: kind.into(),
            hints,
            text: v["text"].as_str().unwrap_or("").trim().to_string(),
            hidden_input: v["hiddenInputType"]
                .as_str()
                .filter(|t| matches!(*t, "radio" | "checkbox"))
                .map(str::to_string),
            hidden_checked: v["hiddenInputChecked"].as_str().map(str::to_string),
            native: flag("isNative"),
        }
    }
}

#[derive(Debug, Default)]
struct TreeNode {
    role: String,
    name: String,
    display_name: Option<String>,
    level: Option<i64>,
    checked: Option<String>,
    /// `aria-pressed` of a toggle button: true, false or mixed.
    pressed: Option<String>,
    expanded: Option<bool>,
    selected: bool,
    disabled: bool,
    required: bool,
    value_text: Option<String>,
    backend_node_id: Option<i64>,
    children: Vec<usize>,
    parent: Option<usize>,
    wants_ref: bool,
    ref_id: Option<bagent_core::Ref>,
    cursor: Option<CursorInfo>,
    hint: Option<String>,
    /// Laid out where no scrolling reaches (a closed side panel).
    offscreen: bool,
    /// Looks chosen by styling alone; shown only when no ARIA state says so.
    looks_selected: bool,
}

impl TreeNode {
    /// The name an interactive snapshot prints: the accessible name, or the cursor text.
    fn label(&self) -> &str {
        match &self.cursor {
            Some(c) if self.name.is_empty() => &c.text,
            _ => &self.name,
        }
    }
}

/// A field value longer than this is cut in the snapshot; `read` gives all of it.
const VALUE_MAX_CHARS: usize = 300;

/// `v`, cut to `VALUE_MAX_CHARS` with how much was left out (a rich editor holds a whole
/// article).
fn clip_value(v: &str) -> String {
    let n = v.chars().count();
    if n <= VALUE_MAX_CHARS {
        return v.to_string();
    }
    let head: String = v.chars().take(VALUE_MAX_CHARS).collect();
    format!(
        "{head}… ({} more chars; `read` the ref for all of it)",
        n - VALUE_MAX_CHARS
    )
}

fn normalize_name(name: &str) -> String {
    name.chars()
        .filter_map(|c| match c {
            '\u{00A0}' => Some(' '),
            c if ZERO_WIDTH_CHARS.contains(&c) => None,
            c => Some(c),
        })
        .collect()
}

fn build_tree(nodes: &[AxNode]) -> (Vec<TreeNode>, Vec<usize>) {
    let mut tree: Vec<TreeNode> = Vec::with_capacity(nodes.len());
    let mut id_to_idx: HashMap<&str, usize> = HashMap::new();

    for (i, node) in nodes.iter().enumerate() {
        id_to_idx.insert(node.node_id.as_str(), i);
        let role = node.role();
        if (node.ignored && role != "RootWebArea") || role == "InlineTextBox" {
            tree.push(TreeNode::default());
            continue;
        }
        let mut t = TreeNode {
            name: node.name(),
            value_text: match node.value.as_ref().and_then(|v| v.value.as_ref()) {
                Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            },
            backend_node_id: node.backend_dom_node_id,
            role,
            ..Default::default()
        };
        apply_properties(&mut t, &node.properties);
        tree.push(t);
    }

    for (i, node) in nodes.iter().enumerate() {
        for cid in &node.child_ids {
            if let Some(&c) = id_to_idx.get(cid.as_str()) {
                tree[i].children.push(c);
                tree[c].parent = Some(i);
            }
        }
    }

    // Runs of StaticText siblings are one piece of text split by inline markup: merge them
    // into the first, and drop a lone StaticText child that repeats its parent's name.
    for i in 0..tree.len() {
        if tree[i].role.is_empty() || tree[i].children.is_empty() {
            continue;
        }
        let kids = tree[i].children.clone();
        let mut start = 0;
        while start < kids.len() {
            if tree[kids[start]].role != "StaticText" {
                start += 1;
                continue;
            }
            let mut end = start + 1;
            while end < kids.len() && tree[kids[end]].role == "StaticText" {
                end += 1;
            }
            if end > start + 1 {
                let merged: String = kids[start..end]
                    .iter()
                    .map(|&k| tree[k].name.clone())
                    .collect();
                tree[kids[start]].name = merged;
                for &k in &kids[start + 1..end] {
                    tree[k] = TreeNode::default();
                }
            }
            start = end;
        }
        if kids.len() == 1
            && tree[kids[0]].role == "StaticText"
            && tree[i].name == tree[kids[0]].name
        {
            tree[kids[0]] = TreeNode::default();
        }
    }

    let mut is_child = vec![false; tree.len()];
    for n in &tree {
        for &c in &n.children {
            is_child[c] = true;
        }
    }
    let roots = (0..tree.len()).filter(|&i| !is_child[i]).collect();
    (tree, roots)
}

fn apply_properties(t: &mut TreeNode, props: &[AxProperty]) {
    for p in props {
        let v = p.value.value.as_ref();
        match p.name.as_str() {
            "level" => t.level = v.and_then(Value::as_i64),
            "checked" => {
                t.checked = v.map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => b.to_string(),
                    _ => "false".into(),
                })
            }
            "pressed" => {
                t.pressed = v.map(|v| match v {
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => b.to_string(),
                    _ => "false".into(),
                })
            }
            "expanded" => t.expanded = v.and_then(Value::as_bool),
            "selected" => t.selected = v.and_then(Value::as_bool).unwrap_or(false),
            "disabled" => t.disabled = v.and_then(Value::as_bool).unwrap_or(false),
            "required" => t.required = v.and_then(Value::as_bool).unwrap_or(false),
            _ => {}
        }
    }
}

/// Builds the tree, promotes labels wrapping hidden radio/checkbox inputs, and marks the nodes
/// that get refs (interactive roles, cells, named content, cursor-interactive elements).
fn prepare(nodes: &[AxNode], cursor: &BTreeMap<i64, CursorInfo>) -> (Vec<TreeNode>, Vec<usize>) {
    let (mut tree, roots) = build_tree(nodes);
    for n in &mut tree {
        let info = n.backend_node_id.and_then(|b| cursor.get(&b));
        // A <label> wrapping a display:none input is exposed only as an unnamed LabelText.
        if let Some(c) = info.filter(|_| matches!(n.role.as_str(), "LabelText" | "generic"))
            && let Some(kind) = &c.hidden_input
        {
            n.role = kind.clone();
            if n.name.is_empty() {
                n.name = c.text.clone();
            }
            if c.hidden_checked.is_some() {
                n.checked = c.hidden_checked.clone();
            }
        }
        let role = n.role.as_str();
        n.wants_ref = INTERACTIVE_ROLES.contains(&role)
            || TABLE_CELL_ROLES.contains(&role)
            || (CONTENT_ROLES.contains(&role) && !n.name.is_empty())
            || info.is_some();
        if n.wants_ref {
            n.cursor = info.cloned();
        }
    }
    (tree, roots)
}

/// Backend ids of ref'd controls whose printed label is empty or shared with another ref.
fn hint_targets(tree: &[TreeNode]) -> Vec<i64> {
    let mut counts: HashMap<(&str, &str), usize> = HashMap::new();
    for n in tree.iter().filter(|n| n.wants_ref) {
        *counts.entry((n.role.as_str(), n.label())).or_default() += 1;
    }
    tree.iter()
        .filter(|n| n.wants_ref)
        .filter(|n| {
            n.cursor.is_some()
                || (INTERACTIVE_ROLES.contains(&n.role.as_str()) && n.role != "Iframe")
        })
        .filter(|n| n.label().is_empty() || counts[&(n.role.as_str(), n.label())] > 1)
        .filter_map(|n| n.backend_node_id)
        .collect()
}

/// Nodes the capture should fetch hints for.
pub(crate) fn hint_candidates(nodes: &[AxNode], cursor: &BTreeMap<i64, CursorInfo>) -> Vec<i64> {
    hint_targets(&prepare(nodes, cursor).0)
}

/// Iframe elements of a frame, as backend ids, for the capture to descend into.
pub(crate) fn iframe_nodes(nodes: &[AxNode]) -> Vec<i64> {
    nodes
        .iter()
        .filter(|n| !n.ignored && n.role() == "Iframe")
        .filter_map(|n| n.backend_dom_node_id)
        .collect()
}

/// Native elements the AX tree already ref's as interactive don't need a cursor entry.
pub(crate) fn drop_natively_interactive(cursor: &mut BTreeMap<i64, CursorInfo>, nodes: &[AxNode]) {
    let interactive: std::collections::HashSet<i64> = nodes
        .iter()
        .filter(|n| !n.ignored)
        .filter(|n| {
            let r = n.role();
            INTERACTIVE_ROLES.contains(&r.as_str()) && r != "Iframe"
        })
        .filter_map(|n| n.backend_dom_node_id)
        .collect();
    cursor.retain(|b, c| !(c.native && interactive.contains(b)));
}

/// Node indices in document (depth-first) order.
fn dfs_order(tree: &[TreeNode], roots: &[usize]) -> Vec<usize> {
    let mut order = Vec::with_capacity(tree.len());
    let mut stack: Vec<usize> = roots.iter().rev().copied().collect();
    while let Some(i) = stack.pop() {
        order.push(i);
        stack.extend(tree[i].children.iter().rev());
    }
    order
}

/// Allocates refs in document order, so a fresh page reads e1, e2, ... top to bottom.
fn assign_refs(
    tree: &mut [TreeNode],
    order: &[usize],
    refs: &mut RefMap,
    page_session: Option<&str>,
    fc: &FrameCapture,
    known: bool,
) {
    let frame = fc.frame_id.as_deref();
    let mut counts: HashMap<(String, String), usize> = HashMap::new();
    let mut nths = Vec::new();
    for &i in order.iter().filter(|&&i| tree[i].wants_ref) {
        let n = &tree[i];
        let c = counts.entry((n.role.clone(), n.name.clone())).or_default();
        nths.push((i, *c));
        *c += 1;
    }
    for (i, nth) in nths {
        let n = &mut tree[i];
        let dup = counts[&(n.role.clone(), n.name.clone())] > 1;
        let r = refs.allocate(page_session, frame, n.backend_node_id, known);
        let entry = RefEntry {
            backend_node_id: n.backend_node_id,
            role: n.role.clone(),
            name: n.name.clone(),
            nth: dup.then_some(nth),
            frame_id: fc.frame_id.clone(),
            document: None,
        };
        refs.insert(r, entry, page_session, frame);
        n.ref_id = Some(r);
        n.hint = n.backend_node_id.and_then(|b| fc.hints.get(&b).cloned());
        n.offscreen = n.backend_node_id.is_some_and(|b| fc.offscreen.contains(&b));
        n.looks_selected = n.backend_node_id.is_some_and(|b| fc.chosen.contains(&b))
            && !n.selected
            && n.checked.is_none()
            && n.pressed.is_none();
    }
}

fn render_tree(
    tree: &[TreeNode],
    idx: usize,
    indent: usize,
    out: &mut String,
    opts: &SnapshotOpts,
) {
    let node = &tree[idx];
    let recurse = |out: &mut String, indent| {
        for &c in &node.children {
            render_tree(tree, c, indent, out, opts);
        }
    };
    // Interactive snapshots drop text, but an alert or status is often the page's answer to
    // the last action (a validation error): kept as one line, empty ones dropped.
    if opts.interactive
        && node.ref_id.is_none()
        && matches!(node.role.as_str(), "alert" | "alertdialog" | "status")
    {
        let mut text = node.name.clone();
        if text.trim().is_empty() {
            collect_text(tree, idx, &mut text);
        }
        let text = normalize_name(&text);
        if !text.trim().is_empty() {
            out.push_str(&format!(
                "{}- {}: {}\n",
                "  ".repeat(indent),
                node.role,
                text.trim()
            ));
            // Its buttons (an alertdialog's) still get their ref lines.
            return recurse(out, indent + 1);
        }
        return recurse(out, indent);
    }
    if node.role.is_empty()
        || (node.role == "generic" && node.ref_id.is_none() && node.children.len() <= 1)
        || (node.role == "StaticText" && normalize_name(&node.name).trim().is_empty())
        || node.role == "RootWebArea"
        || node.role == "WebArea"
        || (opts.interactive && node.ref_id.is_none())
    {
        return recurse(out, indent);
    }
    if opts.depth.is_some_and(|d| indent > d as usize) {
        return;
    }
    let mut line = format!("{}- {}", "  ".repeat(indent), node.role);
    let name = if !node.name.is_empty() {
        node.name.as_str()
    } else if node.role == "Iframe" {
        node.display_name.as_deref().unwrap_or("")
    } else if opts.interactive {
        node.label()
    } else {
        ""
    };
    if !name.is_empty() {
        line.push(' ');
        line.push_str(&serde_json::to_string(normalize_name(name).trim()).unwrap_or_default());
    }

    let mut attrs = Vec::new();
    if let Some(l) = node.level {
        attrs.push(format!("level={l}"));
    }
    if let Some(c) = &node.checked {
        attrs.push(format!("checked={c}"));
    }
    if let Some(p) = &node.pressed {
        attrs.push(format!("pressed={p}"));
    }
    if let Some(e) = node.expanded {
        attrs.push(format!("expanded={e}"));
    }
    for (on, a) in [
        (node.selected, "selected"),
        (node.disabled, "disabled"),
        (node.required, "required"),
        (node.looks_selected, "looks-selected"),
        (node.offscreen, "offscreen"),
    ] {
        if on {
            attrs.push(a.to_string());
        }
    }
    if let Some(r) = node.ref_id {
        attrs.push(format!("ref={}", r.id()));
    }
    if !attrs.is_empty() {
        line.push_str(&format!(" [{}]", attrs.join(", ")));
    }
    if let Some(h) = &node.hint {
        line.push_str(&format!(" hint={h:?}"));
    }
    if let Some(c) = &node.cursor {
        line.push_str(&format!(" {} [{}]", c.kind, c.hints.join(", ")));
    }
    if let Some(v) = &node.value_text
        && !v.is_empty()
        && v != &node.name
    {
        line.push_str(": ");
        line.push_str(&clip_value(v));
    }
    out.push_str(&line);
    out.push('\n');
    recurse(out, indent + 1);
}

/// The StaticText under `idx`, space-joined.
fn collect_text(tree: &[TreeNode], idx: usize, out: &mut String) {
    for &c in &tree[idx].children {
        if tree[c].role == "StaticText" {
            if !out.trim().is_empty() {
                out.push(' ');
            }
            out.push_str(&tree[c].name);
        } else {
            collect_text(tree, c, out);
        }
    }
}

/// Keeps ref'd and valued lines (and named text unless interactive) plus their ancestors.
fn compact_tree(tree: &str, interactive: bool) -> String {
    let lines: Vec<&str> = tree.lines().collect();
    let mut keep = vec![false; lines.len()];
    let mut ancestors: Vec<(usize, usize)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let indent = line.len() - line.trim_start().len();
        while ancestors.last().is_some_and(|&(_, a)| a >= indent) {
            ancestors.pop();
        }
        if line.contains("ref=") || line.contains(": ") || (!interactive && line.contains(" \"")) {
            keep[i] = true;
            for &(a, _) in &ancestors {
                keep[a] = true;
            }
        }
        ancestors.push((i, indent));
    }
    lines
        .iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(l, _)| *l)
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_frame(
    fc: &FrameCapture,
    page_session: Option<&str>,
    opts: &SnapshotOpts,
    refs: &mut RefMap,
) -> Result<String> {
    let known = refs.observe_document(
        page_session,
        fc.frame_id.as_deref(),
        fc.session.as_deref(),
        fc.loader.as_deref(),
    );
    if known && fc.loader_after.is_some() && fc.loader_after != fc.loader {
        return Err(Error::Other(
            "the document changed while the snapshot was captured (the page navigated or the \
             frame was removed); take the snapshot again"
                .into(),
        ));
    }

    let (mut tree, roots) = prepare(&fc.nodes, &fc.cursor);
    let order = dfs_order(&tree, &roots);
    let roots = match &fc.scope {
        None => roots,
        Some(ids) => scoped_roots(&tree, ids)?,
    };
    assign_refs(&mut tree, &order, refs, page_session, fc, known);
    for child in &fc.children {
        if let Some(n) = tree
            .iter_mut()
            .find(|n| n.role == "Iframe" && n.backend_node_id == Some(child.backend_node_id))
            && n.name.is_empty()
        {
            n.display_name = child.name.clone();
        }
    }

    let mut out = String::new();
    for &r in &roots {
        render_tree(&tree, r, 0, &mut out, opts);
    }

    // Inline each child frame under its Iframe line, one level deeper.
    for child in &fc.children {
        let Some(cf) = &child.frame else { continue };
        let Some(r) = tree
            .iter()
            .find(|n| n.backend_node_id == Some(child.backend_node_id))
            .and_then(|n| n.ref_id)
        else {
            continue;
        };
        let text = render_frame(cf, page_session, opts, refs)?;
        if text.is_empty() {
            continue;
        }
        let marker = format!("ref={}]", r.id());
        let Some(pos) = out.find(&marker) else {
            continue;
        };
        let line_start = out[..pos].rfind('\n').map_or(0, |i| i + 1);
        let line_end = out[pos..].find('\n').map_or(out.len(), |i| pos + i);
        let indent = out[line_start..line_end].len() - out[line_start..line_end].trim_start().len();
        let prefix = " ".repeat(indent + 2);
        let block: String = text.lines().map(|l| format!("{prefix}{l}\n")).collect();
        if line_end == out.len() {
            out.push('\n');
            out.push_str(&block);
        } else {
            out.insert_str(line_end + 1, &block);
        }
    }

    if opts.compact {
        out = compact_tree(&out, opts.interactive);
    }
    Ok(out.trim_end().to_string())
}

/// AX nodes inside the scope whose AX ancestors are not, in page order of their match.
fn scoped_roots(tree: &[TreeNode], ids: &BTreeMap<i64, usize>) -> Result<Vec<usize>> {
    let inside: Vec<bool> = tree
        .iter()
        .map(|n| n.backend_node_id.is_some_and(|b| ids.contains_key(&b)))
        .collect();
    let ancestor_inside = |mut i: usize| {
        while let Some(p) = tree[i].parent {
            if inside[p] {
                return true;
            }
            i = p;
        }
        false
    };
    let mut roots: Vec<usize> = (0..tree.len())
        .filter(|&i| inside[i] && !ancestor_inside(i))
        .collect();
    roots.sort_by_key(|&i| tree[i].backend_node_id.and_then(|b| ids.get(&b).copied()));
    if roots.is_empty() {
        return Err(Error::NotFound(
            "no accessibility node inside the scope selector".into(),
        ));
    }
    Ok(roots)
}

/// Renders a capture against the live ref map and returns the snapshot with a staged map.
/// The caller commits the staged map only on success, so a failed snapshot keeps old refs.
pub fn render(capture: &Capture, opts: &SnapshotOpts, live: &RefMap) -> Result<(Snapshot, RefMap)> {
    let mut staged = live.staged();
    let mut text = render_frame(
        &capture.frame,
        capture.page_session.as_deref(),
        opts,
        &mut staged,
    )?
    .trim()
    .to_string();
    if text.is_empty() {
        text = if opts.interactive {
            "(no interactive elements)"
        } else {
            "(empty page)"
        }
        .into();
    }
    // The staged map keeps out-of-scope refs for durability; the snapshot lists only shown ones.
    let refs = staged
        .entries()
        .into_iter()
        .filter(|(r, _)| text.contains(&format!("ref={}]", r.id())))
        .map(|(r, e)| RefInfo {
            r#ref: r,
            role: e.role.clone(),
            name: e.name.clone(),
            frame_id: e.frame_id.clone(),
        })
        .collect();
    let snapshot = Snapshot {
        url: capture.url.clone(),
        title: capture.title.clone(),
        text,
        refs,
    };
    Ok((snapshot, staged))
}

#[cfg(test)]
mod tests {

    #[test]
    fn long_values_are_clipped_with_what_was_left_out() {
        assert_eq!(clip_value("short"), "short");
        let v = clip_value(&"é".repeat(VALUE_MAX_CHARS + 5));
        assert!(v.starts_with(&"é".repeat(VALUE_MAX_CHARS)), "{v}");
        assert!(
            v.ends_with("(5 more chars; `read` the ref for all of it)"),
            "{v}"
        );
    }

    use super::*;
    use serde_json::json;

    fn node(id: &str, role: &str, name: &str, bid: Option<i64>, kids: &[&str]) -> AxNode {
        serde_json::from_value(json!({
            "nodeId": id, "role": {"value": role}, "name": {"value": name},
            "backendDOMNodeId": bid, "childIds": kids,
        }))
        .unwrap()
    }

    fn page(nodes: Vec<AxNode>, loader: &str) -> Capture {
        Capture {
            url: "https://x.test/".into(),
            title: "X".into(),
            page_session: Some("S".into()),
            frame: FrameCapture {
                session: Some("S".into()),
                loader: Some(loader.into()),
                nodes,
                ..Default::default()
            },
        }
    }

    fn simple() -> Vec<AxNode> {
        vec![
            node("1", "RootWebArea", "X", Some(1), &["2", "3", "4"]),
            node("2", "heading", "Title", Some(2), &[]),
            node("3", "button", "Go", Some(3), &[]),
            node("4", "paragraph", "", Some(4), &["5"]),
            node("5", "StaticText", "hello", Some(5), &[]),
        ]
    }

    fn interactive() -> SnapshotOpts {
        SnapshotOpts {
            interactive: true,
            ..Default::default()
        }
    }

    #[test]
    fn renders_full_tree_in_agent_browser_format() {
        let (s, _) = render(
            &page(simple(), "L"),
            &SnapshotOpts::default(),
            &RefMap::new(),
        )
        .unwrap();
        assert_eq!(
            s.text,
            "- heading \"Title\" [ref=e1]\n- button \"Go\" [ref=e2]\n- paragraph\n  - StaticText \"hello\""
        );
        assert_eq!(s.refs.len(), 2);
        assert_eq!(s.refs[1].role, "button");
    }

    #[test]
    fn interactive_keeps_only_refs() {
        let (s, _) = render(&page(simple(), "L"), &interactive(), &RefMap::new()).unwrap();
        assert_eq!(
            s.text,
            "- heading \"Title\" [ref=e1]\n- button \"Go\" [ref=e2]"
        );
    }

    #[test]
    fn interactive_keeps_alert_text() {
        // A validation error must reach the model; an empty live region adds nothing.
        let nodes = vec![
            node("1", "RootWebArea", "X", Some(1), &["2", "3", "5", "7"]),
            node("2", "button", "Go", Some(2), &[]),
            node("3", "alert", "", Some(3), &["4"]),
            node("4", "StaticText", "Please fix: resume", Some(4), &[]),
            node("5", "alertdialog", "Leave page?", Some(5), &["6"]),
            node("6", "button", "Stay", Some(6), &[]),
            node("7", "status", "", Some(7), &[]),
        ];
        let (s, _) = render(&page(nodes, "L"), &interactive(), &RefMap::new()).unwrap();
        assert_eq!(
            s.text,
            "- button \"Go\" [ref=e1]\n- alert: Please fix: resume\n- alertdialog: Leave page?\n  - button \"Stay\" [ref=e2]"
        );
    }

    #[test]
    fn refs_survive_resnapshot_of_same_document_and_not_navigation() {
        let (_, m) = render(&page(simple(), "L"), &interactive(), &RefMap::new()).unwrap();
        let mut moved = simple();
        moved[0].child_ids = vec!["3".into(), "2".into(), "4".into()];
        let (s, m) = render(&page(moved, "L"), &interactive(), &m).unwrap();
        assert_eq!(
            s.text,
            "- button \"Go\" [ref=e2]\n- heading \"Title\" [ref=e1]"
        );
        let (s, _) = render(&page(simple(), "L2"), &interactive(), &m).unwrap();
        assert_eq!(
            s.text,
            "- heading \"Title\" [ref=e3]\n- button \"Go\" [ref=e4]"
        );
    }

    #[test]
    fn navigation_mid_snapshot_fails_and_keeps_live_map() {
        let live = render(&page(simple(), "L"), &interactive(), &RefMap::new())
            .unwrap()
            .1;
        let mut c = page(simple(), "L");
        c.frame.loader_after = Some("L2".into());
        let err = render(&c, &interactive(), &live).unwrap_err();
        assert!(err.to_string().contains("document changed"), "{err}");
        assert_eq!(live.len(), 2);
    }

    #[test]
    fn duplicate_role_names_get_nth_and_unique_do_not() {
        let nodes = vec![
            node("1", "RootWebArea", "", Some(1), &["2", "3", "4"]),
            node("2", "button", "Del", Some(2), &[]),
            node("3", "button", "Del", Some(3), &[]),
            node("4", "button", "Add", Some(4), &[]),
        ];
        let (_, m) = render(&page(nodes, "L"), &interactive(), &RefMap::new()).unwrap();
        let nths: Vec<_> = m.entries().iter().map(|(_, e)| e.nth).collect();
        assert_eq!(nths, vec![Some(0), Some(1), None]);
    }

    #[test]
    fn depth_limits_nesting() {
        let nodes = vec![
            node("1", "RootWebArea", "", Some(1), &["2"]),
            node("2", "list", "", Some(2), &["3"]),
            node("3", "listitem", "a", Some(3), &["4"]),
            node("4", "link", "deep", Some(4), &[]),
        ];
        let opts = SnapshotOpts {
            depth: Some(1),
            ..Default::default()
        };
        let (s, _) = render(&page(nodes, "L"), &opts, &RefMap::new()).unwrap();
        assert_eq!(s.text, "- list\n  - listitem \"a\" [ref=e1]");
    }

    #[test]
    fn scope_renders_only_matched_subtree() {
        let mut c = page(simple(), "L");
        c.frame.scope = Some(BTreeMap::from([(3, 0)]));
        let (s, _) = render(&c, &SnapshotOpts::default(), &RefMap::new()).unwrap();
        assert_eq!(s.text, "- button \"Go\" [ref=e2]");
        assert_eq!(s.refs.len(), 1, "only shown refs are listed");
        c.frame.scope = Some(BTreeMap::from([(99, 0)]));
        assert!(render(&c, &SnapshotOpts::default(), &RefMap::new()).is_err());
    }

    #[test]
    fn empty_page_messages() {
        let nodes = vec![node("1", "RootWebArea", "", Some(1), &[])];
        let (s, _) = render(&page(nodes.clone(), "L"), &interactive(), &RefMap::new()).unwrap();
        assert_eq!(s.text, "(no interactive elements)");
        let (s, _) = render(&page(nodes, "L"), &SnapshotOpts::default(), &RefMap::new()).unwrap();
        assert_eq!(s.text, "(empty page)");
    }

    #[test]
    fn cursor_scan_item_parses_kind_and_hints() {
        let c = CursorInfo::from_scan(&json!({
            "text": " Open ", "hasCursorPointer": true, "hasTabIndex": true,
            "hiddenInputType": "radio", "hiddenInputChecked": "true"
        }));
        assert_eq!(c.kind, "clickable");
        assert_eq!(c.hints, vec!["cursor:pointer", "tabindex"]);
        assert_eq!(c.text, "Open");
        assert_eq!(c.hidden_input.as_deref(), Some("radio"));
    }

    #[test]
    fn compact_keeps_ref_lines_and_ancestors() {
        let t = "- main\n  - generic\n    - button \"A\" [ref=e1]\n- banner\n  - group";
        assert_eq!(
            compact_tree(t, true),
            "- main\n  - generic\n    - button \"A\" [ref=e1]"
        );
    }
}
