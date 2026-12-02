//! `%var%` placeholders: a name of ASCII letters, digits and `_` (not starting with a digit)
//! between two `%`. Anything else with a `%` (`%20`, `50%`) is left as is.

use std::collections::{BTreeSet, HashMap};

use bagent_core::Step;
use serde_json::Value;

use crate::ReplayError;

/// Returns `step` with every `%var%` in any string field replaced. Fails listing all
/// missing names (sorted) if any placeholder has no value.
pub fn substitute(step: &Step, vars: &HashMap<String, String>) -> Result<Step, ReplayError> {
    let mut v = serde_json::to_value(step).map_err(bagent_core::Error::from)?;
    let mut missing = BTreeSet::new();
    walk(&mut v, vars, &mut missing);
    if !missing.is_empty() {
        return Err(ReplayError::MissingVars(missing.into_iter().collect()));
    }
    Ok(serde_json::from_value(v).map_err(bagent_core::Error::from)?)
}

/// Vars whose values, put together, name a vault key the stored step does not (`"%a%%b%"`
/// with `a = "{"`, `b = "{profile.password}}"`). Lists the step's vars, sorted; empty when
/// the substituted step is safe.
pub(crate) fn injected_vars(stored: &Step, live: &Step) -> Vec<String> {
    let keys = |s: &Step| {
        let mut out = BTreeSet::new();
        if let Ok(v) = serde_json::to_value(s) {
            profile_keys(&v, &mut out);
        }
        out
    };
    if keys(live).is_subset(&keys(stored)) {
        return vec![];
    }
    let mut names = BTreeSet::new();
    if let Ok(mut v) = serde_json::to_value(stored) {
        walk(&mut v, &HashMap::new(), &mut names);
    }
    names.into_iter().collect()
}

/// Every `{{profile.key}}` in the strings of `v`, parsed as the vault does.
fn profile_keys(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::String(s) => {
            let mut rest = s.as_str();
            while let Some(start) = rest.find("{{") {
                let after = &rest[start + 2..];
                let Some(end) = after.find("}}") else { break };
                if let Some(k) = after[..end].trim().strip_prefix("profile.") {
                    out.insert(k.to_string());
                }
                rest = &after[end + 2..];
            }
        }
        Value::Array(a) => a.iter().for_each(|x| profile_keys(x, out)),
        Value::Object(o) => o.values().for_each(|x| profile_keys(x, out)),
        _ => {}
    }
}

fn walk(v: &mut Value, vars: &HashMap<String, String>, missing: &mut BTreeSet<String>) {
    match v {
        Value::String(s) => *s = replace(s, vars, missing),
        Value::Array(a) => a.iter_mut().for_each(|x| walk(x, vars, missing)),
        Value::Object(o) => o.values_mut().for_each(|x| walk(x, vars, missing)),
        _ => {}
    }
}

fn replace(s: &str, vars: &HashMap<String, String>, missing: &mut BTreeSet<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after
            .find('%')
            .map(|end| &after[..end])
            .filter(|n| is_name(n))
        {
            Some(name) => {
                match vars.get(name) {
                    Some(val) => out.push_str(val),
                    None => {
                        missing.insert(name.to_string());
                    }
                }
                rest = &after[name.len() + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_name(s: &str) -> bool {
    let mut b = s.bytes();
    b.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
