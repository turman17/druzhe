//! Gemini `streamGenerateContent?alt=sse` (v1beta). Each SSE payload is a full
//! `GenerateContentResponse` holding only the newly generated parts.

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::sse::{Decoder, SseEvent, drive, http_client, stream_error};
use crate::{
    ChatRequest, ChatResponse, EventStream, LlmError, LlmProvider, Message, Part, Result, Role,
    StopReason, ToolCall, Usage,
};

const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";

pub struct Gemini {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl Gemini {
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
impl LlmProvider for Gemini {
    async fn stream(&self, req: &ChatRequest) -> Result<EventStream> {
        let resp = self
            .http
            .post(format!(
                "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
                self.base_url, req.model
            ))
            .header("x-goog-api-key", &self.api_key)
            .json(&body(req))
            .send()
            .await?;
        drive(resp, GeminiDecoder::default()).await
    }
}

fn body(req: &ChatRequest) -> Value {
    let mut body = json!({
        "contents": req.messages.iter().map(content).collect::<Vec<_>>(),
        "generationConfig": {"maxOutputTokens": req.max_tokens},
    });
    if let Some(system) = &req.system {
        body["systemInstruction"] = json!({"parts": [{"text": system}]});
    }
    if !req.tools.is_empty() {
        // `parametersJsonSchema` takes full JSON Schema; `parameters` is an OpenAPI subset
        // that rejects keys like `additionalProperties`.
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "parametersJsonSchema": t.parameters}))
            .collect();
        body["tools"] = json!([{"functionDeclarations": decls}]);
    }
    body
}

fn content(m: &Message) -> Value {
    let role = match m.role {
        Role::User => "user",
        Role::Assistant => "model",
    };
    let parts: Vec<Value> = m
        .content
        .iter()
        .filter_map(|p| match p {
            Part::Text(t) => Some(json!({"text": t})),
            Part::Image { media_type, data } => Some(json!({"inlineData": {"mimeType": media_type, "data": data}})),
            Part::ToolCall(c) => {
                let mut part = json!({"functionCall": {"id": c.id, "name": c.name, "args": c.arguments}});
                if let Some(sig) = &c.signature {
                    part["thoughtSignature"] = json!(sig);
                }
                Some(part)
            }
            Part::ToolResult { call_id, name, content, is_error } => {
                let key = if *is_error { "error" } else { "result" };
                Some(json!({"functionResponse": {"id": call_id, "name": name, "response": {key: content}}}))
            }
            Part::Thinking { .. } | Part::RedactedThinking { .. } => None,
        })
        .collect();
    json!({"role": role, "parts": parts})
}

#[derive(Default)]
struct GeminiDecoder {
    text: String,
    calls: Vec<ToolCall>,
    finish: Option<String>,
    usage: Usage,
}

impl Decoder for GeminiDecoder {
    fn event(&mut self, ev: SseEvent) -> Result<Option<String>> {
        let chunk: Value = serde_json::from_str(&ev.data)?;
        if let Some(err) = chunk.get("error") {
            let status = err["code"].as_u64().and_then(|c| u16::try_from(c).ok());
            return Err(stream_error(err, status));
        }
        if let Some(u) = chunk.get("usageMetadata") {
            let n = |key: &str| u[key].as_u64().unwrap_or(0);
            let cached = n("cachedContentTokenCount");
            self.usage = Usage {
                input_tokens: n("promptTokenCount").saturating_sub(cached),
                output_tokens: n("candidatesTokenCount") + n("thoughtsTokenCount"),
                cache_read_tokens: cached,
                cache_write_tokens: 0,
            };
        }
        if chunk["promptFeedback"]["blockReason"].is_string() {
            self.finish = Some("SAFETY".into());
        }
        let Some(cand) = chunk["candidates"].get(0) else {
            return Ok(None);
        };
        if let Some(reason) = cand["finishReason"].as_str() {
            self.finish = Some(reason.to_string());
        }
        let mut delta = String::new();
        for part in cand["content"]["parts"].as_array().into_iter().flatten() {
            if let Some(call) = part.get("functionCall") {
                let id = match call["id"].as_str() {
                    Some(id) => id.to_string(),
                    // Older models omit ids; tool results still need one to refer back to.
                    None => format!("call_{}", self.calls.len()),
                };
                self.calls.push(ToolCall {
                    id,
                    name: call["name"].as_str().unwrap_or_default().to_string(),
                    arguments: call.get("args").cloned().unwrap_or_else(|| json!({})),
                    signature: part["thoughtSignature"].as_str().map(str::to_string),
                });
            } else if part["thought"].as_bool() != Some(true)
                && let Some(t) = part["text"].as_str()
            {
                delta.push_str(t);
            }
        }
        if delta.is_empty() {
            return Ok(None);
        }
        self.text.push_str(&delta);
        Ok(Some(delta))
    }

    fn finish(self) -> Result<ChatResponse> {
        let finish = self
            .finish
            .ok_or_else(|| LlmError::Stream("stream ended before finishReason".into()))?;
        let mut content = Vec::with_capacity(self.calls.len() + 1);
        if !self.text.is_empty() {
            content.push(Part::Text(self.text));
        }
        let has_calls = !self.calls.is_empty();
        content.extend(self.calls.into_iter().map(Part::ToolCall));
        let stop = match finish.as_str() {
            "MAX_TOKENS" => StopReason::MaxTokens,
            _ if has_calls => StopReason::ToolUse,
            "STOP" => StopReason::EndTurn,
            "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII"
            | "IMAGE_SAFETY" => StopReason::Refusal,
            other => StopReason::Other(other.to_string()),
        };
        Ok(ChatResponse {
            content,
            stop,
            usage: self.usage,
        })
    }
}
