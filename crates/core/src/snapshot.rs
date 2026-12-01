use serde::{Deserialize, Serialize};

use crate::Ref;

/// A rendered page snapshot: text lines carry `[ref=eN]` markers that index `refs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub url: String,
    pub title: String,
    pub text: String,
    pub refs: Vec<RefInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefInfo {
    pub r#ref: Ref,
    pub role: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
}

impl Snapshot {
    pub fn get(&self, r: Ref) -> Option<&RefInfo> {
        self.refs.iter().find(|i| i.r#ref == r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trips_and_looks_up() {
        let j = json!({
            "url": "https://x.test/", "title": "X", "text": "- button \"Go\" [ref=e1]",
            "refs": [{"ref": "e1", "role": "button", "name": "Go"}]
        });
        let s: Snapshot = serde_json::from_value(j.clone()).unwrap();
        assert_eq!(s.get(Ref(1)).map(|i| i.name.as_str()), Some("Go"));
        assert!(s.get(Ref(2)).is_none());
        assert_eq!(serde_json::to_value(&s).unwrap(), j);
    }
}
