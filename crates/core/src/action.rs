use serde::{Deserialize, Serialize};

use crate::{Error, Ref};

/// One way to find an element without a live ref. At least one field must be set;
/// deserialization enforces this so stored flows can't hold empty locators.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawLocator")]
pub struct Locator {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_near: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub css: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xpath: Option<String>,
    /// Restricts matching to frames whose URL matches; alone it does not locate anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_url_pattern: Option<String>,
}

#[derive(Deserialize)]
struct RawLocator {
    role: Option<String>,
    name: Option<String>,
    label: Option<String>,
    text_near: Option<String>,
    css: Option<String>,
    xpath: Option<String>,
    frame_url_pattern: Option<String>,
}

impl TryFrom<RawLocator> for Locator {
    type Error = Error;
    fn try_from(r: RawLocator) -> Result<Self, Error> {
        let l = Locator {
            role: r.role,
            name: r.name,
            label: r.label,
            text_near: r.text_near,
            css: r.css,
            xpath: r.xpath,
            frame_url_pattern: r.frame_url_pattern,
        };
        l.validate()?;
        Ok(l)
    }
}

impl Locator {
    pub fn role(role: &str, name: &str) -> Self {
        Self {
            role: Some(role.into()),
            name: Some(name.into()),
            ..Self::default()
        }
    }

    pub fn css(css: &str) -> Self {
        Self {
            css: Some(css.into()),
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        let set = |o: &Option<String>| o.as_deref().is_some_and(|s| !s.trim().is_empty());
        let any = [
            &self.role,
            &self.name,
            &self.label,
            &self.text_near,
            &self.css,
            &self.xpath,
        ]
        .into_iter()
        .any(set);
        if any {
            Ok(())
        } else {
            Err(Error::Locator(
                "needs one of role, name, label, text_near, css, xpath".into(),
            ))
        }
    }

    pub fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }
}

/// What an action acts on: a live snapshot ref (agent mode) or a locator (replay).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Ref(Ref),
    Locator(Locator),
}

impl From<Ref> for Target {
    fn from(r: Ref) -> Self {
        Target::Ref(r)
    }
}

impl From<Locator> for Target {
    fn from(l: Locator) -> Self {
        Target::Locator(l)
    }
}

/// A browser action. String values may hold `%var%` and `{{profile.x}}` placeholders;
/// they are resolved by the caller right before the action runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Navigate {
        url: String,
    },
    Click {
        target: Target,
    },
    Fill {
        target: Target,
        value: String,
    },
    Type {
        target: Target,
        text: String,
    },
    Select {
        target: Target,
        values: Vec<String>,
    },
    Check {
        target: Target,
        checked: bool,
    },
    Upload {
        target: Target,
        paths: Vec<String>,
    },
    Press {
        key: String,
    },
    Scroll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
    },
    Wait {
        cond: WaitCond,
    },
    /// Open `url` in a new agent-owned tab and make it current. `tab` is the flow's alias for
    /// it (`t1`, `t2`, ...), not a browser id, so a replay maps it to the tab it opens.
    OpenTab {
        url: String,
        tab: String,
    },
    /// Make the tab the flow opened as `tab` current.
    SwitchTab {
        tab: String,
    },
    /// Close the tab the flow opened as `tab`.
    CloseTab {
        tab: String,
    },
}

impl Action {
    pub fn target(&self) -> Option<&Target> {
        match self {
            Action::Click { target }
            | Action::Fill { target, .. }
            | Action::Type { target, .. }
            | Action::Select { target, .. }
            | Action::Check { target, .. }
            | Action::Upload { target, .. } => Some(target),
            Action::Scroll { target, .. } => target.as_ref(),
            Action::Navigate { .. }
            | Action::Press { .. }
            | Action::Wait { .. }
            | Action::OpenTab { .. }
            | Action::SwitchTab { .. }
            | Action::CloseTab { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitCond {
    Ms(u64),
    /// Document `load` fired.
    Load,
    /// No network activity for a short window.
    Idle,
    Until(Postcondition),
}

/// What must hold after a step for it to count as done. Checked without an LLM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Postcondition {
    UrlMatches(String),
    ElementPresent(Locator),
    ElementAbsent(Locator),
    TextContains {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Locator>,
        text: String,
    },
    ValueEquals {
        target: Locator,
        value: String,
    },
    Any(Vec<Postcondition>),
    All(Vec<Postcondition>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip<T>(v: &T, expected: serde_json::Value)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let got = serde_json::to_value(v).unwrap();
        assert_eq!(got, expected);
        let back: T = serde_json::from_value(got).unwrap();
        assert_eq!(&back, v);
    }

    #[test]
    fn locator_needs_a_field() {
        assert!(!Locator::default().is_valid());
        assert!(
            !Locator {
                frame_url_pattern: Some("*".into()),
                ..Locator::default()
            }
            .is_valid()
        );
        assert!(
            !Locator {
                css: Some("  ".into()),
                ..Locator::default()
            }
            .is_valid()
        );
        assert!(Locator::css("#a").is_valid());
        assert!(Locator::role("button", "Send").is_valid());
    }

    #[test]
    fn locator_deserialize_rejects_empty() {
        assert!(serde_json::from_value::<Locator>(json!({})).is_err());
        assert!(serde_json::from_value::<Locator>(json!({"frame_url_pattern": "x"})).is_err());
        let l: Locator = serde_json::from_value(json!({"label": "Email"})).unwrap();
        assert_eq!(l.label.as_deref(), Some("Email"));
    }

    #[test]
    fn action_round_trips() {
        round_trip(
            &Action::OpenTab {
                url: "https://x.test/".into(),
                tab: "t2".into(),
            },
            json!({"action": "open_tab", "url": "https://x.test/", "tab": "t2"}),
        );
        round_trip(
            &Action::SwitchTab { tab: "t1".into() },
            json!({"action": "switch_tab", "tab": "t1"}),
        );
        round_trip(
            &Action::CloseTab { tab: "t2".into() },
            json!({"action": "close_tab", "tab": "t2"}),
        );
        round_trip(
            &Action::Navigate {
                url: "https://x.test/%id%".into(),
            },
            json!({"action": "navigate", "url": "https://x.test/%id%"}),
        );
        round_trip(
            &Action::Click {
                target: Ref(4).into(),
            },
            json!({"action": "click", "target": {"ref": "e4"}}),
        );
        round_trip(
            &Action::Fill {
                target: Locator::role("textbox", "Email").into(),
                value: "{{profile.email}}".into(),
            },
            json!({"action": "fill", "target": {"locator": {"role": "textbox", "name": "Email"}},
                   "value": "{{profile.email}}"}),
        );
        round_trip(
            &Action::Select {
                target: Ref(1).into(),
                values: vec!["a".into(), "b".into()],
            },
            json!({"action": "select", "target": {"ref": "e1"}, "values": ["a", "b"]}),
        );
        round_trip(
            &Action::Check {
                target: Ref(2).into(),
                checked: false,
            },
            json!({"action": "check", "target": {"ref": "e2"}, "checked": false}),
        );
        round_trip(
            &Action::Upload {
                target: Ref(9).into(),
                paths: vec!["/tmp/cv.pdf".into()],
            },
            json!({"action": "upload", "target": {"ref": "e9"}, "paths": ["/tmp/cv.pdf"]}),
        );
        round_trip(
            &Action::Press {
                key: "Enter".into(),
            },
            json!({"action": "press", "key": "Enter"}),
        );
        round_trip(
            &Action::Scroll {
                target: None,
                dx: 0,
                dy: 400,
            },
            json!({"action": "scroll", "dx": 0, "dy": 400}),
        );
        round_trip(
            &Action::Wait {
                cond: WaitCond::Until(Postcondition::UrlMatches("*/done".into())),
            },
            json!({"action": "wait", "cond": {"until": {"url_matches": "*/done"}}}),
        );
        round_trip(
            &Action::Wait {
                cond: WaitCond::Load,
            },
            json!({"action": "wait", "cond": "load"}),
        );
    }

    #[test]
    fn scroll_defaults() {
        let a: Action = serde_json::from_value(json!({"action": "scroll", "dy": 10})).unwrap();
        assert_eq!(
            a,
            Action::Scroll {
                target: None,
                dx: 0,
                dy: 10
            }
        );
    }

    #[test]
    fn action_rejects_empty_locator_target() {
        let r =
            serde_json::from_value::<Action>(json!({"action": "click", "target": {"locator": {}}}));
        assert!(r.is_err());
    }

    #[test]
    fn postcondition_round_trips() {
        round_trip(
            &Postcondition::All(vec![
                Postcondition::ElementAbsent(Locator::css(".spinner")),
                Postcondition::Any(vec![
                    Postcondition::TextContains {
                        target: None,
                        text: "Thanks".into(),
                    },
                    Postcondition::ValueEquals {
                        target: Locator::css("#q"),
                        value: "x".into(),
                    },
                ]),
            ]),
            json!({"all": [
                {"element_absent": {"css": ".spinner"}},
                {"any": [
                    {"text_contains": {"text": "Thanks"}},
                    {"value_equals": {"target": {"css": "#q"}, "value": "x"}}
                ]}
            ]}),
        );
    }

    #[test]
    fn target_accessor() {
        let a = Action::Press { key: "Tab".into() };
        assert!(a.target().is_none());
        let a = Action::Click {
            target: Ref(1).into(),
        };
        assert_eq!(a.target(), Some(&Target::Ref(Ref(1))));
    }
}
