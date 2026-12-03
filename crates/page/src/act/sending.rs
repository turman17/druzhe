//! What a held request would send, readable for the approval prompt (ADR 0014). Built from
//! page data, so untrusted: secret-like fields are hidden here; the guard masks profile values
//! and shortens what is left.

use bagent_cdp::CdpTransport;
use bagent_core::{Field, Sending};
use base64::Engine;
use serde_json::{Value, json};

/// Body bytes read; past this the preview says it is truncated.
const MAX_BODY: usize = 64 * 1024;
/// Fields shown; past this the preview says it is truncated.
const MAX_FIELDS: usize = 40;
const HIDDEN: &str = "(hidden)";

/// The request of a `Fetch.requestPaused` event, its body read (from the event, else asked
/// for) and parsed as JSON, a URL-encoded or a multipart form, else shown as text.
pub(crate) async fn read(cdp: &dyn CdpTransport, session: Option<&str>, params: &Value) -> Sending {
    let req = &params["request"];
    let url = req["url"].as_str().unwrap_or_default();
    let url = url.split(['?', '#']).next().unwrap_or_default().to_string();
    let mut s = Sending {
        method: req["method"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_uppercase(),
        url,
        ..Sending::default()
    };
    let mut body = match body_of(cdp, session, params).await {
        Some(b) if !b.is_empty() => b,
        _ => return s,
    };
    if body.len() > MAX_BODY {
        body.truncate(MAX_BODY);
        s.truncated = true;
    }
    let mut fields = parse(&content_type(&req["headers"]), &body);
    if fields.len() > MAX_FIELDS {
        fields.truncate(MAX_FIELDS);
        s.truncated = true;
    }
    for f in &mut fields {
        if secret_name(&f.name) || secret_value(&f.value) {
            f.value = HIDDEN.into();
        }
    }
    s.fields = fields;
    s
}

async fn body_of(cdp: &dyn CdpTransport, session: Option<&str>, params: &Value) -> Option<Vec<u8>> {
    let req = &params["request"];
    if let Some(d) = req["postData"].as_str() {
        return Some(d.as_bytes().to_vec());
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    if let Some(entries) = req["postDataEntries"].as_array() {
        let mut out = Vec::new();
        for e in entries {
            out.extend(b64.decode(e["bytes"].as_str().unwrap_or_default()).ok()?);
        }
        return Some(out);
    }
    if req["hasPostData"] != true {
        return None;
    }
    let id = params["requestId"].as_str()?;
    let r = cdp
        .send(
            session,
            "Fetch.getRequestPostData",
            json!({ "requestId": id }),
        )
        .await
        .ok()?;
    let data = r["postData"].as_str()?;
    if r["base64Encoded"] == true {
        b64.decode(data).ok()
    } else {
        Some(data.as_bytes().to_vec())
    }
}

/// The `Content-Type` header, lowercase-insensitive name, value as sent.
fn content_type(headers: &Value) -> String {
    headers
        .as_object()
        .and_then(|h| {
            h.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                .and_then(|(_, v)| v.as_str().map(String::from))
        })
        .unwrap_or_default()
}

fn parse(ctype: &str, body: &[u8]) -> Vec<Field> {
    let lower = ctype.to_ascii_lowercase();
    let text = String::from_utf8_lossy(body);
    if lower.starts_with("multipart/form-data")
        && let Some(b) = boundary(ctype)
    {
        return multipart(&text, &b);
    }
    if lower.contains("x-www-form-urlencoded") {
        return url::form_urlencoded::parse(body)
            .map(|(k, v)| field(&k, &v))
            .collect();
    }
    let trimmed = text.trim_start();
    if (lower.contains("json") || trimmed.starts_with(['{', '[']))
        && let Ok(v) = serde_json::from_str::<Value>(&text)
    {
        let mut out = Vec::new();
        flatten("", &v, &mut out);
        return out;
    }
    if std::str::from_utf8(body).is_ok() {
        vec![field("body", &text)]
    } else {
        vec![field("body", &format!("({} bytes)", body.len()))]
    }
}

fn field(name: &str, value: &str) -> Field {
    Field {
        name: name.into(),
        value: value.into(),
    }
}

/// Nested names joined with `.`; a list of plain values is one field, `a, b`.
fn flatten(prefix: &str, v: &Value, out: &mut Vec<Field>) {
    let join = |k: &str| {
        if prefix.is_empty() {
            k.to_string()
        } else {
            format!("{prefix}.{k}")
        }
    };
    match v {
        Value::Object(m) => m.iter().for_each(|(k, v)| flatten(&join(k), v, out)),
        Value::Array(a) if a.iter().all(|v| !v.is_object() && !v.is_array()) => {
            let items: Vec<String> = a.iter().map(scalar).collect();
            out.push(field(or_body(prefix), &items.join(", ")));
        }
        Value::Array(a) => a
            .iter()
            .enumerate()
            .for_each(|(i, v)| flatten(&join(&i.to_string()), v, out)),
        v => out.push(field(or_body(prefix), &scalar(v))),
    }
}

/// A top-level value has no name of its own.
fn or_body(name: &str) -> &str {
    if name.is_empty() { "body" } else { name }
}

fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

fn boundary(ctype: &str) -> Option<String> {
    ctype.split(';').find_map(|p| {
        let (k, v) = p.trim().split_once('=')?;
        k.eq_ignore_ascii_case("boundary")
            .then(|| v.trim_matches('"').to_string())
    })
}

/// Form parts by name; a file part shows its file name, never its bytes.
fn multipart(text: &str, boundary: &str) -> Vec<Field> {
    let delim = format!("--{boundary}");
    text.split(delim.as_str())
        .filter_map(|part| {
            let (head, value) = part.split_once("\r\n\r\n")?;
            let disp = head
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-disposition"))?;
            let name = param(disp, "name")?;
            Some(match param(disp, "filename") {
                Some(f) => field(&name, &format!("(file {f})")),
                None => field(&name, value.strip_suffix("\r\n").unwrap_or(value)),
            })
        })
        .collect()
}

/// `key="value"` in a header line.
fn param(line: &str, key: &str) -> Option<String> {
    line.split(';').find_map(|p| {
        let (k, v) = p.trim().split_once('=')?;
        (k == key).then(|| v.trim_matches('"').to_string())
    })
}

/// Field names that carry credentials: hidden, whatever the value.
fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const PARTS: &[&str] = &[
        "pass",
        "pwd",
        "token",
        "secret",
        "csrf",
        "xsrf",
        "session",
        "cookie",
        "otp",
        "cvv",
        "cvc",
        "apikey",
        "api_key",
        "api-key",
        "signature",
        "cardnumber",
        "card_number",
    ];
    const WORDS: &[&str] = &["auth", "authorization", "key", "pin", "ssn", "sig"];
    PARTS.iter().any(|p| n.contains(p))
        || n.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| WORDS.contains(&w))
}

/// Values that look like a bearer token (a JWT), whatever the field is called.
fn secret_value(v: &str) -> bool {
    v.starts_with("eyJ") && v.len() > 30 && v.matches('.').count() == 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act::fake::Fake;
    use std::sync::Arc;

    fn names(fs: &[Field]) -> Vec<(String, String)> {
        fs.iter()
            .map(|f| (f.name.clone(), f.value.clone()))
            .collect()
    }

    fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn a_json_post_lists_its_fields_and_hides_secrets() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let body = json!({"title": "Held", "tags": ["rust", "web"], "author": {"name": "Yu"},
                          "csrf_token": "abc", "password": "pw", "bio": null});
        let s = read(
            &f,
            Some("T"),
            &json!({"requestId": "1", "request": {
                "method": "post", "url": "https://a.test/editor/publish?x=1#y",
                "headers": {"Content-Type": "application/json"},
                "postData": body.to_string()}}),
        )
        .await;
        assert_eq!(
            (s.method.as_str(), s.url.as_str()),
            ("POST", "https://a.test/editor/publish")
        );
        assert!(!s.truncated);
        assert_eq!(
            names(&s.fields),
            pairs(&[
                ("author.name", "Yu"),
                ("bio", "null"),
                ("csrf_token", HIDDEN),
                ("password", HIDDEN),
                ("tags", "rust, web"),
                ("title", "Held"),
            ])
        );
    }

    #[test]
    fn forms_and_multipart_by_name_and_files_by_file_name() {
        assert_eq!(
            names(&parse(
                "application/x-www-form-urlencoded",
                b"q=a+b&email=x%40y.test&api_key=k"
            )),
            pairs(&[("q", "a b"), ("email", "x@y.test"), ("api_key", "k")])
        );
        let body = "--XX\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nYu\r\n\
                    --XX\r\nContent-Disposition: form-data; name=\"cv\"; filename=\"cv.pdf\"\r\n\
                    Content-Type: application/pdf\r\n\r\n%PDF-1.4 ...\r\n--XX--\r\n";
        assert_eq!(
            names(&parse(
                "multipart/form-data; boundary=\"XX\"",
                body.as_bytes()
            )),
            pairs(&[("name", "Yu"), ("cv", "(file cv.pdf)")])
        );
        assert_eq!(
            names(&parse("", &[0xff, 0x00, 0x01])),
            pairs(&[("body", "(3 bytes)")])
        );
        assert_eq!(names(&parse("text/plain", b"hi")), pairs(&[("body", "hi")]));
        assert_eq!(
            names(&parse("application/json", br#"[{"id": 1}, {"id": 2}]"#)),
            pairs(&[("0.id", "1"), ("1.id", "2")])
        );
    }

    #[test]
    fn secret_names_are_words_not_letters() {
        for n in [
            "password",
            "user[pass]",
            "authToken",
            "auth",
            "X-Api-Key",
            "pin",
            "otp_code",
        ] {
            assert!(secret_name(n), "{n}");
        }
        for n in ["author", "title", "keywords", "spinner", "description"] {
            assert!(!secret_name(n), "{n}");
        }
        assert!(secret_value(
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl"
        ));
    }

    #[tokio::test]
    async fn a_body_not_in_the_event_is_asked_for_and_capped() {
        let big = format!("a={}", "x".repeat(MAX_BODY));
        let f = Arc::new(Fake::new(move |_, m, _| {
            assert_eq!(m, "Fetch.getRequestPostData");
            Ok(
                json!({"postData": base64::engine::general_purpose::STANDARD.encode(&big),
                      "base64Encoded": true}),
            )
        }));
        let s = read(
            f.as_ref(),
            Some("T"),
            &json!({"requestId": "7", "request": {"method": "PUT", "url": "https://a.test/x",
                    "hasPostData": true,
                    "headers": {"content-type": "application/x-www-form-urlencoded"}}}),
        )
        .await;
        assert!(s.truncated);
        assert_eq!(s.fields.len(), 1);
        assert_eq!(s.fields[0].value.len(), MAX_BODY - 2);
        assert_eq!(f.calls("Fetch.getRequestPostData")[0].1["requestId"], "7");
    }

    #[tokio::test]
    async fn no_body_no_fields() {
        let f = Fake::new(|_, _, _| Ok(json!({})));
        let s = read(
            &f,
            None,
            &json!({"requestId": "1", "request": {"method": "DELETE", "url": "https://a.test/s/1"}}),
        )
        .await;
        assert!(s.fields.is_empty() && !s.truncated);
        assert!(f.calls("Fetch.getRequestPostData").is_empty());
    }
}
