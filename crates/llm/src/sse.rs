//! Minimal server-sent-events framing shared by all three providers.

use std::collections::VecDeque;
use std::time::Duration;

use futures_util::{Stream, StreamExt, stream};

use crate::{ChatResponse, EventStream, LlmError, Result, StreamEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental parser: bytes in, complete events out. Lines may be split across chunks.
#[derive(Default)]
struct Parser {
    line: Vec<u8>,
    event: Option<String>,
    data: Option<String>,
}

impl Parser {
    fn push(&mut self, bytes: &[u8], out: &mut VecDeque<SseEvent>) {
        for &b in bytes {
            if b == b'\n' {
                let mut line = std::mem::take(&mut self.line);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                self.line_done(&String::from_utf8_lossy(&line), out);
            } else {
                self.line.push(b);
            }
        }
    }

    fn line_done(&mut self, line: &str, out: &mut VecDeque<SseEvent>) {
        if line.is_empty() {
            self.dispatch(out);
            return;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = Some(value.to_string()),
            "data" => match &mut self.data {
                Some(d) => {
                    d.push('\n');
                    d.push_str(value);
                }
                None => self.data = Some(value.to_string()),
            },
            _ => {}
        }
    }

    fn dispatch(&mut self, out: &mut VecDeque<SseEvent>) {
        let event = self.event.take();
        // Bare `data:` lines are used as keepalives and carry nothing to decode.
        if let Some(data) = self.data.take().filter(|d| !d.trim().is_empty()) {
            out.push_back(SseEvent { event, data });
        }
    }

    fn finish(&mut self, out: &mut VecDeque<SseEvent>) {
        if !self.line.is_empty() {
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
            self.line_done(&line, out);
        }
        self.dispatch(out);
    }
}

fn events<S, B, E>(body: S) -> impl Stream<Item = Result<SseEvent>> + Send
where
    S: Stream<Item = std::result::Result<B, E>> + Send + Unpin,
    B: AsRef<[u8]>,
    LlmError: From<E>,
{
    stream::unfold(
        Some((body, Parser::default(), VecDeque::new())),
        |state| async move {
            let (mut body, mut parser, mut queue) = state?;
            loop {
                if let Some(ev) = queue.pop_front() {
                    return Some((Ok(ev), Some((body, parser, queue))));
                }
                match body.next().await {
                    Some(Ok(chunk)) => parser.push(chunk.as_ref(), &mut queue),
                    Some(Err(e)) => return Some((Err(e.into()), None)),
                    None => {
                        parser.finish(&mut queue);
                        let ev = queue.pop_front()?;
                        return Some((Ok(ev), Some((body, parser, queue))));
                    }
                }
            }
        },
    )
}

/// A stalled stream would otherwise hang a run forever; the read timeout applies per chunk,
/// so long generations are fine as long as tokens keep arriving.
pub(crate) fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(120))
        .build()
        .unwrap_or_default()
}

/// An error object sent inside a 200 stream. With an HTTP-like status it becomes
/// `LlmError::Api` so retry logic treats it like the same failure sent as a status code.
pub(crate) fn stream_error(err: &serde_json::Value, status: Option<u16>) -> LlmError {
    match status {
        Some(status) => LlmError::Api {
            status,
            body: err.to_string(),
        },
        None => LlmError::Stream(err.to_string()),
    }
}

/// Parses streamed tool arguments. Output cut by the token limit leaves broken JSON; that
/// call is dropped (`Ok(None)`) so the caller still gets the `MaxTokens` response.
pub(crate) fn tool_args(json: &str, truncated: bool) -> Result<Option<serde_json::Value>> {
    if json.is_empty() {
        return Ok(Some(serde_json::json!({})));
    }
    match serde_json::from_str(json) {
        Ok(v) => Ok(Some(v)),
        Err(_) if truncated => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Turns one provider's SSE payloads into text deltas plus a final response.
pub(crate) trait Decoder: Send + 'static {
    /// Returns a text delta to forward, if the event carried one.
    fn event(&mut self, ev: SseEvent) -> Result<Option<String>>;
    /// Called once the body ends; errors if the stream was cut before a stop reason.
    fn finish(self) -> Result<ChatResponse>;
}

/// Checks the status, then decodes the body. Non-2xx bodies become `LlmError::Api`.
pub(crate) async fn drive<D: Decoder>(resp: reqwest::Response, decoder: D) -> Result<EventStream> {
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(LlmError::Api {
            status: status.as_u16(),
            body,
        });
    }
    Ok(decode(resp.bytes_stream(), decoder))
}

fn decode<S, B, E, D>(body: S, decoder: D) -> EventStream
where
    S: Stream<Item = std::result::Result<B, E>> + Send + Unpin + 'static,
    B: AsRef<[u8]> + 'static,
    E: 'static,
    LlmError: From<E>,
    D: Decoder,
{
    let sse = Box::pin(events(body));
    Box::pin(stream::unfold(Some((sse, decoder)), |state| async move {
        let (mut sse, mut decoder) = state?;
        loop {
            match sse.next().await {
                Some(Ok(ev)) => match decoder.event(ev) {
                    Ok(Some(text)) => {
                        return Some((Ok(StreamEvent::Text(text)), Some((sse, decoder))));
                    }
                    Ok(None) => {}
                    Err(e) => return Some((Err(e), None)),
                },
                Some(Err(e)) => return Some((Err(e), None)),
                None => return Some((decoder.finish().map(StreamEvent::Done), None)),
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn parse(chunks: &[&'static str]) -> Vec<SseEvent> {
        let body = stream::iter(chunks.iter().map(|c| Ok::<_, LlmError>(c.as_bytes())));
        events(body).map(|r| r.unwrap()).collect().await
    }

    fn ev(event: Option<&str>, data: &str) -> SseEvent {
        SseEvent {
            event: event.map(str::to_string),
            data: data.to_string(),
        }
    }

    #[tokio::test]
    async fn parses_named_events_split_across_chunks() {
        let got = parse(&["event: ping\nda", "ta: {}\n\nevent: x\r\ndata: 1\r\n\r\n"]).await;
        assert_eq!(got, vec![ev(Some("ping"), "{}"), ev(Some("x"), "1")]);
    }

    #[tokio::test]
    async fn joins_multiline_data_and_ignores_comments() {
        let got = parse(&[": keepalive\n\ndata: a\ndata: b\n\n"]).await;
        assert_eq!(got, vec![ev(None, "a\nb")]);
    }

    #[tokio::test]
    async fn skips_events_with_empty_data() {
        let got = parse(&["data:\n\ndata: \n\ndata: x\n\n"]).await;
        assert_eq!(got, vec![ev(None, "x")]);
    }

    #[tokio::test]
    async fn flushes_last_event_without_trailing_blank_line() {
        let got = parse(&["data: [DONE]"]).await;
        assert_eq!(got, vec![ev(None, "[DONE]")]);
    }
}
