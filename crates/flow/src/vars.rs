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
