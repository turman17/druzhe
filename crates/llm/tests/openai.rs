use bagent_llm::{
    ChatRequest, LlmError, LlmProvider, Message, OpenAiCompat, Part, Role, StopReason, StreamEvent,
    ToolCall, ToolSpec, Usage,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sse(chunks: &[Value]) -> ResponseTemplate {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

fn delta(d: Value, finish: Value) -> Value {
    json!({"id": "c1", "object": "chat.completion.chunk",
           "choices": [{"index": 0, "delta": d, "finish_reason": finish}]})
}

fn two_tool_calls() -> ResponseTemplate {
    sse(&[
        delta(
            json!({"role": "assistant", "content": "Filling "}),
            Value::Null,
        ),
        delta(json!({"content": "form."}), Value::Null),
        delta(
            json!({"tool_calls": [{"index": 0, "id": "call_a", "type": "function",
            "function": {"name": "fill", "arguments": ""}}]}),
            Value::Null,
        ),
        delta(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "{\"ref\":\"e1\","}}]}),
            Value::Null,
        ),
        delta(
            json!({"tool_calls": [{"index": 1, "id": "call_b", "type": "function",
            "function": {"name": "click", "arguments": "{\"ref\":\"e9\"}"}}]}),
            Value::Null,
        ),
        delta(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"value\":\"Ada\"}"}}]}),
            Value::Null,
        ),
        delta(json!({}), json!("tool_calls")),
        json!({"id": "c1", "choices": [], "usage": {"prompt_tokens": 1000, "completion_tokens": 40,
            "total_tokens": 1040, "prompt_tokens_details": {"cached_tokens": 800, "cache_write_tokens": 100}}}),
    ])
}

async fn server_with(resp: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(resp)
        .mount(&server)
        .await;
    server
}

async fn sent_body(server: &MockServer) -> Value {
    serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap()
}

#[tokio::test]
async fn streams_text_and_assembles_interleaved_tool_call_fragments() {
    let server = server_with(two_tool_calls()).await;
    let llm = OpenAiCompat::openrouter("or-key").with_base_url(server.uri());
    let req = ChatRequest::new("anthropic/claude-sonnet-5-5", vec![Message::user("apply")]);

    let events: Vec<StreamEvent> = llm
        .stream(&req)
        .await
        .unwrap()
        .map(|e| e.unwrap())
        .collect()
        .await;

    assert_eq!(events[0], StreamEvent::Text("Filling ".into()));
    assert_eq!(events[1], StreamEvent::Text("form.".into()));
    let StreamEvent::Done(resp) = &events[2] else {
        panic!("no Done: {events:?}")
    };
    assert_eq!(resp.stop, StopReason::ToolUse);
    assert_eq!(
        resp.content,
        vec![
            Part::Text("Filling form.".into()),
            Part::ToolCall(ToolCall {
                id: "call_a".into(),
                name: "fill".into(),
                arguments: json!({"ref": "e1", "value": "Ada"}),
                signature: None,
            }),
            Part::ToolCall(ToolCall {
                id: "call_b".into(),
                name: "click".into(),
                arguments: json!({"ref": "e9"}),
                signature: None,
            }),
        ]
    );
    // prompt_tokens includes cached reads and writes; Usage keeps them apart.
    assert_eq!(
        resp.usage,
        Usage {
            input_tokens: 100,
            output_tokens: 40,
            cache_read_tokens: 800,
            cache_write_tokens: 100
        }
    );
    assert!(resp.usage.cost("anthropic/claude-sonnet-5-5").is_some());

    let auth = server.received_requests().await.unwrap()[0]
        .headers
        .get("authorization")
        .cloned();
    assert_eq!(auth.unwrap().to_str().unwrap(), "Bearer or-key");
}

#[tokio::test]
async fn openai_request_maps_system_tools_images_and_tool_results() {
    let server = server_with(two_tool_calls()).await;
    let llm = OpenAiCompat::openai("sk-oa").with_base_url(server.uri());
    let mut req = ChatRequest::new(
        "gpt-6.2-sol",
        vec![
            Message {
                role: Role::User,
                content: vec![
                    Part::Text("what is on screen?".into()),
                    Part::Image {
                        media_type: "image/png".into(),
                        data: "iVBOR".into(),
                    },
                ],
            },
            Message::assistant(vec![
                Part::Thinking {
                    text: String::new(),
                    signature: "anthropic-only".into(),
                },
                Part::ToolCall(ToolCall {
                    id: "call_a".into(),
                    name: "click".into(),
                    arguments: json!({"ref": "e9"}),
                    signature: None,
                }),
            ]),
            Message {
                role: Role::User,
                content: vec![
                    Part::ToolResult {
                        call_id: "call_a".into(),
                        name: "click".into(),
                        content: "ok".into(),
                        is_error: false,
                    },
                    Part::Text("continue".into()),
                ],
            },
        ],
    );
    req.system = Some("You drive a browser.".into());
    req.tools = vec![ToolSpec {
        name: "click".into(),
        description: "Click".into(),
        parameters: json!({"type": "object", "properties": {"ref": {"type": "string"}}}),
    }];
    llm.chat(&req).await.unwrap();

    let body = sent_body(&server).await;
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"], json!({"include_usage": true}));
    assert_eq!(body["max_completion_tokens"], 16_000);
    assert!(body.get("max_tokens").is_none());
    assert_eq!(
        body["tools"],
        json!([{"type": "function", "function": {"name": "click", "description": "Click",
            "parameters": {"type": "object", "properties": {"ref": {"type": "string"}}}}}])
    );
    assert_eq!(
        body["messages"],
        json!([
            {"role": "system", "content": "You drive a browser."},
            {"role": "user", "content": [
                {"type": "text", "text": "what is on screen?"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBOR"}},
            ]},
            {"role": "assistant", "content": null, "tool_calls": [
                {"id": "call_a", "type": "function", "function": {"name": "click", "arguments": "{\"ref\":\"e9\"}"}},
            ]},
            {"role": "tool", "tool_call_id": "call_a", "content": "ok"},
            {"role": "user", "content": [{"type": "text", "text": "continue"}]},
        ])
    );
}

#[tokio::test]
async fn ollama_sends_no_auth_uses_max_tokens_and_infers_tool_use() {
    // Ollama reports finish_reason "stop" even when it returned tool calls.
    let server = server_with(sse(&[
        delta(
            json!({"role": "assistant", "content": "", "tool_calls": [{"index": 0, "id": "call_x",
            "type": "function", "function": {"name": "scroll", "arguments": "{\"dy\":400}"}}]}),
            Value::Null,
        ),
        delta(json!({}), json!("stop")),
    ]))
    .await;
    let llm = OpenAiCompat::ollama().with_base_url(server.uri());
    let resp = llm
        .chat(&ChatRequest::new("qwen3", vec![Message::user("scroll")]))
        .await
        .unwrap();

    assert_eq!(resp.stop, StopReason::ToolUse);
    assert_eq!(
        resp.tool_calls().next().map(|c| c.arguments.clone()),
        Some(json!({"dy": 400}))
    );
    assert_eq!(resp.usage, Usage::default());
    assert_eq!(resp.usage.cost("qwen3"), None);

    let req = &server.received_requests().await.unwrap()[0];
    assert!(req.headers.get("authorization").is_none());
    let body: Value = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(body["max_tokens"], 16_000);
}

#[tokio::test]
async fn error_chunk_with_http_code_is_a_retryable_api_error() {
    let server = server_with(sse(&[
        delta(json!({"content": "Hi"}), Value::Null),
        json!({"error": {"message": "upstream overloaded", "code": 502}}),
    ]))
    .await;
    let llm = OpenAiCompat::openrouter("k").with_base_url(server.uri());
    let err = llm
        .chat(&ChatRequest::new("x", vec![Message::user("hi")]))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, LlmError::Api { status: 502, body } if body.contains("upstream overloaded")),
        "{err}"
    );
    assert!(err.is_retryable());
}

#[tokio::test]
async fn length_cut_mid_tool_arguments_is_max_tokens_without_the_call() {
    let server = server_with(sse(&[
        delta(
            json!({"tool_calls": [{"index": 0, "id": "call_a", "type": "function",
            "function": {"name": "fill", "arguments": "{\"value\":\"Dear"}}]}),
            Value::Null,
        ),
        delta(json!({}), json!("length")),
    ]))
    .await;
    let llm = OpenAiCompat::openai("k").with_base_url(server.uri());
    let resp = llm
        .chat(&ChatRequest::new("gpt-6.2-sol", vec![Message::user("hi")]))
        .await
        .unwrap();
    assert_eq!(resp.stop, StopReason::MaxTokens);
    assert_eq!(resp.tool_calls().count(), 0);
}

#[tokio::test]
async fn assistant_message_with_nothing_to_send_is_omitted() {
    let server = server_with(two_tool_calls()).await;
    let llm = OpenAiCompat::openai("k").with_base_url(server.uri());
    let req = ChatRequest::new(
        "gpt-6.2-sol",
        vec![
            Message::user("hi"),
            Message::assistant(vec![Part::Thinking {
                text: String::new(),
                signature: "s".into(),
            }]),
            Message::user("again"),
        ],
    );
    llm.chat(&req).await.unwrap();
    let body = sent_body(&server).await;
    assert_eq!(body["messages"].as_array().map(Vec::len), Some(2), "{body}");
}

#[tokio::test]
async fn http_401_is_not_retryable() {
    let server = server_with(
        ResponseTemplate::new(401).set_body_string("{\"error\":{\"message\":\"bad key\"}}"),
    )
    .await;
    let llm = OpenAiCompat::openai("bad").with_base_url(server.uri());
    let err = llm
        .chat(&ChatRequest::new("gpt-6.2-sol", vec![Message::user("hi")]))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, LlmError::Api { status: 401, body } if body.contains("bad key")),
        "{err}"
    );
    assert!(!err.is_retryable());
}

#[tokio::test]
async fn tool_call_index_that_skips_ahead_is_a_stream_error() {
    // A hostile or buggy endpoint must not make us allocate `index` slots.
    let server = server_with(sse(&[
        delta(
            json!({"tool_calls": [{"index": 1_000_000_000_000_u64, "id": "call_a",
            "type": "function", "function": {"name": "fill", "arguments": "{}"}}]}),
            Value::Null,
        ),
        delta(json!({}), json!("tool_calls")),
    ]))
    .await;
    let llm = OpenAiCompat::openai("k").with_base_url(server.uri());
    let err = llm
        .chat(&ChatRequest::new("gpt-6.2-sol", vec![Message::user("hi")]))
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Stream(_)), "{err}");
}
