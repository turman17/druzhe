//! Tab lifecycle over the browser connection (direct mode only: `chrome.debugger` has no
//! Target domain at the browser level).

use bagent_core::{Error, Result};
use serde_json::json;

use crate::CdpTransport;

/// Opens `url` in a new tab and returns its target id.
pub async fn create_target(cdp: &dyn CdpTransport, url: &str) -> Result<String> {
    create_target_with(cdp, url, false).await
}

/// `create_target`; with `background`, the tab opens without being brought to the front.
pub async fn create_target_with(
    cdp: &dyn CdpTransport,
    url: &str,
    background: bool,
) -> Result<String> {
    let mut params = json!({ "url": url });
    if background {
        params["background"] = true.into();
    }
    let v = cdp.send(None, "Target.createTarget", params).await?;
    v["targetId"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| Error::Other("createTarget returned no targetId".into()))
}

/// Closes a tab.
pub async fn close_target(cdp: &dyn CdpTransport, target_id: &str) -> Result<()> {
    cdp.send(None, "Target.closeTarget", json!({"targetId": target_id}))
        .await?;
    Ok(())
}

/// Brings a tab to the front.
pub async fn activate_target(cdp: &dyn CdpTransport, target_id: &str) -> Result<()> {
    cdp.send(
        None,
        "Target.activateTarget",
        json!({"targetId": target_id}),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Event;
    use async_trait::async_trait;
    use serde_json::Value;
    use std::sync::Mutex;
    use tokio::sync::broadcast;

    #[derive(Default)]
    struct Fake(Mutex<Vec<(String, Value)>>);

    #[async_trait]
    impl CdpTransport for Fake {
        async fn send(&self, s: Option<&str>, method: &str, params: Value) -> Result<Value> {
            assert_eq!(s, None);
            self.0.lock().unwrap().push((method.into(), params));
            Ok(match method {
                "Target.createTarget" => json!({"targetId": "T1"}),
                _ => json!({}),
            })
        }
        fn events(&self) -> broadcast::Receiver<Event> {
            broadcast::channel(1).1
        }
    }

    #[tokio::test]
    async fn target_helpers_send_their_commands() {
        let f = Fake::default();
        assert_eq!(create_target(&f, "https://a.test/").await.unwrap(), "T1");
        activate_target(&f, "T1").await.unwrap();
        close_target(&f, "T1").await.unwrap();
        assert_eq!(
            *f.0.lock().unwrap(),
            [
                (
                    "Target.createTarget".into(),
                    json!({"url": "https://a.test/"})
                ),
                ("Target.activateTarget".into(), json!({"targetId": "T1"})),
                ("Target.closeTarget".into(), json!({"targetId": "T1"})),
            ]
        );
    }
}
