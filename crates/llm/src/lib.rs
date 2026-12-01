//! LLM providers for standalone mode. One `LlmProvider` trait over three wire formats
//! (Anthropic Messages, OpenAI-compatible chat, Gemini generateContent), all streamed over
//! SSE, with usage split into uncached / cache-read / cache-write tokens so `bagent bench`
//! can price a run exactly (ADR 0005).

mod anthropic;
mod error;
mod gemini;
mod openai;

mod pricing;
mod sse;

use std::pin::Pin;

use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use anthropic::Anthropic;
pub use error::LlmError;
pub use gemini::Gemini;
pub use openai::OpenAiCompat;

pub use pricing::{Pricing, pricing};

pub type Result<T, E = LlmError> = std::result::Result<T, E>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Part>,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![Part::Text(text.into())],
        }
    }

    pub fn assistant(content: Vec<Part>) -> Self {
        Self {
            role: Role::Assistant,
            content,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Text(String),
    /// Base64 image, e.g. a screenshot for the vision tier.
    Image {
        media_type: String,
        data: String,
    },
    ToolCall(ToolCall),
    /// `name` is required by Gemini, which matches results to calls by function name.
    ToolResult {
        call_id: String,
        name: String,
        content: String,
        is_error: bool,
    },
    /// Anthropic reasoning state. It must be sent back unchanged in a tool loop on the same
    /// provider; the other adapters drop it.
    Thinking {
        text: String,
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    /// Gemini `thoughtSignature`, echoed back on the same part in later turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments object.
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    pub model: String,
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
    /// Anthropic only: mark tools, system and the newest message as cache breakpoints.
    /// OpenAI and Gemini cache implicitly.
    pub cache: bool,
}

impl ChatRequest {
    pub fn new(model: impl Into<String>, messages: Vec<Message>) -> Self {
        Self {
            model: model.into(),
            system: None,
            messages,
            tools: Vec::new(),
            max_tokens: 16_000,
            cache: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal,
    Other(String),
}

/// Token counts normalised across providers. `input_tokens` excludes cached tokens, so the
/// prompt size is `input_tokens + cache_read_tokens + cache_write_tokens`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl Usage {
    /// USD cost, or `None` when the model is not in the pricing table (e.g. local Ollama).
    pub fn cost(&self, model: &str) -> Option<f64> {
        pricing(model).map(|p| p.cost(self))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatResponse {
    pub content: Vec<Part>,
    pub stop: StopReason,
    pub usage: Usage,
}

impl ChatResponse {
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|p| match p {
                Part::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.content.iter().filter_map(|p| match p {
            Part::ToolCall(c) => Some(c),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Text(String),
    /// Always the last item of a successful stream.
    Done(ChatResponse),
}

pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>;

/// Held as `Arc<dyn LlmProvider>` because the tier router picks providers at runtime.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn stream(&self, req: &ChatRequest) -> Result<EventStream>;

    async fn chat(&self, req: &ChatRequest) -> Result<ChatResponse> {
        let mut events = self.stream(req).await?;
        while let Some(ev) = events.next().await {
            if let StreamEvent::Done(resp) = ev? {
                return Ok(resp);
            }
        }
        Err(LlmError::Stream(
            "stream ended without a final response".into(),
        ))
    }
}
