use bagent_llm::{
    Anthropic, ChatRequest, LlmError, LlmProvider, Message, Part, StopReason, StreamEvent,
    ToolCall, ToolSpec, Usage,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn sse(events: &[(&str, Value)]) -> ResponseTemplate {
    let body: String = events
        .iter()
        .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
        .collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

fn tool_use_stream() -> ResponseTemplate {
    sse(&[
        (
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_1", "role": "assistant",
            "content": [], "usage": {"input_tokens": 12, "cache_creation_input_tokens": 3000,
            "cache_read_input_tokens": 9000, "output_tokens": 1}}}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "signature_delta", "signature": "sig-abc"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        ("ping", json!({"type": "ping"})),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 1,
            "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 1,
            "delta": {"type": "text_delta", "text": "Clicking "}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 1,
            "delta": {"type": "text_delta", "text": "Apply."}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 1}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 2,
            "content_block": {"type": "tool_use", "id": "toolu_1", "name": "click", "input": {}}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 2,
            "delta": {"type": "input_json_delta", "partial_json": "{\"ref\": \"e"}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 2,
            "delta": {"type": "input_json_delta", "partial_json": "12\"}"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 2}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
            "usage": {"output_tokens": 57}}),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ])
}

fn click_tool() -> ToolSpec {
    ToolSpec {
        name: "click".into(),
        description: "Click an element by ref".into(),
        parameters: json!({"type": "object", "properties": {"ref": {"type": "string"}}, "required": ["ref"]}),
    }
}

async fn server_with(resp: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", "sk-test"))
        .and(header("anthropic-version", "2023-06-01"))
        .respond_with(resp)
        .mount(&server)
        .await;
    server
}

fn sent_body(req: &Request) -> Value {
    serde_json::from_slice(&req.body).unwrap()
}

#[tokio::test]
async fn streams_text_and_collects_tool_call_thinking_and_cache_usage() {
    let server = server_with(tool_use_stream()).await;
    let llm = Anthropic::new("sk-test").with_base_url(server.uri());
    let mut req = ChatRequest::new("claude-opus-5-5", vec![Message::user("apply to the job")]);
    req.tools = vec![click_tool()];

    let events: Vec<StreamEvent> = llm
        .stream(&req)
        .await
        .unwrap()
        .map(|e| e.unwrap())
        .collect()
        .await;

    assert_eq!(events[0], StreamEvent::Text("Clicking ".into()));
    assert_eq!(events[1], StreamEvent::Text("Apply.".into()));
    let StreamEvent::Done(resp) = &events[2] else {
        panic!("no Done: {events:?}")
    };
    assert_eq!(resp.stop, StopReason::ToolUse);
    assert_eq!(
        resp.content,
        vec![
            Part::Thinking {
                text: String::new(),
                signature: "sig-abc".into()
            },
            Part::Text("Clicking Apply.".into()),
            Part::ToolCall(ToolCall {
                id: "toolu_1".into(),
                name: "click".into(),
                arguments: json!({"ref": "e12"}),
                signature: None,
            }),
        ]
    );
    assert_eq!(
        resp.usage,
        Usage {
            input_tokens: 12,
            output_tokens: 57,
            cache_read_tokens: 9000,
            cache_write_tokens: 3000
        }
    );
    // 12*4 + 57*20 + 9000*0.2 + 3000*5 = 17_988 per million.
    let cost = resp.usage.cost("claude-opus-5-5").unwrap();
    assert!((cost - 0.017_988).abs() < 1e-9, "{cost}");
}

#[tokio::test]
async fn request_marks_cache_breakpoints_and_round_trips_tool_results() {
    let server = server_with(tool_use_stream()).await;
    let llm = Anthropic::new("sk-test").with_base_url(server.uri());
    let mut req = ChatRequest::new(
        "claude-opus-5-5",
        vec![
            Message::user("apply"),
            Message::assistant(vec![
                Part::Thinking {
                    text: String::new(),
                    signature: "sig-abc".into(),
                },
                Part::ToolCall(ToolCall {
                    id: "toolu_1".into(),
                    name: "click".into(),
                    arguments: json!({"ref": "e12"}),
                    signature: None,
                }),
            ]),
            Message {
                role: bagent_llm::Role::User,
                content: vec![Part::ToolResult {
                    call_id: "toolu_1".into(),
                    name: "click".into(),
                    content: "navigated".into(),
                    is_error: false,
                }],
            },
        ],
    );
    req.system = Some("You drive a browser.".into());
    req.tools = vec![click_tool()];
    llm.chat(&req).await.unwrap();

    let body = sent_body(&server.received_requests().await.unwrap()[0]);
    let ephemeral = json!({"type": "ephemeral"});
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_tokens"], 16_000);
    assert_eq!(body["tools"][0]["input_schema"]["required"], json!(["ref"]));
    assert_eq!(body["tools"][0]["cache_control"], ephemeral);
    assert_eq!(body["system"][0]["text"], "You drive a browser.");
    assert_eq!(body["system"][0]["cache_control"], ephemeral);
    assert_eq!(
        body["messages"][1]["content"],
        json!([
            {"type": "thinking", "thinking": "", "signature": "sig-abc"},
            {"type": "tool_use", "id": "toolu_1", "name": "click", "input": {"ref": "e12"}},
        ])
    );
    assert_eq!(
        body["messages"][2]["content"],
        json!([{"type": "tool_result", "tool_use_id": "toolu_1", "content": "navigated",
                "is_error": false, "cache_control": {"type": "ephemeral"}}])
    );
}

#[tokio::test]
async fn cache_off_sends_no_breakpoints() {
    let server = server_with(tool_use_stream()).await;
    let llm = Anthropic::new("sk-test").with_base_url(server.uri());
    let mut req = ChatRequest::new("claude-haiku-5-5", vec![Message::user("hi")]);
    req.cache = false;
    req.system = Some("sys".into());
    llm.chat(&req).await.unwrap();

    let body = sent_body(&server.received_requests().await.unwrap()[0]);
    assert!(!body.to_string().contains("cache_control"), "{body}");
    assert!(body.get("tools").is_none());
}

#[tokio::test]
async fn http_error_maps_to_retryable_api_error() {
    let server = server_with(ResponseTemplate::new(529).set_body_json(
        json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
    ))
    .await;
    let llm = Anthropic::new("sk-test").with_base_url(server.uri());
    let err = llm
        .chat(&ChatRequest::new(
            "claude-opus-5-5",
            vec![Message::user("hi")],
        ))
        .await
        .unwrap_err();

    assert!(
        matches!(&err, LlmError::Api { status: 529, body } if body.contains("overloaded_error")),
        "{err}"
    );
    assert!(err.is_retryable());
}

#[tokio::test]
async fn overload_event_mid_stream_is_a_retryable_api_error() {
    let server = server_with(sse(&[
        ("message_start", json!({"type": "message_start", "message": {"usage": {"input_tokens": 1, "output_tokens": 0}}})),
        ("error", json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}})),
    ]))
    .await;
    let llm = Anthropic::new("sk-test").with_base_url(server.uri());
    let err = llm
        .chat(&ChatRequest::new(
            "claude-opus-5-5",
            vec![Message::user("hi")],
        ))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, LlmError::Api { status: 529, body } if body.contains("Overloaded")),
        "{err}"
    );
    assert!(err.is_retryable());
}

#[tokio::test]
async fn max_tokens_mid_tool_input_drops_the_partial_call() {
    let server = server_with(sse(&[
        ("message_start", json!({"type": "message_start", "message": {"usage": {"input_tokens": 1, "output_tokens": 0}}})),
        ("content_block_start", json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "tool_use", "id": "toolu_1", "name": "fill", "input": {}}})),
        ("content_block_delta", json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": "{\"value\": \"Dear hiring"}})),
        ("message_delta", json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"},
            "usage": {"output_tokens": 16000}})),
    ]))
    .await;
    let llm = Anthropic::new("sk-test").with_base_url(server.uri());
    let resp = llm
        .chat(&ChatRequest::new(
            "claude-opus-5-5",
            vec![Message::user("hi")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.stop, StopReason::MaxTokens);
    assert_eq!(resp.tool_calls().count(), 0);
}

#[tokio::test]
async fn cache_breakpoint_skips_thinking_and_empty_messages_are_dropped() {
    let server = server_with(tool_use_stream()).await;
    let llm = Anthropic::new("sk-test").with_base_url(server.uri());
    let req = ChatRequest::new(
        "claude-opus-5-5",
        vec![
            Message::user("hi"),
            Message::assistant(vec![Part::Text(String::new())]),
            Message::assistant(vec![
                Part::Text("draft".into()),
                Part::Thinking {
                    text: String::new(),
                    signature: "s".into(),
                },
            ]),
        ],
    );
    llm.chat(&req).await.unwrap();

    let body = sent_body(&server.received_requests().await.unwrap()[0]);
    assert_eq!(body["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        body["messages"][1]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert!(
        body["messages"][1]["content"][1]
            .get("cache_control")
            .is_none()
    );
}

#[tokio::test]
async fn truncated_stream_without_stop_reason_is_an_error() {
    let server = server_with(sse(&[(
        "message_start",
        json!({"type": "message_start", "message": {"usage": {"input_tokens": 1, "output_tokens": 0}}}),
    )]))
    .await;
    let llm = Anthropic::new("sk-test").with_base_url(server.uri());
    let err = llm
        .chat(&ChatRequest::new(
            "claude-opus-5-5",
            vec![Message::user("hi")],
        ))
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Stream(_)), "{err}");
}
