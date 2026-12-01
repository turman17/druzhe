//! Visible text of the page or of a CSS-scoped element, tidied and truncated to a budget.

use bagent_cdp::CdpTransport;
use bagent_core::{Error, Result};
use serde_json::json;

use crate::capture::exception_text;

/// Reads `innerText` of `selector` (or `<body>`), with blank-line runs collapsed and the
/// result cut to `max_chars` characters.
pub async fn read_text(
    cdp: &dyn CdpTransport,
    session: Option<&str>,
    selector: Option<&str>,
    max_chars: usize,
) -> Result<String> {
    let sel = serde_json::to_string(&selector)?;
    let expr = format!(
        "(s => {{ const el = s ? document.querySelector(s) : document.body; \
         return el ? el.innerText : null; }})({sel})"
    );
    let r = cdp
        .send(
            session,
            "Runtime.evaluate",
            json!({"expression": expr, "returnByValue": true}),
        )
        .await?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(Error::Locator(format!(
            "invalid selector {selector:?}: {}",
            exception_text(e)
        )));
    }
    let text = r["result"]["value"].as_str().ok_or_else(|| {
        Error::NotFound(format!(
            "selector {:?} matched no element",
            selector.unwrap_or("body")
        ))
    })?;
    Ok(truncate(&tidy(text), max_chars))
}

/// Trims line ends and keeps at most one blank line between paragraphs.
pub fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = false;
    for line in text.lines().map(str::trim_end) {
        if line.trim().is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if blank {
            out.push('\n');
            blank = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.truncate(out.trim_end().len());
    out
}

/// Cuts to `max_chars` characters and says how much was dropped.
pub fn truncate(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars).collect();
    format!("{kept}\n[truncated: {} more chars]", total - max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidy_collapses_blank_runs_and_trailing_space() {
        assert_eq!(tidy("\n\na  \n\n\n\nb\n  \nc\n\n"), "a\n\nb\n\nc");
    }

    #[test]
    fn truncate_keeps_short_text() {
        assert_eq!(truncate("hello", 5), "hello");
    }

    #[test]
    fn truncate_counts_chars_not_bytes() {
        assert_eq!(
            truncate("héllo wörld", 5),
            "héllo\n[truncated: 6 more chars]"
        );
    }
}
