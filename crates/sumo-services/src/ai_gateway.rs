//! Multi-protocol streaming AI solve coach gateway (OpenAI-compat, Anthropic, Ollama).
//!
//! Uses `reqwest` with `rustls` (`ring` crypto provider, zero `cmake` / `openssl-sys`),
//! safe incremental byte-to-UTF-8 SSE line buffering, cross-token `<think>` extraction,
//! automatic HTTP 400 non-thinking downgrade retry, and `tokio::select!` cancellation.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sumo_core::analyzer::{AiApiProtocol, AiThinkingDepth};
use thiserror::Error;
use tokio::sync::Notify;
use url::{Host, Url};

const THINK_OPEN_TAG: &[u8] = b"<think>";
const THINK_CLOSE_TAG: &[u8] = b"</think>";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const MODELS_TIMEOUT: Duration = Duration::from_secs(15);

/// Errors emitted by the AI gateway client.
#[derive(Debug, Error)]
pub enum AiGatewayError {
    #[error("{0}")]
    InvalidEndpoint(String),
    #[error("{0}")]
    MissingModel(String),
    #[error("{0}")]
    MissingApiKey(String),
    #[error("已手动取消本次 AI 分析")]
    Cancelled,
    #[error("{0}")]
    Timeout(String),
    #[error("{0}")]
    AuthFailed(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    RateLimited(String),
    #[error("模型服务返回错误 ({status})：{message}")]
    HttpStatus { status: u16, message: String },
    #[error("{0}")]
    EmptyResponse(String),
    #[error("{0}")]
    Network(String),
    #[error("{0}")]
    Parse(String),
}

/// Model metadata fetched from `/models` or Ollama `/api/tags`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiModelInfo {
    pub id: String,
    pub label: Option<String>,
    pub owned_by: Option<String>,
}

/// Parsed delta from a single SSE `data:` payload or NDJSON line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseDelta {
    pub delta_text: Option<String>,
    pub delta_reasoning: Option<String>,
    pub done: bool,
}

/// Parameters for a streaming or non-streaming AI completion request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiGatewayRequest {
    pub protocol: AiApiProtocol,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub thinking_depth: AiThinkingDepth,
    pub system_prompt: String,
    pub user_prompt: String,
    pub max_tokens: u32,
    pub timeout_ms: u64,
}

/// Incremental streaming events pushed to the UI channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiStreamEvent {
    DeltaReasoning(String),
    DeltaText(String),
    Done,
}

/// Final completion payload returned once a request finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiCompletionResult {
    pub content: String,
    pub reasoning_content: Option<String>,
    pub latency_ms: u64,
    pub model: String,
    pub protocol: AiApiProtocol,
    pub thinking_depth: AiThinkingDepth,
}

/// Cooperative cancellation handle for in-flight AI gateway requests.
#[derive(Debug, Clone, Default)]
pub struct AiCancelHandle {
    inner: Arc<CancelInner>,
}

#[derive(Debug, Default)]
struct CancelInner {
    cancelled: AtomicBool,
    notify: Notify,
}

impl AiCancelHandle {
    /// Creates a new active cancellation handle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Signals cancellation to any active request watching this handle.
    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        self.inner.notify.notify_waiters();
    }

    /// Returns `true` once [`Self::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.inner.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
            if self.is_cancelled() {
                return;
            }
        }
    }
}

#[allow(deprecated)]
fn ensure_rustls_ring_provider() {
    // Host has no `cmake`, so the pure-Rust/assembly `ring` provider is intentionally pinned.
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, AiGatewayError> {
    ensure_rustls_ring_provider();
    reqwest::Client::builder()
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        .timeout(timeout)
        .build()
        .map_err(|err| AiGatewayError::Network(format!("初始化 HTTP 客户端失败：{err}")))
}

fn is_local_or_private_host(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(ip) => ip.is_loopback() || ip.is_private(),
        Host::Ipv6(ip) => ip.is_loopback() || ((ip.segments()[0] & 0xfe00) == 0xfc00),
    }
}

/// Validates and normalizes an AI endpoint Base URL.
///
/// Allows `https://` for remote gateways and `http://` only for loopback or
/// RFC 1918 private LAN addresses (`localhost`, `127.0.0.1`, `::1`, `10.*`,
/// `172.16–31.*`, `192.168.*`).
pub fn validate_ai_endpoint_url(raw_url: &str) -> Result<String, AiGatewayError> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AiGatewayError::InvalidEndpoint(
            "请填写模型接口 Base URL".to_string(),
        ));
    }

    let parsed = Url::parse(trimmed).map_err(|_| {
        AiGatewayError::InvalidEndpoint(
            "Base URL 格式无效，请填写以 https:// 或 http://127.0.0.1 开头的完整地址".to_string(),
        )
    })?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AiGatewayError::InvalidEndpoint(
            "Base URL 不允许内嵌用户名或密码".to_string(),
        ));
    }

    let Some(host) = parsed.host() else {
        return Err(AiGatewayError::InvalidEndpoint(
            "Base URL 缺少有效主机名".to_string(),
        ));
    };

    match parsed.scheme() {
        "https" => Ok(trimmed.to_string()),
        "http" if is_local_or_private_host(&host) => Ok(trimmed.to_string()),
        "http" => Err(AiGatewayError::InvalidEndpoint(
            "远程接口必须使用 HTTPS 协议（仅本机 / 局域网 Ollama 允许 HTTP）".to_string(),
        )),
        _ => Err(AiGatewayError::InvalidEndpoint(
            "Base URL 仅支持 https:// 或本地/局域网 http:// 协议".to_string(),
        )),
    }
}

/// Resolves the completion endpoint URL for the given protocol and base URL.
pub fn build_completion_endpoint(protocol: AiApiProtocol, base_url: &str) -> String {
    let clean = base_url.trim().trim_end_matches('/');
    match protocol {
        AiApiProtocol::Anthropic => {
            if clean.ends_with("/messages") {
                clean.to_string()
            } else {
                format!("{clean}/messages")
            }
        }
        AiApiProtocol::OpenaiCompat | AiApiProtocol::Ollama => {
            if clean.ends_with("/chat/completions") {
                clean.to_string()
            } else {
                format!("{clean}/chat/completions")
            }
        }
    }
}

/// Resolves the model-listing endpoint URL for the given protocol and base URL.
pub fn build_models_endpoint(_protocol: AiApiProtocol, base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let clean = trimmed
        .strip_suffix("/chat/completions")
        .or_else(|| trimmed.strip_suffix("/messages"))
        .unwrap_or(trimmed);
    if clean.ends_with("/models") {
        clean.to_string()
    } else {
        format!("{clean}/models")
    }
}

fn find_ascii_case_insensitive(haystack: &str, needle: &[u8]) -> Option<usize> {
    let bytes = haystack.as_bytes();
    if needle.is_empty() {
        return Some(0);
    }
    bytes
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

fn trailing_tag_prefix_len(s: &str, tag: &[u8]) -> usize {
    let bytes = s.as_bytes();
    let max_k = tag.len().saturating_sub(1).min(bytes.len());
    for k in (1..=max_k).rev() {
        let start = bytes.len() - k;
        if bytes[start..].eq_ignore_ascii_case(&tag[..k]) {
            return k;
        }
    }
    0
}

/// Extracts `<think>...</think>` blocks from a completed response string.
pub fn split_inline_think_tags(raw_text: &str) -> (String, Option<String>) {
    let mut content_out = String::with_capacity(raw_text.len());
    let mut reasoning_parts: Vec<&str> = Vec::new();
    let mut rest = raw_text;

    while let Some(open_idx) = find_ascii_case_insensitive(rest, THINK_OPEN_TAG) {
        content_out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + THINK_OPEN_TAG.len()..];
        if let Some(close_idx) = find_ascii_case_insensitive(after_open, THINK_CLOSE_TAG) {
            let reason_slice = after_open[..close_idx].trim();
            if !reason_slice.is_empty() {
                reasoning_parts.push(reason_slice);
            }
            rest = &after_open[close_idx + THINK_CLOSE_TAG.len()..];
        } else {
            // Unclosed `<think>`: keep remaining text intact to avoid silently dropping content.
            content_out.push_str(&rest[open_idx..]);
            rest = "";
            break;
        }
    }

    content_out.push_str(rest);
    let content = content_out.trim().to_string();
    let reasoning = if reasoning_parts.is_empty() {
        None
    } else {
        Some(reasoning_parts.join("\n\n"))
    };
    (content, reasoning)
}

fn parse_sse_delta_internal(protocol: AiApiProtocol, payload: &str) -> (SseDelta, bool) {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return (SseDelta::default(), false);
    }
    if trimmed == "[DONE]" {
        return (
            SseDelta {
                done: true,
                ..Default::default()
            },
            true,
        );
    }

    let Ok(json) = serde_json::from_str::<Value>(trimmed) else {
        return (SseDelta::default(), false);
    };

    if protocol == AiApiProtocol::Anthropic {
        if json.get("type").and_then(Value::as_str) == Some("message_stop") {
            return (
                SseDelta {
                    done: true,
                    ..Default::default()
                },
                true,
            );
        }
        if json.get("type").and_then(Value::as_str) == Some("content_block_delta") {
            if let Some(delta) = json.get("delta").and_then(Value::as_object) {
                let delta_type = delta.get("type").and_then(Value::as_str);
                if delta_type == Some("text_delta") {
                    let delta_text = delta
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    return (
                        SseDelta {
                            delta_text,
                            ..Default::default()
                        },
                        false,
                    );
                }
                if delta_type == Some("thinking_delta") {
                    let delta_reasoning = delta
                        .get("thinking")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    return (
                        SseDelta {
                            delta_reasoning,
                            ..Default::default()
                        },
                        false,
                    );
                }
            }
        }
        return (SseDelta::default(), false);
    }

    if let Some(choices) = json.get("choices").and_then(Value::as_array) {
        if let Some(first) = choices.first() {
            let delta = first.get("delta");
            let delta_text = delta
                .and_then(|d| d.get("content"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let delta_reasoning = delta
                .and_then(|d| {
                    d.get("reasoning_content")
                        .and_then(Value::as_str)
                        .or_else(|| d.get("reasoning").and_then(Value::as_str))
                })
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let done = first.get("finish_reason").is_some_and(|v| !v.is_null());
            return (
                SseDelta {
                    delta_text,
                    delta_reasoning,
                    done,
                },
                false,
            );
        }
    }

    if let Some(msg) = json.get("message").and_then(Value::as_object) {
        let done = json.get("done").and_then(Value::as_bool) == Some(true);
        return (
            SseDelta {
                delta_text: msg
                    .get("content")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                delta_reasoning: msg
                    .get("thinking")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                done,
            },
            done,
        );
    }

    let done = json.get("done").and_then(Value::as_bool) == Some(true);
    (
        SseDelta {
            done,
            ..Default::default()
        },
        done,
    )
}

/// Parses a single SSE `data:` JSON payload or Ollama NDJSON line into [`SseDelta`].
pub fn parse_sse_delta_chunk(protocol: AiApiProtocol, payload: &str) -> SseDelta {
    parse_sse_delta_internal(protocol, payload).0
}

/// Builds the JSON request body tailored for OpenAI-compat, Anthropic, or Ollama.
#[allow(clippy::too_many_arguments)]
pub fn build_thinking_request_body(
    protocol: AiApiProtocol,
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
    thinking_depth: AiThinkingDepth,
    max_tokens: u32,
    include_thinking_params: bool,
    stream: bool,
) -> Value {
    let depth = if include_thinking_params {
        thinking_depth
    } else {
        AiThinkingDepth::Off
    };

    if protocol == AiApiProtocol::Anthropic {
        if depth != AiThinkingDepth::Off {
            let budget = match depth {
                AiThinkingDepth::Low => 1024_u32,
                AiThinkingDepth::Medium => 4096_u32,
                AiThinkingDepth::High => 8192_u32,
                AiThinkingDepth::Off => 0,
            };
            let mut body = json!({
                "model": model,
                "max_tokens": budget + max_tokens.max(1200),
                "thinking": {
                    "type": "enabled",
                    "budget_tokens": budget
                },
                "system": system_prompt,
                "messages": [{ "role": "user", "content": user_prompt }]
            });
            if stream {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("stream".to_string(), Value::Bool(true));
                }
            }
            return body;
        }

        let mut body = json!({
            "model": model,
            "max_tokens": max_tokens,
            "temperature": 0.25,
            "system": system_prompt,
            "messages": [{ "role": "user", "content": user_prompt }]
        });
        if stream {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("stream".to_string(), Value::Bool(true));
            }
        }
        return body;
    }

    let effective_max_tokens = match depth {
        AiThinkingDepth::High => 3800,
        AiThinkingDepth::Medium => 2600,
        AiThinkingDepth::Low => 1600,
        AiThinkingDepth::Off => max_tokens,
    };

    let mut body = json!({
        "model": model,
        "max_tokens": effective_max_tokens,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt }
        ]
    });

    if let Some(obj) = body.as_object_mut() {
        if stream {
            obj.insert("stream".to_string(), Value::Bool(true));
        }
        if depth == AiThinkingDepth::Off {
            obj.insert("temperature".to_string(), json!(0.25));
        } else if protocol == AiApiProtocol::Ollama {
            obj.insert("think".to_string(), Value::Bool(true));
        } else {
            obj.insert(
                "reasoning_effort".to_string(),
                Value::String(depth.as_str().to_string()),
            );
        }
    }

    body
}

fn build_auth_headers(
    protocol: AiApiProtocol,
    api_key: &str,
    accept: Option<&str>,
) -> Result<HeaderMap, AiGatewayError> {
    let mut headers = HeaderMap::new();
    if let Some(acc) = accept {
        let val = HeaderValue::from_str(acc)
            .map_err(|err| AiGatewayError::Parse(format!("请求头无效：{err}")))?;
        headers.insert(ACCEPT, val);
    }

    let trimmed_key = api_key.trim();
    if protocol == AiApiProtocol::Anthropic {
        let key_val = HeaderValue::from_str(trimmed_key).map_err(|_| {
            AiGatewayError::InvalidEndpoint("API Key 包含非法请求头字符".to_string())
        })?;
        headers.insert(HeaderName::from_static("x-api-key"), key_val);
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static(ANTHROPIC_VERSION),
        );
    } else if !trimmed_key.is_empty() {
        let bearer = format!("Bearer {trimmed_key}");
        let auth_val = HeaderValue::from_str(&bearer).map_err(|_| {
            AiGatewayError::InvalidEndpoint("API Key 包含非法请求头字符".to_string())
        })?;
        headers.insert(AUTHORIZATION, auth_val);
    }
    Ok(headers)
}

fn map_reqwest_error(
    err: reqwest::Error,
    protocol: AiApiProtocol,
    is_models: bool,
) -> AiGatewayError {
    if err.is_timeout() {
        return if is_models {
            AiGatewayError::Timeout("拉取模型列表超时，请检查网络连接".to_string())
        } else {
            AiGatewayError::Timeout(
                "大模型响应超时，建议切换为「极速 (关闭思考)」档位或检查网络后重试".to_string(),
            )
        };
    }
    if err.is_connect() && protocol == AiApiProtocol::Ollama {
        return AiGatewayError::Network(
            "无法连接本地 Ollama（请确认已启动 ollama serve）".to_string(),
        );
    }
    AiGatewayError::Network(format!("网络请求失败：{err}"))
}

/// Fetches available models from OpenAI-compat/Anthropic `/models` with automatic
/// Ollama native `/api/tags` fallback when `/v1/models` is unavailable.
pub async fn fetch_gateway_models(
    protocol: AiApiProtocol,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<AiModelInfo>, AiGatewayError> {
    let normalized = validate_ai_endpoint_url(base_url)?;
    if protocol != AiApiProtocol::Ollama && api_key.trim().is_empty() {
        return Err(AiGatewayError::MissingApiKey(
            "拉取远程网关模型列表需先填写 API Key".to_string(),
        ));
    }

    let client = build_http_client(MODELS_TIMEOUT)?;
    let endpoint = build_models_endpoint(protocol, &normalized);
    let headers = build_auth_headers(protocol, api_key, Some("application/json"))?;

    let mut res = client
        .get(&endpoint)
        .headers(headers)
        .send()
        .await
        .map_err(|err| map_reqwest_error(err, protocol, true))?;

    if !res.status().is_success() && protocol == AiApiProtocol::Ollama {
        if let Ok(parsed) = Url::parse(&normalized) {
            let tags_url = format!("{}/api/tags", parsed.origin().ascii_serialization());
            if let Ok(fallback_res) = client.get(&tags_url).send().await {
                res = fallback_res;
            }
        }
    }

    let status = res.status().as_u16();
    let raw_text = res
        .text()
        .await
        .map_err(|err| map_reqwest_error(err, protocol, true))?;

    if !(200..300).contains(&status) {
        if status == 401 || status == 403 {
            return Err(AiGatewayError::AuthFailed(format!(
                "鉴权失败 ({status})：请检查 API Key 是否正确"
            )));
        }
        if status == 404 {
            return Err(AiGatewayError::NotFound(
                "该网关未开放 /models 模型列表接口，请手动输入模型名称".to_string(),
            ));
        }
        let preview: String = raw_text.chars().take(140).collect();
        return Err(AiGatewayError::HttpStatus {
            status,
            message: preview,
        });
    }

    let json: Value = serde_json::from_str(&raw_text)
        .map_err(|err| AiGatewayError::Parse(format!("解析模型列表 JSON 失败：{err}")))?;

    let mut items = Vec::new();
    let mut seen = HashSet::new();

    if let Some(arr) = json.get("data").and_then(Value::as_array) {
        for entry in arr {
            let Some(rec) = entry.as_object() else {
                continue;
            };
            let id = rec
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if id.is_empty() || !seen.insert(id.to_string()) {
                continue;
            }
            let label = rec
                .get("display_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let owned_by = rec
                .get("owned_by")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            items.push(AiModelInfo {
                id: id.to_string(),
                label,
                owned_by,
            });
        }
    }

    if let Some(arr) = json.get("models").and_then(Value::as_array) {
        for entry in arr {
            let Some(rec) = entry.as_object() else {
                continue;
            };
            let id = rec
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| rec.get("model").and_then(Value::as_str))
                .map(str::trim)
                .unwrap_or("");
            if id.is_empty() || !seen.insert(id.to_string()) {
                continue;
            }
            items.push(AiModelInfo {
                id: id.to_string(),
                label: None,
                owned_by: None,
            });
        }
    }

    items.sort_by(|a, b| a.id.cmp(&b.id));
    if items.is_empty() {
        return Err(AiGatewayError::EmptyResponse(
            "网关返回了空模型列表，请检查权限或手动输入模型名".to_string(),
        ));
    }

    Ok(items)
}

/// Runs a minimal non-streaming `ping` completion to verify endpoint connectivity and auth.
pub async fn test_gateway_connection(
    protocol: AiApiProtocol,
    base_url: &str,
    model: &str,
    api_key: &str,
) -> Result<(u64, String), AiGatewayError> {
    let result = run_streaming_completion(
        AiGatewayRequest {
            protocol,
            base_url: base_url.to_string(),
            model: model.to_string(),
            api_key: api_key.to_string(),
            thinking_depth: AiThinkingDepth::Off,
            system_prompt: "你是连通性检测助手，请仅回复 OK。".to_string(),
            user_prompt: "ping".to_string(),
            max_tokens: 16,
            timeout_ms: 18_000,
        },
        None,
        AiCancelHandle::new(),
    )
    .await?;

    let preview: String = result.content.chars().take(40).collect();
    Ok((result.latency_ms, preview))
}

fn parse_non_stream_completion_json(
    protocol: AiApiProtocol,
    raw_text: &str,
) -> Result<(String, Option<String>), AiGatewayError> {
    let json: Value = serde_json::from_str(raw_text)
        .map_err(|err| AiGatewayError::Parse(format!("解析模型响应 JSON 失败：{err}")))?;

    if protocol == AiApiProtocol::Anthropic {
        let blocks = json
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut text_parts = Vec::new();
        let mut think_parts = Vec::new();
        for blk in blocks {
            let Some(obj) = blk.as_object() else {
                continue;
            };
            if obj.get("type").and_then(Value::as_str) == Some("thinking") {
                if let Some(t) = obj.get("thinking").and_then(Value::as_str) {
                    if !t.trim().is_empty() {
                        think_parts.push(t.trim().to_string());
                    }
                }
            } else if let Some(t) = obj.get("text").and_then(Value::as_str) {
                text_parts.push(t.to_string());
            }
        }
        let content = text_parts.join("\n").trim().to_string();
        let reasoning = if think_parts.is_empty() {
            None
        } else {
            Some(think_parts.join("\n\n"))
        };
        return Ok((content, reasoning));
    }

    if let Some(first) = json
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
    {
        let msg = first.get("message");
        let raw_content = msg
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let (content, inline_reason) = split_inline_think_tags(raw_content);
        let explicit_reason = msg
            .and_then(|m| {
                m.get("reasoning_content")
                    .and_then(Value::as_str)
                    .or_else(|| m.get("reasoning").and_then(Value::as_str))
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Ok((content, explicit_reason.or(inline_reason)));
    }

    if let Some(msg) = json.get("message").and_then(Value::as_object) {
        let raw_content = msg.get("content").and_then(Value::as_str).unwrap_or("");
        let (content, inline_reason) = split_inline_think_tags(raw_content);
        let explicit_reason = msg
            .get("thinking")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Ok((content, explicit_reason.or(inline_reason)));
    }

    Ok((String::new(), None))
}

#[derive(Default)]
struct SseByteLineDecoder {
    pending: Vec<u8>,
}

impl SseByteLineDecoder {
    fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(chunk);
        let mut lines = Vec::new();
        let mut start = 0usize;

        while let Some(rel_nl) = self.pending[start..].iter().position(|&b| b == b'\n') {
            let nl_idx = start + rel_nl;
            let mut line_bytes = &self.pending[start..nl_idx];
            if line_bytes.ends_with(b"\r") {
                line_bytes = &line_bytes[..line_bytes.len() - 1];
            }
            lines.push(String::from_utf8_lossy(line_bytes).into_owned());
            start = nl_idx + 1;
        }

        if start > 0 {
            self.pending.drain(..start);
        }
        lines
    }

    fn finish(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let mut line_bytes = self.pending.as_slice();
        if line_bytes.ends_with(b"\r") {
            line_bytes = &line_bytes[..line_bytes.len() - 1];
        }
        let s = String::from_utf8_lossy(line_bytes).into_owned();
        self.pending.clear();
        if s.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

#[derive(Default)]
struct InlineThinkStreamParser {
    in_think: bool,
    pending: String,
}

enum ParsedTokenKind {
    Reasoning(String),
    Text(String),
}

impl InlineThinkStreamParser {
    fn push_delta(&mut self, delta: &str) -> Vec<ParsedTokenKind> {
        if delta.is_empty() {
            return Vec::new();
        }
        self.pending.push_str(delta);
        let mut emitted = Vec::new();

        while !self.pending.is_empty() {
            if !self.in_think {
                if let Some(open_idx) = find_ascii_case_insensitive(&self.pending, THINK_OPEN_TAG) {
                    if open_idx > 0 {
                        emitted.push(ParsedTokenKind::Text(self.pending[..open_idx].to_string()));
                    }
                    self.pending.drain(..open_idx + THINK_OPEN_TAG.len());
                    self.in_think = true;
                    continue;
                }
                let keep_len = trailing_tag_prefix_len(&self.pending, THINK_OPEN_TAG);
                let emit_len = self.pending.len() - keep_len;
                if emit_len > 0 {
                    emitted.push(ParsedTokenKind::Text(self.pending[..emit_len].to_string()));
                    self.pending.drain(..emit_len);
                }
                break;
            } else {
                if let Some(close_idx) = find_ascii_case_insensitive(&self.pending, THINK_CLOSE_TAG)
                {
                    if close_idx > 0 {
                        emitted.push(ParsedTokenKind::Reasoning(
                            self.pending[..close_idx].to_string(),
                        ));
                    }
                    self.pending.drain(..close_idx + THINK_CLOSE_TAG.len());
                    self.in_think = false;
                    continue;
                }
                let keep_len = trailing_tag_prefix_len(&self.pending, THINK_CLOSE_TAG);
                let emit_len = self.pending.len() - keep_len;
                if emit_len > 0 {
                    emitted.push(ParsedTokenKind::Reasoning(
                        self.pending[..emit_len].to_string(),
                    ));
                    self.pending.drain(..emit_len);
                }
                break;
            }
        }

        emitted
    }

    fn finish(&mut self) -> Option<ParsedTokenKind> {
        if self.pending.is_empty() {
            return None;
        }
        let rem = std::mem::take(&mut self.pending);
        if self.in_think {
            Some(ParsedTokenKind::Reasoning(rem))
        } else {
            Some(ParsedTokenKind::Text(rem))
        }
    }
}

enum AttemptOutcome {
    Success {
        content: String,
        reasoning_content: Option<String>,
        latency_ms: u64,
    },
    HttpError {
        status: u16,
        raw_text: String,
    },
}

struct AttemptContext<'a> {
    client: &'a reqwest::Client,
    endpoint: &'a str,
    headers: &'a HeaderMap,
    req: &'a AiGatewayRequest,
    tx: Option<&'a async_channel::Sender<AiStreamEvent>>,
    cancel: &'a AiCancelHandle,
    timeout_dur: Duration,
}

fn should_retry_without_thinking(
    status: u16,
    raw_text: &str,
    thinking_depth: AiThinkingDepth,
) -> bool {
    if status != 400 || thinking_depth == AiThinkingDepth::Off {
        return false;
    }
    let lower = raw_text.to_ascii_lowercase();
    lower.contains("reasoning")
        || lower.contains("thinking")
        || lower.contains("think")
        || lower.contains("unsupported")
        || lower.contains("unknown")
        || lower.contains("invalid_request")
}

async fn send_completion_attempt(
    ctx: &AttemptContext<'_>,
    include_thinking_params: bool,
) -> Result<AttemptOutcome, AiGatewayError> {
    if ctx.cancel.is_cancelled() {
        return Err(AiGatewayError::Cancelled);
    }

    let req = ctx.req;
    let tx = ctx.tx;
    let cancel = ctx.cancel;
    let use_stream = tx.is_some();
    let body = build_thinking_request_body(
        req.protocol,
        &req.model,
        &req.system_prompt,
        &req.user_prompt,
        req.thinking_depth,
        req.max_tokens,
        include_thinking_params,
        use_stream,
    );

    let t0 = Instant::now();
    let res = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(AiGatewayError::Cancelled),
        res = ctx.client.post(ctx.endpoint).headers(ctx.headers.clone()).json(&body).send() => {
            res.map_err(|err| map_reqwest_error(err, req.protocol, false))?
        }
    };

    if cancel.is_cancelled() {
        return Err(AiGatewayError::Cancelled);
    }

    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        let raw_text = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AiGatewayError::Cancelled),
            text = res.text() => text.map_err(|err| map_reqwest_error(err, req.protocol, false))?,
        };
        return Ok(AttemptOutcome::HttpError { status, raw_text });
    }

    let content_type = res
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let should_parse_stream = content_type.contains("text/event-stream")
        || (use_stream && !content_type.contains("application/json"));

    if !should_parse_stream {
        let raw_text = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AiGatewayError::Cancelled),
            text = res.text() => text.map_err(|err| map_reqwest_error(err, req.protocol, false))?,
        };
        let latency_ms = (t0.elapsed().as_millis() as u64).max(1);
        let (content, reasoning_content) =
            parse_non_stream_completion_json(req.protocol, &raw_text)?;
        if let Some(sender) = tx {
            if let Some(reason) = &reasoning_content {
                if !reason.is_empty() {
                    let _ = sender
                        .send(AiStreamEvent::DeltaReasoning(reason.clone()))
                        .await;
                }
            }
            if !content.is_empty() {
                let _ = sender.send(AiStreamEvent::DeltaText(content.clone())).await;
            }
            let _ = sender.send(AiStreamEvent::Done).await;
        }
        return Ok(AttemptOutcome::Success {
            content,
            reasoning_content,
            latency_ms,
        });
    }

    let mut byte_stream = res.bytes_stream();
    let mut line_decoder = SseByteLineDecoder::default();
    let mut think_parser = InlineThinkStreamParser::default();
    let mut explicit_reason_acc = String::new();
    let mut inline_reason_acc = String::new();
    let mut text_acc = String::new();
    let mut reached_terminal_marker = false;

    while !reached_terminal_marker {
        let next_chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AiGatewayError::Cancelled),
            chunk = byte_stream.next() => chunk,
        };

        let Some(chunk_res) = next_chunk else {
            break;
        };
        let bytes = chunk_res.map_err(|err| map_reqwest_error(err, req.protocol, false))?;

        for line in line_decoder.push_bytes(&bytes) {
            if process_sse_line(
                req.protocol,
                &line,
                &mut think_parser,
                &mut explicit_reason_acc,
                &mut inline_reason_acc,
                &mut text_acc,
                tx,
            )
            .await
            {
                reached_terminal_marker = true;
                break;
            }
        }
    }

    if !reached_terminal_marker {
        if let Some(last_line) = line_decoder.finish() {
            let _ = process_sse_line(
                req.protocol,
                &last_line,
                &mut think_parser,
                &mut explicit_reason_acc,
                &mut inline_reason_acc,
                &mut text_acc,
                tx,
            )
            .await;
        }
    }

    if let Some(tail) = think_parser.finish() {
        emit_parsed_token(tail, &mut inline_reason_acc, &mut text_acc, tx).await;
    }

    if let Some(sender) = tx {
        let _ = sender.send(AiStreamEvent::Done).await;
    }

    let latency_ms = (t0.elapsed().as_millis() as u64).max(1);
    let content = text_acc.trim().to_string();
    let explicit_trimmed = explicit_reason_acc.trim();
    let inline_trimmed = inline_reason_acc.trim();
    let reasoning_content = if !explicit_trimmed.is_empty() {
        Some(explicit_trimmed.to_string())
    } else if !inline_trimmed.is_empty() {
        Some(inline_trimmed.to_string())
    } else {
        None
    };

    Ok(AttemptOutcome::Success {
        content,
        reasoning_content,
        latency_ms,
    })
}

async fn emit_parsed_token(
    token: ParsedTokenKind,
    inline_reason_acc: &mut String,
    text_acc: &mut String,
    tx: Option<&async_channel::Sender<AiStreamEvent>>,
) {
    match token {
        ParsedTokenKind::Reasoning(s) => {
            inline_reason_acc.push_str(&s);
            if let Some(sender) = tx {
                let _ = sender.send(AiStreamEvent::DeltaReasoning(s)).await;
            }
        }
        ParsedTokenKind::Text(s) => {
            text_acc.push_str(&s);
            if let Some(sender) = tx {
                let _ = sender.send(AiStreamEvent::DeltaText(s)).await;
            }
        }
    }
}

async fn process_sse_line(
    protocol: AiApiProtocol,
    line: &str,
    think_parser: &mut InlineThinkStreamParser,
    explicit_reason_acc: &mut String,
    inline_reason_acc: &mut String,
    text_acc: &mut String,
    tx: Option<&async_channel::Sender<AiStreamEvent>>,
) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with(':')
        || trimmed.starts_with("event:")
        || trimmed.starts_with("id:")
        || trimmed.starts_with("retry:")
    {
        return false;
    }

    let payload = trimmed
        .strip_prefix("data:")
        .map(str::trim)
        .unwrap_or(trimmed);

    if payload == "[DONE]" {
        return true;
    }

    let (delta, is_terminal) = parse_sse_delta_internal(protocol, payload);
    if let Some(reasoning) = delta.delta_reasoning {
        explicit_reason_acc.push_str(&reasoning);
        if let Some(sender) = tx {
            let _ = sender.send(AiStreamEvent::DeltaReasoning(reasoning)).await;
        }
    }
    if let Some(text_delta) = delta.delta_text {
        for token in think_parser.push_delta(&text_delta) {
            emit_parsed_token(token, inline_reason_acc, text_acc, tx).await;
        }
    }

    is_terminal
}

async fn send_attempt_with_timeout(
    ctx: &AttemptContext<'_>,
    include_thinking: bool,
) -> Result<AttemptOutcome, AiGatewayError> {
    match tokio::time::timeout(
        ctx.timeout_dur,
        send_completion_attempt(ctx, include_thinking),
    )
    .await
    {
        Ok(inner) => inner,
        Err(_) => Err(AiGatewayError::Timeout(
            "大模型响应超时，建议切换为「极速 (关闭思考)」档位或检查网络后重试".to_string(),
        )),
    }
}

/// Runs a streaming (when `tx.is_some()`) or non-streaming completion against the
/// configured gateway, with automatic HTTP 400 non-thinking retry and cooperative
/// cancellation via [`AiCancelHandle`].
pub async fn run_streaming_completion(
    req: AiGatewayRequest,
    tx: Option<async_channel::Sender<AiStreamEvent>>,
    cancel: AiCancelHandle,
) -> Result<AiCompletionResult, AiGatewayError> {
    if cancel.is_cancelled() {
        return Err(AiGatewayError::Cancelled);
    }

    let normalized = validate_ai_endpoint_url(&req.base_url)?;
    if req.model.trim().is_empty() {
        return Err(AiGatewayError::MissingModel(
            "请先选择或填写模型名称（可点击“拉取网关模型”一键获取）".to_string(),
        ));
    }
    if req.protocol != AiApiProtocol::Ollama && req.api_key.trim().is_empty() {
        return Err(AiGatewayError::MissingApiKey(
            "尚未填写 API Key，请先配置密钥或切换为本地 Ollama 免 Key 模式".to_string(),
        ));
    }

    let timeout_ms = if req.timeout_ms > 0 {
        req.timeout_ms
    } else {
        match req.thinking_depth {
            AiThinkingDepth::High => 95_000,
            AiThinkingDepth::Medium => 65_000,
            AiThinkingDepth::Low | AiThinkingDepth::Off => 40_000,
        }
    };
    let timeout_dur = Duration::from_millis(timeout_ms);
    let client = build_http_client(timeout_dur)?;
    let endpoint = build_completion_endpoint(req.protocol, &normalized);
    let accept = if tx.is_some() {
        Some("text/event-stream, application/json")
    } else {
        Some("application/json")
    };
    let mut headers = build_auth_headers(req.protocol, &req.api_key, accept)?;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    let ctx = AttemptContext {
        client: &client,
        endpoint: &endpoint,
        headers: &headers,
        req: &req,
        tx: tx.as_ref(),
        cancel: &cancel,
        timeout_dur,
    };

    let mut outcome =
        send_attempt_with_timeout(&ctx, req.thinking_depth != AiThinkingDepth::Off).await?;

    if let AttemptOutcome::HttpError {
        status,
        ref raw_text,
    } = outcome
    {
        if should_retry_without_thinking(status, raw_text, req.thinking_depth) {
            outcome = send_attempt_with_timeout(&ctx, false).await?;
        }
    }

    match outcome {
        AttemptOutcome::HttpError { status, raw_text } => {
            if status == 401 || status == 403 {
                return Err(AiGatewayError::AuthFailed(format!(
                    "鉴权失败 ({status})：请检查 API Key 是否有效或有余额"
                )));
            }
            if status == 404 {
                return Err(AiGatewayError::NotFound(format!(
                    "接口或模型不存在 (404)：请检查 Base URL 与模型名 \"{}\"",
                    req.model
                )));
            }
            if status == 429 {
                return Err(AiGatewayError::RateLimited(
                    "请求过于频繁或额度不足 (429)，请稍后再试".to_string(),
                ));
            }
            let preview: String = raw_text.chars().take(200).collect();
            Err(AiGatewayError::HttpStatus {
                status,
                message: preview,
            })
        }
        AttemptOutcome::Success {
            content,
            reasoning_content,
            latency_ms,
        } => {
            if content.is_empty() {
                return Err(AiGatewayError::EmptyResponse(
                    "大模型返回内容为空，请确认模型名配置正确".to_string(),
                ));
            }
            Ok(AiCompletionResult {
                content,
                reasoning_content,
                latency_ms,
                model: req.model,
                protocol: req.protocol,
                thinking_depth: req.thinking_depth,
            })
        }
    }
}
