//! Anthropic Messages API (`POST /v1/messages`, `stream: true`).

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::sse::{Decoder, SseEvent, drive, http_client, stream_error, tool_args};
use crate::{
    ChatRequest, ChatResponse, EventStream, LlmError, LlmProvider, Message, Part, Result, Role,
    StopReason, ToolCall, Usage,
};

const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

pub struct Anthropic {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl Anthropic {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            http: http_client(),
            api_key: api_key.into(),
            base_url: DEFAULT_BASE_URL.into(),
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }
}

#[async_trait]
impl LlmProvider for Anthropic {
    async fn stream(&self, req: &ChatRequest) -> Result<EventStream> {
        let resp = self
            .http
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&body(req))
            .send()
            .await?;
        drive(resp, AnthropicDecoder::default()).await
    }
}

fn body(req: &ChatRequest) -> Value {
    let ephemeral = json!({"type": "ephemeral"});
    let mut body = json!({
        "model": req.model,
        "max_tokens": req.max_tokens,
        "stream": true,
        "messages": req.messages.iter().filter_map(message).collect::<Vec<_>>(),
    });
    if let Some(system) = &req.system {
        let mut block = json!({"type": "text", "text": system});
        if req.cache {
            block["cache_control"] = ephemeral.clone();
        }
        body["system"] = json!([block]);
    }
    if !req.tools.is_empty() {
        let mut tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.parameters}))
            .collect();
        if req.cache
            && let Some(last) = tools.last_mut()
        {
            last["cache_control"] = ephemeral.clone();
        }
        body["tools"] = Value::Array(tools);
    }
    // The newest block is the breakpoint, so each turn reads the previous turn's prefix
    // from cache and writes only what was appended.
    if req.cache
        && let Some(block) = body["messages"]
            .as_array_mut()
            .and_then(|m| m.last_mut())
            .and_then(|m| m["content"].as_array_mut())
            .and_then(|c| {
                c.iter_mut()
                    .rev()
                    .find(|b| !b["type"].as_str().unwrap_or_default().ends_with("thinking"))
            })
    {
        block["cache_control"] = ephemeral;
    }
    body
}

/// `None` for a message left empty after dropping empty text, which the API rejects.
fn message(m: &Message) -> Option<Value> {
    let role = match m.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    let content: Vec<Value> = m.content.iter().filter_map(block).collect();
    (!content.is_empty()).then(|| json!({"role": role, "content": content}))
}

fn block(p: &Part) -> Option<Value> {
    Some(match p {
        // The API rejects empty text blocks.
        Part::Text(t) if t.is_empty() => return None,
        Part::Text(t) => json!({"type": "text", "text": t}),
        Part::Image { media_type, data } => json!({"type": "image",
            "source": {"type": "base64", "media_type": media_type, "data": data}}),
        Part::ToolCall(c) => {
            json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.arguments})
        }
        Part::ToolResult {
            call_id,
            content,
            is_error,
            ..
        } => json!({"type": "tool_result",
            "tool_use_id": call_id, "content": content, "is_error": is_error}),
        Part::Thinking { text, signature } => {
            json!({"type": "thinking", "thinking": text, "signature": signature})
        }
        Part::RedactedThinking { data } => json!({"type": "redacted_thinking", "data": data}),
    })
}

enum Block {
    Text(String),
    Tool {
        id: String,
        name: String,
        json: String,
    },
    Thinking {
        text: String,
        signature: String,
    },
    Redacted(String),
    /// Server-side or future block types we don't model; skipped.
    Other,
}

#[derive(Default)]
struct AnthropicDecoder {
    blocks: Vec<Block>,
    usage: Usage,
    stop: Option<StopReason>,
}

fn str_at(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn read_usage(u: &Value, usage: &mut Usage) {
    let set = |field: &mut u64, key: &str| {
        if let Some(n) = u[key].as_u64() {
            *field = n;
        }
    };
    set(&mut usage.input_tokens, "input_tokens");
    set(&mut usage.output_tokens, "output_tokens");
    set(&mut usage.cache_read_tokens, "cache_read_input_tokens");
    set(&mut usage.cache_write_tokens, "cache_creation_input_tokens");
}

impl Decoder for AnthropicDecoder {
    fn event(&mut self, ev: SseEvent) -> Result<Option<String>> {
        let data: Value = serde_json::from_str(&ev.data)?;
        match data["type"].as_str().unwrap_or_default() {
            "message_start" => read_usage(&data["message"]["usage"], &mut self.usage),
            "content_block_start" => {
                let b = &data["content_block"];
                self.blocks
                    .push(match b["type"].as_str().unwrap_or_default() {
                        "text" => Block::Text(str_at(b, "text")),
                        "tool_use" => Block::Tool {
                            id: str_at(b, "id"),
                            name: str_at(b, "name"),
                            json: String::new(),
                        },
                        "thinking" => Block::Thinking {
                            text: str_at(b, "thinking"),
                            signature: str_at(b, "signature"),
                        },
                        "redacted_thinking" => Block::Redacted(str_at(b, "data")),
                        _ => Block::Other,
                    });
            }
            "content_block_delta" => {
                let d = &data["delta"];
                let piece = |key: &str| d[key].as_str().unwrap_or_default();
                match (
                    self.blocks.last_mut(),
                    d["type"].as_str().unwrap_or_default(),
                ) {
                    (Some(Block::Text(t)), "text_delta") => {
                        t.push_str(piece("text"));
                        return Ok(Some(piece("text").to_string()));
                    }
                    (Some(Block::Tool { json, .. }), "input_json_delta") => {
                        json.push_str(piece("partial_json"))
                    }
                    (Some(Block::Thinking { text, .. }), "thinking_delta") => {
                        text.push_str(piece("thinking"))
                    }
                    (Some(Block::Thinking { signature, .. }), "signature_delta") => {
                        signature.push_str(piece("signature"))
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(reason) = data["delta"]["stop_reason"].as_str() {
                    self.stop = Some(stop_reason(reason));
                }
                read_usage(&data["usage"], &mut self.usage);
            }
            "error" => {
                let status = match data["error"]["type"].as_str() {
                    Some("overloaded_error") => Some(529),
                    Some("api_error") => Some(500),
                    Some("rate_limit_error") => Some(429),
                    _ => None,
                };
                return Err(stream_error(&data["error"], status));
            }
            _ => {}
        }
        Ok(None)
    }

    fn finish(self) -> Result<ChatResponse> {
        let stop = self
            .stop
            .ok_or_else(|| LlmError::Stream("stream ended before message_delta".into()))?;
        let mut content = Vec::with_capacity(self.blocks.len());
        for b in self.blocks {
            content.push(match b {
                Block::Text(t) => Part::Text(t),
                Block::Tool { id, name, json } => {
                    let Some(arguments) = tool_args(&json, stop == StopReason::MaxTokens)? else {
                        continue;
                    };
                    Part::ToolCall(ToolCall {
                        id,
                        name,
                        arguments,
                        signature: None,
                    })
                }
                Block::Thinking { text, signature } => Part::Thinking { text, signature },
                Block::Redacted(data) => Part::RedactedThinking { data },
                Block::Other => continue,
            });
        }
        Ok(ChatResponse {
            content,
            stop,
            usage: self.usage,
        })
    }
}

fn stop_reason(s: &str) -> StopReason {
    match s {
        "end_turn" | "stop_sequence" => StopReason::EndTurn,
        "tool_use" => StopReason::ToolUse,
        "max_tokens" => StopReason::MaxTokens,
        "refusal" => StopReason::Refusal,
        other => StopReason::Other(other.to_string()),
    }
}
