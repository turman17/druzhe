//! Typed subset of the CDP Accessibility domain. Only the fields the snapshot reads are kept,
//! so recorded fixtures stay small and newer Chrome fields never fail to parse.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxNode {
    pub node_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<AxValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<AxValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<AxValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<AxProperty>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_ids: Vec<String>,
    #[serde(
        rename = "backendDOMNodeId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub backend_dom_node_id: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AxValue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AxProperty {
    pub name: String,
    pub value: AxValue,
}

impl AxNode {
    pub fn role(&self) -> String {
        normalize_role(ax_string(&self.role))
    }

    pub fn name(&self) -> String {
        ax_string(&self.name)
    }
}

/// Parses an `Accessibility.getFullAXTree` result.
pub fn parse_full_tree(result: Value) -> bagent_core::Result<Vec<AxNode>> {
    #[derive(Deserialize)]
    struct Full {
        nodes: Vec<AxNode>,
    }
    Ok(serde_json::from_value::<Full>(result)?.nodes)
}

/// Snapshot refs and stale-ref recovery must agree on the iframe role.
pub fn normalize_role(role: String) -> String {
    if role == "IframePresentational" {
        "Iframe".to_string()
    } else {
        role
    }
}

pub fn ax_string(v: &Option<AxValue>) -> String {
    match v.as_ref().and_then(|v| v.value.as_ref()) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_cdp_shape_and_drops_unused_fields() {
        let nodes = parse_full_tree(json!({"nodes": [{
            "nodeId": "7", "ignored": false, "ignoredReasons": [],
            "role": {"type": "role", "value": "IframePresentational"},
            "name": {"type": "computedString", "value": "Ad", "sources": []},
            "childIds": ["8"], "backendDOMNodeId": 42, "frameId": "F"
        }]}))
        .unwrap();
        assert_eq!(nodes[0].role(), "Iframe");
        assert_eq!(nodes[0].name(), "Ad");
        assert_eq!(nodes[0].backend_dom_node_id, Some(42));
        assert_eq!(
            serde_json::to_value(&nodes[0]).unwrap(),
            json!({"nodeId": "7", "role": {"value": "IframePresentational"},
                   "name": {"value": "Ad"}, "childIds": ["8"], "backendDOMNodeId": 42})
        );
    }
}
