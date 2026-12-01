#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    /// Non-2xx response; `body` is the provider's error payload as sent.
    #[error("api {status}: {body}")]
    Api { status: u16, body: String },
    /// Error event or malformed data inside an otherwise successful stream.
    #[error("stream: {0}")]
    Stream(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl LlmError {
    /// Rate limits, overload and server errors are worth retrying; bad requests are not.
    pub fn is_retryable(&self) -> bool {
        match self {
            LlmError::Http(e) => e.is_timeout() || e.is_connect(),
            LlmError::Api { status, .. } => matches!(status, 408 | 409 | 429) || *status >= 500,
            LlmError::Stream(_) | LlmError::Json(_) => false,
        }
    }
}
