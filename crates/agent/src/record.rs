//! Turns what the agent did into replayable flow steps: locators from the snapshot ref,
//! postconditions from the snapshot diff or URL change, task params as `%var%`.

use std::collections::{BTreeMap, HashSet};

use bagent_core::{Action, Locator, Postcondition, Ref, RefInfo, Snapshot, Target};
use serde_json::Value;

/// Roles whose accessible name is normally their form label.
const FIELD_ROLES: &[&str] = &[
    "textbox",
    "searchbox",
    "combobox",
    "checkbox",
    "radio",
    "spinbutton",
    "slider",
    "switch",
    "listbox",
];

/// How far above the element (in snapshot lines) a caption counts as `text_near`.
const NEAR_LINES: usize = 3;

fn is_field(role: &str) -> bool {
    FIELD_ROLES.contains(&role)
}

/// Locators for `r`, most specific first: role+name, label (form fields), then role with
/// the nearest caption above it. Empty when the element has neither name nor caption.
pub fn locators_for(snap: &Snapshot, r: Ref) -> Vec<Locator> {
    let Some(info) = snap.get(r) else {
        return Vec::new();
    };
    let name = info.name.trim();
    let mut out = Vec::new();
    if !name.is_empty() {
        out.push(Locator::role(&info.role, name));
        if is_field(&info.role) {
            out.push(Locator {
                label: Some(name.into()),
                ..Locator::default()
            });
        }
    }
    if let Some(near) = caption_above(snap, info) {
        out.push(Locator {
            role: Some(info.role.clone()),
            text_near: Some(near),
            ..Locator::default()
        });
    }
    out
}

fn caption_above(snap: &Snapshot, info: &RefInfo) -> Option<String> {
    let marker = format!("ref={}]", info.r#ref.id());
    let lines: Vec<&str> = snap.text.lines().collect();
    let at = lines.iter().position(|l| l.contains(&marker))?;
    lines[at.saturating_sub(NEAR_LINES)..at]
        .iter()
        .rev()
        .filter(|l| !l.contains("ref=e"))
        .find_map(|l| quoted(l))
        .filter(|t| !t.is_empty() && t != info.name.trim())
}

/// The first `"..."` on a snapshot line.
fn quoted(line: &str) -> Option<String> {
    let (_, rest) = line.split_once('"')?;
    let (q, _) = rest.split_once('"')?;
    Some(q.trim().to_string())
}

/// A pattern for `url`: query and fragment dropped, then `*`.
pub fn url_pattern(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    format!("{base}*")
}

/// What should hold after `action`, judged from the page before and after it. `None` when
/// nothing observable changed; the caller then asks a model.
pub fn derive_postcondition(
    action: &Action,
    target: Option<&Locator>,
    before: &Snapshot,
    after: &Snapshot,
) -> Option<Postcondition> {
    match (action, target) {
        (Action::Navigate { url }, _) => return Some(Postcondition::UrlMatches(url_pattern(url))),
        (Action::Fill { value, .. }, Some(l)) => {
            return Some(Postcondition::ValueEquals {
                target: l.clone(),
                value: value.clone(),
            });
        }
        _ => {}
    }
    if after.url != before.url {
        return Some(Postcondition::UrlMatches(url_pattern(&after.url)));
    }
    let key = |i: &RefInfo| (i.role.clone(), i.name.trim().to_string());
    let had: HashSet<_> = before.refs.iter().map(key).collect();
    let has: HashSet<_> = after.refs.iter().map(key).collect();
    let named = |i: &&RefInfo| !i.name.trim().is_empty();
    if let Some(i) = after
        .refs
        .iter()
        .filter(named)
        .find(|i| !had.contains(&key(i)))
    {
        return Some(Postcondition::ElementPresent(Locator::role(
            &i.role,
            i.name.trim(),
        )));
    }
    if let Some(i) = before
        .refs
        .iter()
        .filter(named)
        .find(|i| !has.contains(&key(i)))
    {
        return Some(Postcondition::ElementAbsent(Locator::role(
            &i.role,
            i.name.trim(),
        )));
    }
    let old: HashSet<&str> = before.text.lines().collect();
    after
        .text
        .lines()
        .filter(|l| !old.contains(l) && !l.contains("ref=e"))
        .find_map(quoted)
        .filter(|t| !t.is_empty())
        .map(|text| Postcondition::TextContains { target: None, text })
}

/// Replaces literal param values in every string of `v` with `%name%`, longest value first so
/// one value that contains another wins. Values shorter than 2 chars are left alone.
pub fn template<T: serde::Serialize + serde::de::DeserializeOwned>(
    v: &T,
    params: &BTreeMap<String, String>,
) -> T {
    let mut pairs: Vec<_> = params
        .iter()
        .filter(|(_, v)| v.chars().count() >= 2)
        .collect();
    pairs.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    let Ok(mut json) = serde_json::to_value(v) else {
        unreachable!("core types always serialize")
    };
    walk(&mut json, &mut |s| {
        for (k, val) in &pairs {
            if s.contains(val.as_str()) {
                *s = s.replace(val.as_str(), &format!("%{k}%"));
            }
        }
    });
    serde_json::from_value(json).unwrap_or_else(|_| unreachable!("same shape as serialized"))
}

/// Replaces `%name%` with param values; unknown names are left as written.
pub fn fill_params<T: serde::Serialize + serde::de::DeserializeOwned>(
    v: &T,
    params: &BTreeMap<String, String>,
) -> T {
    let Ok(mut json) = serde_json::to_value(v) else {
        unreachable!("core types always serialize")
    };
    walk(&mut json, &mut |s| {
        for (k, val) in params {
            let key = format!("%{k}%");
            if s.contains(&key) {
                *s = s.replace(&key, val);
            }
        }
    });
    serde_json::from_value(json).unwrap_or_else(|_| unreachable!("same shape as serialized"))
}

/// Param names that appear as `%name%` anywhere in `v`, sorted.
pub fn vars_used<T: serde::Serialize>(v: &T, params: &BTreeMap<String, String>) -> Vec<String> {
    let s = serde_json::to_string(v).unwrap_or_default();
    params
        .keys()
        .filter(|k| s.contains(&format!("%{k}%")))
        .cloned()
        .collect()
}

fn walk(v: &mut Value, f: &mut impl FnMut(&mut String)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter_mut().for_each(|x| walk(x, f)),
        Value::Object(o) => o.values_mut().for_each(|x| walk(x, f)),
        _ => {}
    }
}

/// `action` with a ref target swapped for `locator`, so the stored step survives reloads.
pub fn with_target(action: &Action, locator: Option<&Locator>) -> Action {
    let mut a = action.clone();
    if let Some(l) = locator {
        match &mut a {
            Action::Click { target }
            | Action::Fill { target, .. }
            | Action::Type { target, .. }
            | Action::Select { target, .. }
            | Action::Check { target, .. }
            | Action::Upload { target, .. } => *target = Target::Locator(l.clone()),
            Action::Scroll { target, .. } => *target = Some(Target::Locator(l.clone())),
            Action::Navigate { .. }
            | Action::Press { .. }
            | Action::Wait { .. }
            | Action::OpenTab { .. }
            | Action::SwitchTab { .. }
            | Action::CloseTab { .. } => {}
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(n: u32, role: &str, name: &str) -> RefInfo {
        RefInfo {
            r#ref: Ref(n),
            role: role.into(),
            name: name.into(),
            frame_id: None,
        }
    }

    #[test]
    fn locators_cover_role_name_label_and_caption() {
        let s = Snapshot {
            text: "- text \"Your email\"\n- textbox \"Email\" [ref=e1]\n- textbox \"\" [ref=e2]"
                .into(),
            refs: vec![info(1, "textbox", "Email"), info(2, "textbox", "")],
            ..Snapshot::default()
        };
        let l = locators_for(&s, Ref(1));
        assert_eq!(l[0], Locator::role("textbox", "Email"));
        assert_eq!(l[1].label.as_deref(), Some("Email"));
        assert_eq!(l[2].text_near.as_deref(), Some("Your email"));
        let unnamed = locators_for(&s, Ref(2));
        assert_eq!(unnamed.len(), 1);
        assert_eq!(unnamed[0].text_near.as_deref(), Some("Your email"));
        assert!(locators_for(&s, Ref(9)).is_empty());
    }

    #[test]
    fn postcondition_from_diff() {
        let before = Snapshot {
            url: "https://x.test/a".into(),
            text: "- button \"Open\" [ref=e1]".into(),
            refs: vec![info(1, "button", "Open")],
            ..Snapshot::default()
        };
        let click = Action::Click {
            target: Ref(1).into(),
        };
        let mut after = before.clone();
        after.refs.push(info(2, "dialog", "Menu"));
        assert_eq!(
            derive_postcondition(&click, None, &before, &after),
            Some(Postcondition::ElementPresent(Locator::role(
                "dialog", "Menu"
            )))
        );
        let mut after = before.clone();
        after.refs.clear();
        assert_eq!(
            derive_postcondition(&click, None, &before, &after),
            Some(Postcondition::ElementAbsent(Locator::role(
                "button", "Open"
            )))
        );
        let mut after = before.clone();
        after.text.push_str("\n- text \"Saved\"");
        assert_eq!(
            derive_postcondition(&click, None, &before, &after),
            Some(Postcondition::TextContains {
                target: None,
                text: "Saved".into()
            })
        );
        let mut after = before.clone();
        after.url = "https://x.test/b?x=1".into();
        assert_eq!(
            derive_postcondition(&click, None, &before, &after),
            Some(Postcondition::UrlMatches("https://x.test/b*".into()))
        );
        assert_eq!(derive_postcondition(&click, None, &before, &before), None);
    }

    #[test]
    fn params_template_and_fill_back() {
        let params = BTreeMap::from([
            ("q".to_string(), "rust".to_string()),
            ("full".to_string(), "rust lang".to_string()),
            ("x".to_string(), "1".to_string()),
        ]);
        let a = Action::Navigate {
            url: "https://x.test/?q=rust lang&n=1".into(),
        };
        let t = template(&a, &params);
        assert_eq!(
            t,
            Action::Navigate {
                url: "https://x.test/?q=%full%&n=1".into()
            }
        );
        assert_eq!(vars_used(&t, &params), vec!["full".to_string()]);
        assert_eq!(fill_params(&t, &params), a);
    }
}
