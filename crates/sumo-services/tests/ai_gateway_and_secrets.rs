use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde_json::{json, Value};
use sumo_core::analyzer::{AiApiProtocol, AiThinkingDepth};
use sumo_services::ai_gateway::{
    build_completion_endpoint, build_models_endpoint, build_thinking_request_body,
    fetch_gateway_models, parse_sse_delta_chunk, run_streaming_completion, split_inline_think_tags,
    test_gateway_connection, validate_ai_endpoint_url, AiCancelHandle, AiGatewayError,
    AiGatewayRequest, AiStreamEvent, SseDelta,
};
use sumo_services::secrets::{mask_api_key, SecretBackendKind, SecretError, SecretStore};
use tokio::net::TcpListener;
use tokio::sync::Notify;

#[test]
fn test_validate_ai_endpoint_url_whitelist() {
    let valid_cases = [
        ("https://api.deepseek.com/v1", "https://api.deepseek.com/v1"),
        (
            "https://api.deepseek.com/v1/",
            "https://api.deepseek.com/v1",
        ),
        ("http://127.0.0.1:11434/v1", "http://127.0.0.1:11434/v1"),
        ("http://localhost:11434/v1", "http://localhost:11434/v1"),
        (
            "http://192.168.1.50:11434/v1",
            "http://192.168.1.50:11434/v1",
        ),
        ("http://10.0.0.5:8080/v1", "http://10.0.0.5:8080/v1"),
        ("http://172.16.0.2:8080/v1", "http://172.16.0.2:8080/v1"),
        ("http://172.31.255.2:8080/v1", "http://172.31.255.2:8080/v1"),
        ("http://[::1]:11434/v1", "http://[::1]:11434/v1"),
    ];

    for (raw, expected) in valid_cases {
        let got = validate_ai_endpoint_url(raw).expect("URL should be allowed");
        assert_eq!(got, expected, "unexpected normalized URL for {raw}");
    }

    let invalid_cases = [
        "http://api.openai.com/v1",
        "http://172.32.0.1/v1",
        "http://172.15.0.1/v1",
        "ftp://example.com",
        "",
        "   ",
        "not-a-valid-url",
    ];

    for raw in invalid_cases {
        let err = validate_ai_endpoint_url(raw).expect_err("URL should be rejected");
        assert!(
            matches!(err, AiGatewayError::InvalidEndpoint(_)),
            "expected InvalidEndpoint for {raw}, got {err:?}"
        );
    }

    assert_eq!(
        build_completion_endpoint(AiApiProtocol::OpenaiCompat, "https://api.deepseek.com/v1/"),
        "https://api.deepseek.com/v1/chat/completions"
    );
    assert_eq!(
        build_completion_endpoint(
            AiApiProtocol::OpenaiCompat,
            "https://api.deepseek.com/v1/chat/completions"
        ),
        "https://api.deepseek.com/v1/chat/completions"
    );
    assert_eq!(
        build_completion_endpoint(AiApiProtocol::Anthropic, "https://api.anthropic.com/v1"),
        "https://api.anthropic.com/v1/messages"
    );
    assert_eq!(
        build_completion_endpoint(AiApiProtocol::Ollama, "http://127.0.0.1:11434/v1"),
        "http://127.0.0.1:11434/v1/chat/completions"
    );
    assert_eq!(
        build_models_endpoint(
            AiApiProtocol::OpenaiCompat,
            "https://api.deepseek.com/v1/chat/completions"
        ),
        "https://api.deepseek.com/v1/models"
    );
    assert_eq!(
        build_models_endpoint(
            AiApiProtocol::Anthropic,
            "https://api.anthropic.com/v1/messages"
        ),
        "https://api.anthropic.com/v1/models"
    );
}

#[test]
fn test_parse_sse_deltas_across_three_protocols_and_inline_think() {
    // OpenAI-compatible reasoning_content + content + finish_reason + [DONE]
    assert_eq!(
        parse_sse_delta_chunk(
            AiApiProtocol::OpenaiCompat,
            r#"{"choices":[{"delta":{"reasoning_content":"先检查Cross"},"finish_reason":null}]}"#,
        ),
        SseDelta {
            delta_text: None,
            delta_reasoning: Some("先检查Cross".to_string()),
            done: false,
        }
    );
    assert_eq!(
        parse_sse_delta_chunk(
            AiApiProtocol::OpenaiCompat,
            r#"{"choices":[{"delta":{"content":"建议加强前两层预判"},"finish_reason":null}]}"#,
        ),
        SseDelta {
            delta_text: Some("建议加强前两层预判".to_string()),
            delta_reasoning: None,
            done: false,
        }
    );
    assert_eq!(
        parse_sse_delta_chunk(
            AiApiProtocol::OpenaiCompat,
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ),
        SseDelta {
            delta_text: None,
            delta_reasoning: None,
            done: true,
        }
    );
    assert_eq!(
        parse_sse_delta_chunk(AiApiProtocol::OpenaiCompat, "[DONE]"),
        SseDelta {
            delta_text: None,
            delta_reasoning: None,
            done: true,
        }
    );

    // Anthropic content_block_delta (thinking_delta / text_delta) & message_stop
    assert_eq!(
        parse_sse_delta_chunk(
            AiApiProtocol::Anthropic,
            r#"{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"分析停顿点"}}"#,
        ),
        SseDelta {
            delta_text: None,
            delta_reasoning: Some("分析停顿点".to_string()),
            done: false,
        }
    );
    assert_eq!(
        parse_sse_delta_chunk(
            AiApiProtocol::Anthropic,
            r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"F2L占比偏高"}}"#,
        ),
        SseDelta {
            delta_text: Some("F2L占比偏高".to_string()),
            delta_reasoning: None,
            done: false,
        }
    );
    assert_eq!(
        parse_sse_delta_chunk(AiApiProtocol::Anthropic, r#"{"type":"message_stop"}"#),
        SseDelta {
            delta_text: None,
            delta_reasoning: None,
            done: true,
        }
    );

    // Ollama NDJSON & [DONE]
    assert_eq!(
        parse_sse_delta_chunk(
            AiApiProtocol::Ollama,
            r#"{"message":{"content":"可合并同面","thinking":"观察U2回退"},"done":false}"#,
        ),
        SseDelta {
            delta_text: Some("可合并同面".to_string()),
            delta_reasoning: Some("观察U2回退".to_string()),
            done: false,
        }
    );
    assert_eq!(
        parse_sse_delta_chunk(AiApiProtocol::Ollama, r#"{"done":true}"#),
        SseDelta {
            delta_text: None,
            delta_reasoning: None,
            done: true,
        }
    );
    assert_eq!(
        parse_sse_delta_chunk(AiApiProtocol::Ollama, "[DONE]"),
        SseDelta {
            delta_text: None,
            delta_reasoning: None,
            done: true,
        }
    );

    // Inline <think>...</think> extraction
    let (content, reasoning) = split_inline_think_tags(
        "  <think>\n第一步计算Cross步数\n第二步计算F2L停顿\n</think>\n\n最终复盘建议  ",
    );
    assert_eq!(content, "最终复盘建议");
    assert_eq!(
        reasoning.as_deref(),
        Some("第一步计算Cross步数\n第二步计算F2L停顿")
    );

    let (clean_only, empty_reason) = split_inline_think_tags("<think>   </think>无思考过程");
    assert_eq!(clean_only, "无思考过程");
    assert_eq!(empty_reason, None);

    // Request body generation across protocols & thinking depths
    let openai_body = build_thinking_request_body(
        AiApiProtocol::OpenaiCompat,
        "deepseek-reasoner",
        "sys",
        "usr",
        AiThinkingDepth::High,
        900,
        true,
        true,
    );
    assert_eq!(openai_body["reasoning_effort"], "high");
    assert_eq!(openai_body["max_tokens"], 3800);
    assert_eq!(openai_body["stream"], true);
    assert!(openai_body.get("temperature").is_none());

    let openai_downgraded = build_thinking_request_body(
        AiApiProtocol::OpenaiCompat,
        "deepseek-chat",
        "sys",
        "usr",
        AiThinkingDepth::High,
        900,
        false,
        false,
    );
    assert!(openai_downgraded.get("reasoning_effort").is_none());
    assert_eq!(openai_downgraded["temperature"], 0.25);
    assert_eq!(openai_downgraded["max_tokens"], 900);

    let anthropic_body = build_thinking_request_body(
        AiApiProtocol::Anthropic,
        "claude-sonnet",
        "sys",
        "usr",
        AiThinkingDepth::Medium,
        900,
        true,
        true,
    );
    assert_eq!(anthropic_body["thinking"]["type"], "enabled");
    assert_eq!(anthropic_body["thinking"]["budget_tokens"], 4096);
    assert_eq!(anthropic_body["max_tokens"], 4096 + 1200);

    let ollama_body = build_thinking_request_body(
        AiApiProtocol::Ollama,
        "qwen3:8b",
        "sys",
        "usr",
        AiThinkingDepth::Low,
        900,
        true,
        true,
    );
    assert_eq!(ollama_body["think"], true);
    assert_eq!(ollama_body["max_tokens"], 1600);
}

#[derive(Default)]
struct MockGatewayState {
    retry_attempts: AtomicUsize,
    stall_release: Notify,
}

fn build_sse_response(content_type: &'static str, body: Body) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", content_type)
        .body(body)
        .unwrap_or_else(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response())
}

async fn mock_chat_completions(
    State(state): State<Arc<MockGatewayState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let model = body["model"].as_str().unwrap_or("");
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if model == "split-think-stream" {
        assert_eq!(auth, "Bearer test-gateway-token");
        // Intentionally split SSE `data:` lines, multi-byte UTF-8 chars, and `<think>` / `</think>` tags
        // across arbitrary byte boundaries.
        let full_sse = concat!(
            ": keep-alive comment\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"<thi\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"nk>思\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"考过程</thi\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"nk>正式魔方复盘\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        )
        .as_bytes()
        .to_vec();

        // Cut at byte boundaries that bisect both UTF-8 sequences and JSON lines.
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut offset = 0;
        let cut_sizes = [11, 17, 23, 19, 13, 29, 7, 31];
        let mut idx = 0;
        while offset < full_sse.len() {
            let step = cut_sizes[idx % cut_sizes.len()].min(full_sse.len() - offset);
            chunks.push(full_sse[offset..offset + step].to_vec());
            offset += step;
            idx += 1;
        }

        let byte_stream = stream::unfold(chunks.into_iter(), |mut iter| async move {
            let next = iter.next()?;
            tokio::time::sleep(Duration::from_millis(5)).await;
            Some((Ok::<Bytes, Infallible>(Bytes::from(next)), iter))
        });

        return build_sse_response(
            "text/event-stream; charset=utf-8",
            Body::from_stream(byte_stream),
        );
    }

    if model == "retry-400-fallback" {
        let attempt = state.retry_attempts.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            assert_eq!(body["reasoning_effort"], "medium");
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": {
                        "message": "Unsupported parameter: reasoning_effort is not supported by this model"
                    }
                })),
            )
                .into_response();
        }
        assert!(body.get("reasoning_effort").is_none());
        assert_eq!(body["temperature"], 0.25);
        if body["stream"].as_bool() == Some(true) {
            let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"降级重试成功\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            return build_sse_response("text/event-stream", Body::from(sse));
        }
        return (
            StatusCode::OK,
            Json(json!({
                "choices": [{ "message": { "content": "降级重试成功" } }]
            })),
        )
            .into_response();
    }

    if model == "cancel-mid-stream" {
        let state_ref = Arc::clone(&state);
        let byte_stream = stream::once(async move {
            Ok::<Bytes, Infallible>(Bytes::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"第一段\"},\"finish_reason\":null}]}\n\n",
            ))
        })
        .chain(stream::once(async move {
            tokio::select! {
                _ = state_ref.stall_release.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(15)) => {}
            }
            Ok::<Bytes, Infallible>(Bytes::from("data: [DONE]\n\n"))
        }));

        return build_sse_response("text/event-stream", Body::from_stream(byte_stream));
    }

    if model == "ollama-ndjson" {
        let ndjson = concat!(
            "{\"message\":{\"thinking\":\"先拆解Cross\"},\"done\":false}\n",
            "{\"message\":{\"content\":\"建议用\"},\"done\":false}\n",
            "{\"message\":{\"content\":\"\\\"choices\\\"少换手\"},\"done\":false}\n",
            "{\"done\":true}\n"
        );
        return build_sse_response("application/x-ndjson", Body::from(ndjson));
    }

    if model == "ping-ok" {
        return (
            StatusCode::OK,
            Json(json!({
                "choices": [{ "message": { "content": "OK" } }]
            })),
        )
            .into_response();
    }

    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "unknown model" })),
    )
        .into_response()
}

async fn mock_anthropic_messages(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let api_key = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let version = headers
        .get("anthropic-version")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(api_key, "anthropic-demo-key");
    assert_eq!(version, "2023-06-01");
    assert_eq!(body["thinking"]["type"], "enabled");
    let sse = concat!(
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Anthropic推理\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Anthropic结论\"}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    );
    build_sse_response("text/event-stream", Body::from(sse))
}

async fn mock_openai_models() -> impl IntoResponse {
    Json(json!({
        "data": [
            { "id": "z-reasoner", "display_name": "Z Reasoner", "owned_by": "deepseek" },
            { "id": "a-chat", "owned_by": "deepseek" },
            { "id": "z-reasoner", "owned_by": "duplicate" }
        ]
    }))
}

async fn mock_ollama_v1_models_404() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, "not found")
}

async fn mock_ollama_api_tags() -> impl IntoResponse {
    Json(json!({
        "models": [
            { "name": "qwen3:8b" },
            { "name": "deepseek-r1:7b" }
        ]
    }))
}

async fn spawn_mock_gateway() -> Result<(SocketAddr, Arc<MockGatewayState>), std::io::Error> {
    let state = Arc::new(MockGatewayState::default());
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_chat_completions))
        .route("/ollama/v1/chat/completions", post(mock_chat_completions))
        .route("/v1/messages", post(mock_anthropic_messages))
        .route("/v1/models", get(mock_openai_models))
        .route("/ollama/v1/models", get(mock_ollama_v1_models_404))
        .route("/api/tags", get(mock_ollama_api_tags))
        .with_state(Arc::clone(&state));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((addr, state))
}

use futures_util::StreamExt;

#[tokio::test]
async fn test_streaming_completion_split_tcp_chunks_400_retry_and_cancel() {
    let (addr, state) = spawn_mock_gateway().await.expect("spawn mock gateway");
    let base_url = format!("http://{addr}/v1");

    // 1. Split TCP chunks, split UTF-8, and cross-token <think>...</think>
    let (tx, rx) = async_channel::unbounded();
    let cancel = AiCancelHandle::new();
    let result = run_streaming_completion(
        AiGatewayRequest {
            protocol: AiApiProtocol::OpenaiCompat,
            base_url: base_url.clone(),
            model: "split-think-stream".to_string(),
            api_key: "test-gateway-token".to_string(),
            thinking_depth: AiThinkingDepth::Off,
            system_prompt: "sys".to_string(),
            user_prompt: "usr".to_string(),
            max_tokens: 900,
            timeout_ms: 10_000,
        },
        Some(tx),
        cancel,
    )
    .await
    .expect("split chunk streaming should succeed");

    assert_eq!(result.content, "正式魔方复盘");
    assert_eq!(result.reasoning_content.as_deref(), Some("思考过程"));
    assert_eq!(result.model, "split-think-stream");
    assert_eq!(result.protocol, AiApiProtocol::OpenaiCompat);

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    let mut reasoning_acc = String::new();
    let mut text_acc = String::new();
    let mut saw_done = 0usize;
    for ev in &events {
        match ev {
            AiStreamEvent::DeltaReasoning(s) => {
                assert!(!s.contains("<think>") && !s.contains("</think>"));
                reasoning_acc.push_str(s);
            }
            AiStreamEvent::DeltaText(s) => {
                assert!(!s.contains("<think>") && !s.contains("</think>"));
                text_acc.push_str(s);
            }
            AiStreamEvent::Done => saw_done += 1,
        }
    }
    assert_eq!(reasoning_acc, "思考过程");
    assert_eq!(text_acc, "正式魔方复盘");
    assert_eq!(saw_done, 1);

    // 2. HTTP 400 unsupported thinking parameter retry (streaming)
    let (retry_tx, retry_rx) = async_channel::unbounded();
    let retry_res = run_streaming_completion(
        AiGatewayRequest {
            protocol: AiApiProtocol::OpenaiCompat,
            base_url: base_url.clone(),
            model: "retry-400-fallback".to_string(),
            api_key: "test-gateway-token".to_string(),
            thinking_depth: AiThinkingDepth::Medium,
            system_prompt: "sys".to_string(),
            user_prompt: "usr".to_string(),
            max_tokens: 900,
            timeout_ms: 10_000,
        },
        Some(retry_tx),
        AiCancelHandle::new(),
    )
    .await
    .expect("400 retry fallback should succeed");
    assert_eq!(retry_res.content, "降级重试成功");
    assert_eq!(state.retry_attempts.load(Ordering::SeqCst), 2);
    let mut retry_events = Vec::new();
    while let Ok(ev) = retry_rx.try_recv() {
        retry_events.push(ev);
    }
    assert_eq!(
        retry_events,
        vec![
            AiStreamEvent::DeltaText("降级重试成功".to_string()),
            AiStreamEvent::Done,
        ]
    );

    // 3. Cancellation mid-stream via AiCancelHandle
    let (cancel_tx, cancel_rx) = async_channel::unbounded();
    let cancel_handle = AiCancelHandle::new();
    let cancel_trigger = cancel_handle.clone();
    let task = tokio::spawn(async move {
        run_streaming_completion(
            AiGatewayRequest {
                protocol: AiApiProtocol::OpenaiCompat,
                base_url,
                model: "cancel-mid-stream".to_string(),
                api_key: "test-gateway-token".to_string(),
                thinking_depth: AiThinkingDepth::Off,
                system_prompt: "sys".to_string(),
                user_prompt: "usr".to_string(),
                max_tokens: 900,
                timeout_ms: 15_000,
            },
            Some(cancel_tx),
            cancel_handle,
        )
        .await
    });

    let first_ev = tokio::time::timeout(Duration::from_secs(3), cancel_rx.recv())
        .await
        .expect("timed out waiting for first chunk")
        .expect("channel closed");
    assert_eq!(first_ev, AiStreamEvent::DeltaText("第一段".to_string()));
    cancel_trigger.cancel();
    assert!(cancel_trigger.is_cancelled());

    let cancel_result = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("cancelled completion should finish promptly")
        .expect("join should not panic");
    assert!(
        matches!(cancel_result, Err(AiGatewayError::Cancelled)),
        "expected Cancelled, got {cancel_result:?}"
    );
    state.stall_release.notify_waiters();

    // 4. fetch_gateway_models (/models & Ollama /api/tags fallback) + test_gateway_connection
    let openai_models = fetch_gateway_models(
        AiApiProtocol::OpenaiCompat,
        &format!("http://{addr}/v1"),
        "test-gateway-token",
    )
    .await
    .expect("fetch openai models");
    assert_eq!(openai_models.len(), 2);
    assert_eq!(openai_models[0].id, "a-chat");
    assert_eq!(openai_models[1].id, "z-reasoner");
    assert_eq!(openai_models[1].label.as_deref(), Some("Z Reasoner"));

    let ollama_models = fetch_gateway_models(
        AiApiProtocol::Ollama,
        &format!("http://{addr}/ollama/v1"),
        "",
    )
    .await
    .expect("fetch ollama models via /api/tags fallback");
    assert_eq!(ollama_models.len(), 2);
    assert_eq!(ollama_models[0].id, "deepseek-r1:7b");
    assert_eq!(ollama_models[1].id, "qwen3:8b");

    let (_latency_ms, preview) = test_gateway_connection(
        AiApiProtocol::OpenaiCompat,
        &format!("http://{addr}/v1"),
        "ping-ok",
        "test-gateway-token",
    )
    .await
    .expect("test gateway connection");
    assert_eq!(preview, "OK");

    // 5. Anthropic SSE & Ollama NDJSON end-to-end streaming verification
    let (anth_tx, anth_rx) = async_channel::unbounded();
    let anth_res = run_streaming_completion(
        AiGatewayRequest {
            protocol: AiApiProtocol::Anthropic,
            base_url: format!("http://{addr}/v1"),
            model: "claude-sonnet".to_string(),
            api_key: "anthropic-demo-key".to_string(),
            thinking_depth: AiThinkingDepth::Low,
            system_prompt: "sys".to_string(),
            user_prompt: "usr".to_string(),
            max_tokens: 900,
            timeout_ms: 10_000,
        },
        Some(anth_tx),
        AiCancelHandle::new(),
    )
    .await
    .expect("anthropic streaming should succeed");
    assert_eq!(anth_res.content, "Anthropic结论");
    assert_eq!(anth_res.reasoning_content.as_deref(), Some("Anthropic推理"));
    assert_eq!(
        anth_rx.try_recv().ok(),
        Some(AiStreamEvent::DeltaReasoning("Anthropic推理".to_string()))
    );

    let (ollama_tx, ollama_rx) = async_channel::unbounded();
    let ollama_res = run_streaming_completion(
        AiGatewayRequest {
            protocol: AiApiProtocol::Ollama,
            base_url: format!("http://{addr}/ollama/v1"),
            model: "ollama-ndjson".to_string(),
            api_key: String::new(),
            thinking_depth: AiThinkingDepth::Low,
            system_prompt: "sys".to_string(),
            user_prompt: "usr".to_string(),
            max_tokens: 900,
            timeout_ms: 10_000,
        },
        Some(ollama_tx),
        AiCancelHandle::new(),
    )
    .await
    .expect("ollama ndjson streaming should succeed");
    assert_eq!(ollama_res.content, "建议用\"choices\"少换手");
    assert_eq!(ollama_res.reasoning_content.as_deref(), Some("先拆解Cross"));
    assert_eq!(
        ollama_rx.try_recv().ok(),
        Some(AiStreamEvent::DeltaReasoning("先拆解Cross".to_string()))
    );
}

#[tokio::test]
async fn test_secret_store_local_fallback_permissions_and_masking() {
    assert_eq!(mask_api_key(""), "");
    assert_eq!(mask_api_key("short"), "••••••••");
    assert_eq!(mask_api_key("12345678"), "••••••••");
    assert_eq!(mask_api_key("demo-key-alpha-beta-9999"), "demo••••9999");

    let dir = tempfile::tempdir().expect("create tempdir");
    let fallback_path = dir.path().join("nested").join("ai_api_key.secret");
    let default_store = SecretStore::new(fallback_path.clone());
    assert_eq!(default_store.fallback_path(), fallback_path.as_path());
    let store = SecretStore::new_local_only(fallback_path.clone());

    let (initial_key, initial_backend) = store.load_api_key(false).await.expect("load when empty");
    assert_eq!(initial_key, None);
    assert_eq!(initial_backend, SecretBackendKind::Unavailable);

    let err = store
        .save_api_key("demo-key-alpha-beta-9999", false)
        .await
        .expect_err("must refuse fallback save when allow_local_fallback=false");
    assert!(matches!(err, SecretError::KeyringUnavailable(_)));
    assert!(!fallback_path.exists());

    let empty_err = store
        .save_api_key("   ", true)
        .await
        .expect_err("empty key must be rejected");
    assert!(matches!(empty_err, SecretError::EmptyKey));

    let backend = store
        .save_api_key("  demo-key-alpha-beta-9999  ", true)
        .await
        .expect("authorized fallback write must succeed");
    assert_eq!(backend, SecretBackendKind::LocalFileFallback);
    assert!(fallback_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&fallback_path)
            .expect("stat fallback file")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "fallback file mode must be 0o600");
    }

    let (disallowed_load, disallowed_backend) = store
        .load_api_key(false)
        .await
        .expect("load with fallback disabled");
    assert_eq!(disallowed_load, None);
    assert_eq!(disallowed_backend, SecretBackendKind::Unavailable);

    let (loaded, loaded_backend) = store
        .load_api_key(true)
        .await
        .expect("load with fallback enabled");
    assert_eq!(loaded.as_deref(), Some("demo-key-alpha-beta-9999"));
    assert_eq!(loaded_backend, SecretBackendKind::LocalFileFallback);

    store.delete_api_key().await.expect("delete fallback key");
    assert!(!fallback_path.exists());

    let (after_delete, after_backend) = store.load_api_key(true).await.expect("load after delete");
    assert_eq!(after_delete, None);
    assert_eq!(after_backend, SecretBackendKind::Unavailable);
}
