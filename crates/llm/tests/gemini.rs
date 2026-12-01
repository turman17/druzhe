use bagent_llm::{
    ChatRequest, Gemini, LlmError, LlmProvider, Message, Part, Role, StopReason, StreamEvent,
    ToolCall, ToolSpec, Usage,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sse(chunks: &[Value]) -> ResponseTemplate {
    let body: String = chunks
        .iter()
        .map(|c| format!("data: {c}\r\n\r\n"))
        .collect();
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

fn parts(parts: Value) -> Value {
    json!({"candidates": [{"content": {"role": "model", "parts": parts}, "index": 0}]})
}

async fn server_with(model: &str, resp: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/v1beta/models/{model}:streamGenerateContent"
        )))
        .and(query_param("alt", "sse"))
        .and(header("x-goog-api-key", "g-key"))
        .respond_with(resp)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn streams_text_and_function_calls_with_signatures_and_cached_usage() {
    let mut last =
        parts(json!([{"functionCall": {"name": "fill", "args": {"ref": "e4", "value": "Ada"}}}]));
    last["candidates"][0]["finishReason"] = json!("STOP");
    last["usageMetadata"] = json!({"promptTokenCount": 1200, "cachedContentTokenCount": 1000,
        "candidatesTokenCount": 30, "thoughtsTokenCount": 20, "totalTokenCount": 1250});
    let server = server_with(
        "gemini-4-neon",
        sse(&[
            parts(json!([{"text": "Filling "}])),
            parts(json!([{"text": "the form."},
                {"functionCall": {"id": "fc_1", "name": "click", "args": {"ref": "e3"}}, "thoughtSignature": "sigG"}])),
            last,
        ]),
    )
    .await;
    let llm = Gemini::new("g-key").with_base_url(server.uri());
    let req = ChatRequest::new("gemini-4-neon", vec![Message::user("apply")]);

    let events: Vec<StreamEvent> = llm
        .stream(&req)
        .await
        .unwrap()
        .map(|e| e.unwrap())
        .collect()
        .await;

    assert_eq!(events[0], StreamEvent::Text("Filling ".into()));
    assert_eq!(events[1], StreamEvent::Text("the form.".into()));
    let StreamEvent::Done(resp) = &events[2] else {
        panic!("no Done: {events:?}")
    };
    assert_eq!(resp.stop, StopReason::ToolUse);
    assert_eq!(
        resp.content,
        vec![
            Part::Text("Filling the form.".into()),
            Part::ToolCall(ToolCall {
                id: "fc_1".into(),
                name: "click".into(),
                arguments: json!({"ref": "e3"}),
                signature: Some("sigG".into()),
            }),
            Part::ToolCall(ToolCall {
                id: "call_1".into(),
                name: "fill".into(),
                arguments: json!({"ref": "e4", "value": "Ada"}),
                signature: None,
            }),
        ]
    );
    // Thinking tokens bill as output; cached tokens are part of promptTokenCount.
    assert_eq!(
        resp.usage,
        Usage {
            input_tokens: 200,
            output_tokens: 50,
            cache_read_tokens: 1000,
            cache_write_tokens: 0
        }
    );
}

#[tokio::test]
async fn request_maps_roles_tools_images_and_function_responses() {
    let mut done = parts(json!([{"text": "ok"}]));
    done["candidates"][0]["finishReason"] = json!("STOP");
    let server = server_with("gemini-3.8-flash", sse(&[done])).await;
    let llm = Gemini::new("g-key").with_base_url(server.uri());
    let mut req = ChatRequest::new(
        "gemini-3.8-flash",
        vec![
            Message {
                role: Role::User,
                content: vec![
                    Part::Text("look".into()),
                    Part::Image {
                        media_type: "image/png".into(),
                        data: "iVBOR".into(),
                    },
                ],
            },
            Message::assistant(vec![Part::ToolCall(ToolCall {
                id: "fc_1".into(),
                name: "click".into(),
                arguments: json!({"ref": "e3"}),
                signature: Some("sigG".into()),
            })]),
            Message {
                role: Role::User,
                content: vec![Part::ToolResult {
                    call_id: "fc_1".into(),
                    name: "click".into(),
                    content: "element detached".into(),
                    is_error: true,
                }],
            },
        ],
    );
    req.system = Some("You drive a browser.".into());
    req.max_tokens = 2048;
    req.tools = vec![ToolSpec {
        name: "click".into(),
        description: "Click".into(),
        parameters: json!({"type": "object", "properties": {"ref": {"type": "string"}}, "additionalProperties": false}),
    }];
    let resp = llm.chat(&req).await.unwrap();
    assert_eq!(resp.text(), "ok");
    assert_eq!(resp.stop, StopReason::EndTurn);

    let body: Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(
        body["systemInstruction"],
        json!({"parts": [{"text": "You drive a browser."}]})
    );
    assert_eq!(body["generationConfig"], json!({"maxOutputTokens": 2048}));
    assert_eq!(
        body["tools"],
        json!([{"functionDeclarations": [{"name": "click", "description": "Click",
            "parametersJsonSchema": {"type": "object", "properties": {"ref": {"type": "string"}},
                                     "additionalProperties": false}}]}])
    );
    assert_eq!(
        body["contents"],
        json!([
            {"role": "user", "parts": [{"text": "look"}, {"inlineData": {"mimeType": "image/png", "data": "iVBOR"}}]},
            {"role": "model", "parts": [{"functionCall": {"id": "fc_1", "name": "click", "args": {"ref": "e3"}},
                                         "thoughtSignature": "sigG"}]},
            {"role": "user", "parts": [{"functionResponse": {"id": "fc_1", "name": "click",
                                         "response": {"error": "element detached"}}}]},
        ])
    );
}

#[tokio::test]
async fn safety_block_is_a_refusal() {
    let server = server_with(
        "gemini-4-neon",
        sse(&[
            json!({"candidates": [{"finishReason": "SAFETY", "index": 0}],
                     "usageMetadata": {"promptTokenCount": 10, "totalTokenCount": 10}}),
        ]),
    )
    .await;
    let llm = Gemini::new("g-key").with_base_url(server.uri());
    let resp = llm
        .chat(&ChatRequest::new("gemini-4-neon", vec![Message::user("x")]))
        .await
        .unwrap();
    assert_eq!(resp.stop, StopReason::Refusal);
    assert_eq!(resp.usage.input_tokens, 10);
}

#[tokio::test]
async fn http_429_is_retryable() {
    let server = server_with(
        "gemini-4-neon",
        ResponseTemplate::new(429).set_body_string("RESOURCE_EXHAUSTED"),
    )
    .await;
    let llm = Gemini::new("g-key").with_base_url(server.uri());
    let err = llm
        .chat(&ChatRequest::new("gemini-4-neon", vec![Message::user("x")]))
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Api { status: 429, .. }), "{err}");
    assert!(err.is_retryable());
}
