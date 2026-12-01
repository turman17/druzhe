use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::Error;

/// Snapshot element reference `eN`. Parses `@e1`, `e1` and `ref=e1`; displays as `@e1`
/// (the CLI form) but serializes as bare `e1` (the snapshot form).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ref(pub u32);

impl Ref {
    /// Bare id without the `@`, as shown in snapshots.
    pub fn id(&self) -> String {
        format!("e{}", self.0)
    }
}

impl FromStr for Ref {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self, Error> {
        let t = s.trim();
        let t = t
            .strip_prefix('@')
            .or_else(|| t.strip_prefix("ref="))
            .unwrap_or(t);
        t.strip_prefix('e')
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse().ok())
            .map(Ref)
            .ok_or_else(|| Error::Parse(format!("bad ref {s:?}")))
    }
}

impl fmt::Display for Ref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@e{}", self.0)
    }
}

impl Serialize for Ref {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.id())
    }
}

impl<'de> Deserialize<'de> for Ref {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_forms() {
        for s in ["@e1", "e1", "ref=e1", " @e1 "] {
            assert_eq!(s.parse::<Ref>().unwrap(), Ref(1), "{s}");
        }
        assert_eq!("e42".parse::<Ref>().unwrap(), Ref(42));
    }

    #[test]
    fn rejects_garbage() {
        for s in ["", "@", "e", "x1", "e-1", "e1a", "@@e1", "ref=", "1"] {
            assert!(s.parse::<Ref>().is_err(), "{s}");
        }
    }

    #[test]
    fn displays_with_at() {
        assert_eq!(Ref(7).to_string(), "@e7");
    }

    #[test]
    fn serde_as_bare_id() {
        assert_eq!(serde_json::to_string(&Ref(3)).unwrap(), r#""e3""#);
        let r: Ref = serde_json::from_str(r#""@e3""#).unwrap();
        assert_eq!(r, Ref(3));
    }
}
