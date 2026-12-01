use serde::{Deserialize, Serialize};

use crate::{Action, Locator, Postcondition};

/// One recorded step. `locators` are tried in order during replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub action: Action,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locators: Vec<Locator>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postcondition: Option<Postcondition>,
    /// Submit, publish, pay, send, delete: needs out-of-band confirmation.
    #[serde(default)]
    pub irreversible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A replayable flow, keyed by name and URL patterns. Timestamps are unix seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flow {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub url_patterns: Vec<String>,
    /// Names of `%var%` params the steps use.
    #[serde(default)]
    pub vars: Vec<String>,
    pub steps: Vec<Step>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// How a step got executed, cheapest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Replay,
    Cheap,
    Top,
    Vision,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Ref, Target};
    use serde_json::json;

    const FLOW: &str = r##"{
        "id": "f1",
        "name": "greenhouse apply",
        "version": 2,
        "url_patterns": ["https://boards.greenhouse.io/*/jobs/*"],
        "vars": ["cv"],
        "steps": [
            {
                "action": {"action": "fill", "target": {"locator": {"label": "First Name"}},
                           "value": "{{profile.first_name}}"},
                "locators": [{"label": "First Name"}, {"css": "#first_name"}],
                "postcondition": {"value_equals": {"target": {"css": "#first_name"},
                                                   "value": "{{profile.first_name}}"}}
            },
            {
                "action": {"action": "upload", "target": {"ref": "e12"}, "paths": ["%cv%"]}
            },
            {
                "action": {"action": "click", "target": {"locator": {"role": "button", "name": "Submit"}}},
                "irreversible": true,
                "note": "final submit",
                "postcondition": {"url_matches": "*/confirmation"}
            }
        ],
        "created_at": 1764547200,
        "updated_at": 1764550800
    }"##;

    #[test]
    fn flow_round_trips() {
        let f: Flow = serde_json::from_str(FLOW).unwrap();
        assert_eq!(f.steps.len(), 3);
        assert_eq!(f.steps[0].locators.len(), 2);
        assert!(!f.steps[0].irreversible);
        assert!(f.steps[2].irreversible);
        assert_eq!(f.steps[1].action.target(), Some(&Target::Ref(Ref(12))));
        let v = serde_json::to_value(&f).unwrap();
        let expected: serde_json::Value = serde_json::from_str(FLOW).unwrap();
        // Defaults are written back out, everything else matches the fixture.
        let mut expected = expected;
        expected["steps"][0]["irreversible"] = json!(false);
        expected["steps"][1]["irreversible"] = json!(false);
        assert_eq!(v, expected);
        let back: Flow = serde_json::from_value(v).unwrap();
        assert_eq!(back, f);
    }

    #[test]
    fn tier_order_and_names() {
        assert!(Tier::Replay < Tier::Cheap && Tier::Top < Tier::Vision);
        assert_eq!(serde_json::to_value(Tier::Vision).unwrap(), json!("vision"));
    }
}
