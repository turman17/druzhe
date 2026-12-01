//! OpenAI-compatible Chat Completions (`POST {base}/chat/completions`), used for OpenAI,
//! OpenRouter, Ollama and anything else that speaks the same format.

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::sse::{Decoder, SseEvent, drive, http_client, stream_error, tool_args};
use crate::{
    ChatRequest, ChatResponse, EventStream, LlmError, LlmProvider, Message, Part, Result, Role,
    StopReason, ToolCall, Usage,
};

pub struct OpenAiCompat {
    http: reqwest::Client,
    api_key: Option<String>,
    base_url: String,
    /// OpenAI deprecated `max_tokens` (reasoning models reject it); Ollama only documents it.
    max_tokens_field: &'static str,
}

impl OpenAiCompat {
    /// Any OpenAI-compatible server. `base_url` includes the version path, e.g. `.../v1`.
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        Self {
            http: http_client(),
            api_key,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            max_tokens_field: "max_tokens",
        }
    }

    pub fn openai(api_key: impl Into<String>) -> Self {
        Self {
            max_tokens_field: "max_completion_tokens",
            ..Self::new("https://api.openai.com/v1", Some(api_key.into()))
        }
    }

    pub fn openrouter(api_key: impl Into<String>) -> Self {
        Self::new("https://openrouter.ai/api/v1", Some(api_key.into()))
    }

    pub fn ollama() -> Self {
        Self::new("http://localhost:11434/v1", None)
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    fn body(&self, req: &ChatRequest) -> Value {
        let mut messages = Vec::with_capacity(req.messages.len() + 1);
        if let Some(system) = &req.system {
            messages.push(json!({"role": "system", "content": system}));
        }
        for m in &req.messages {
            push_message(m, &mut messages);
        }
        let mut body = json!({
            "model": req.model,
            "messages": messages,
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        body[self.max_tokens_field] = json!(req.max_tokens);
        if !req.tools.is_empty() {
            body["tools"] = req
                .tools
                .iter()
                .map(|t| {
                    json!({"type": "function", "function": {"name": t.name,
                    "description": t.description, "parameters": t.parameters}})
                })
                .collect();
        }
        body
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompat {
    async fn stream(&self, req: &ChatRequest) -> Result<EventStream> {
        let mut http = self
            .http
            .post(format!("{}/chat/completions", self.base_url))
            .json(&self.body(req));
        if let Some(key) = &self.api_key {
            http = http.bearer_auth(key);
        }
        drive(http.send().await?, OpenAiDecoder::default()).await
    }
}

/// One of our messages can become several: tool results are separate `tool` messages and
/// must directly follow the assistant message that made the calls.
fn push_message(m: &Message, out: &mut Vec<Value>) {
    match m.role {
        Role::Assistant => {
            let text: String = m
                .content
                .iter()
                .filter_map(|p| match p {
                    Part::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            let calls: Vec<Value> = m
                .content
                .iter()
                .filter_map(|p| match p {
                    Part::ToolCall(c) => Some(json!({"id": c.id, "type": "function",
                        "function": {"name": c.name, "arguments": c.arguments.to_string()}})),
                    _ => None,
                })
                .collect();
            // Thinking-only turns from another provider have nothing OpenAI accepts.
            if text.is_empty() && calls.is_empty() {
                return;
            }
            let mut msg = json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) }});
            if !calls.is_empty() {
                msg["tool_calls"] = Value::Array(calls);
            }
            out.push(msg);
        }
        Role::User => {
            let mut parts = Vec::new();
            for p in &m.content {
                match p {
                    Part::ToolResult {
                        call_id, content, ..
                    } => {
                        out.push(
                            json!({"role": "tool", "tool_call_id": call_id, "content": content}),
                        );
                    }
                    Part::Text(t) => parts.push(json!({"type": "text", "text": t})),
                    Part::Image { media_type, data } => parts.push(json!({"type": "image_url",
                        "image_url": {"url": format!("data:{media_type};base64,{data}")}})),
                    _ => {}
                }
            }
            if !parts.is_empty() {
                out.push(json!({"role": "user", "content": parts}));
            }
        }
    }
}

#[derive(Default)]
struct PendingCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct OpenAiDecoder {
    text: String,
    /// Indexed by the `index` field of the tool-call deltas.
    calls: Vec<PendingCall>,
    finish: Option<String>,
    usage: Usage,
}

impl Decoder for OpenAiDecoder {
    fn event(&mut self, ev: SseEvent) -> Result<Option<String>> {
        if ev.data == "[DONE]" {
            return Ok(None);
        }
        let chunk: Value = serde_json::from_str(&ev.data)?;
        if let Some(err) = chunk.get("error") {
            let status = err["code"].as_u64().and_then(|c| u16::try_from(c).ok());
            return Err(stream_error(err, status));
        }
        if let Some(u) = chunk.get("usage").filter(|u| !u.is_null()) {
            let n = |v: &Value| v.as_u64().unwrap_or(0);
            let details = &u["prompt_tokens_details"];
            let read = n(&details["cached_tokens"]);
            let write = n(&details["cache_write_tokens"]);
            self.usage = Usage {
                input_tokens: n(&u["prompt_tokens"]).saturating_sub(read + write),
                output_tokens: n(&u["completion_tokens"]),
                cache_read_tokens: read,
                cache_write_tokens: write,
            };
        }
        let Some(choice) = chunk["choices"].get(0) else {
            return Ok(None);
        };
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish = Some(reason.to_string());
        }
        let delta = &choice["delta"];
        for tc in delta["tool_calls"].as_array().into_iter().flatten() {
            let index = tc["index"].as_u64().unwrap_or(0);
            // Calls are numbered from 0 with no gaps; a jump ahead would make us allocate
            // whatever the server claims.
            let call = match usize::try_from(index) {
                Ok(i) if i < self.calls.len() => &mut self.calls[i],
                Ok(i) if i == self.calls.len() => {
                    self.calls.push(PendingCall::default());
                    &mut self.calls[i]
                }
                _ => {
                    return Err(LlmError::Stream(format!(
                        "tool call index {index} skips ahead of {}",
                        self.calls.len()
                    )));
                }
            };
            if let Some(id) = tc["id"].as_str() {
                call.id = id.to_string();
            }
            let f = &tc["function"];
            if let Some(name) = f["name"].as_str() {
                call.name.push_str(name);
            }
            if let Some(args) = f["arguments"].as_str() {
                call.arguments.push_str(args);
            }
        }
        match delta["content"].as_str() {
            Some(t) if !t.is_empty() => {
                self.text.push_str(t);
                Ok(Some(t.to_string()))
            }
            _ => Ok(None),
        }
    }

    fn finish(self) -> Result<ChatResponse> {
        let finish = self
            .finish
            .ok_or_else(|| LlmError::Stream("stream ended before finish_reason".into()))?;
        let mut content = Vec::with_capacity(self.calls.len() + 1);
        if !self.text.is_empty() {
            content.push(Part::Text(self.text));
        }
        let has_calls = !self.calls.is_empty();
        for c in self.calls {
            let Some(arguments) = tool_args(&c.arguments, finish == "length")? else {
                continue;
            };
            content.push(Part::ToolCall(ToolCall {
                id: c.id,
                name: c.name,
                arguments,
                signature: None,
            }));
        }
        let stop = match finish.as_str() {
            "length" => StopReason::MaxTokens,
            _ if has_calls => StopReason::ToolUse,
            "stop" => StopReason::EndTurn,
            "content_filter" => StopReason::Refusal,
            other => StopReason::Other(other.to_string()),
        };
        Ok(ChatResponse {
            content,
            stop,
            usage: self.usage,
        })
    }
}
