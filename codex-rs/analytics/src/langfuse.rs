use serde::Serialize;

use crate::events::TrackEventRequest;

#[derive(Serialize, Debug)]
pub(crate) struct IngestionBatch {
    pub(crate) batch: Vec<IngestionEvent>,
}

#[derive(Serialize, Debug)]
#[serde(tag = "type", content = "body")]
pub(crate) enum IngestionEvent {
    #[serde(rename = "trace-create")]
    TraceCreate(TraceBody),
    #[serde(rename = "generation-create")]
    GenerationCreate(GenerationBody),
    #[serde(rename = "span-create")]
    SpanCreate(SpanBody),
}

#[derive(Serialize, Debug)]
pub(crate) struct TraceBody {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) metadata: Option<serde_json::Value>,
}

#[derive(Serialize, Debug)]
pub(crate) struct GenerationBody {
    pub(crate) id: String,
    pub(crate) trace_id: String,
    pub(crate) name: String,
    pub(crate) start_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) end_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) usage: Option<UsageBody>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) metadata: Option<serde_json::Value>,
}

#[derive(Serialize, Debug)]
pub(crate) struct SpanBody {
    pub(crate) id: String,
    pub(crate) trace_id: String,
    pub(crate) name: String,
    pub(crate) start_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) end_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) input: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) output: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) metadata: Option<serde_json::Value>,
}

#[derive(Serialize, Debug)]
pub(crate) struct UsageBody {
    pub(crate) input: u64,
    pub(crate) output: u64,
    pub(crate) total: u64,
    pub(crate) unit: &'static str,
}

pub(crate) fn translate(events: Vec<TrackEventRequest>) -> IngestionBatch {
    let mut batch = Vec::with_capacity(events.len());
    for ev in events {
        translate_one(&ev, &mut batch);
    }
    IngestionBatch { batch }
}

fn translate_one(event: &TrackEventRequest, out: &mut Vec<IngestionEvent>) {
    match event {
        TrackEventRequest::TurnEvent(turn) => translate_turn_event(turn, out),
        TrackEventRequest::McpToolCall(call) => translate_mcp_tool_call(call, out),
        // Other variants intentionally no-op for now.
        _ => {}
    }
}

fn translate_mcp_tool_call(
    call: &crate::events::CodexMcpToolCallEventRequest,
    out: &mut Vec<IngestionEvent>,
) {
    let p = &call.event_params;
    let base = &p.base;

    // base timestamps are unix milliseconds; convert to seconds for the helper.
    let start_secs = base.started_at_ms / 1_000;
    let end_secs = base.completed_at_ms / 1_000;

    let trace_id = format!("codex-{}", base.thread_id);
    let span_id = format!("codex-mcp-{}-{}", base.turn_id, p.mcp_tool_name);

    let metadata = serde_json::json!({
        "mcp_error_present": p.mcp_error_present,
        "plugin_id": p.plugin_id,
        "terminal_status": p.base.terminal_status,
    });

    out.push(IngestionEvent::SpanCreate(SpanBody {
        id: span_id,
        trace_id,
        name: format!("mcp:{}/{}", p.mcp_server_name, p.mcp_tool_name),
        start_time: unix_secs_to_iso8601(start_secs),
        end_time: Some(unix_secs_to_iso8601(end_secs)),
        input: None,
        output: None,
        metadata: Some(metadata),
    }));
}

fn translate_turn_event(
    turn: &crate::events::CodexTurnEventRequest,
    out: &mut Vec<IngestionEvent>,
) {
    let p = &turn.event_params;

    // started_at / completed_at are stored as unix seconds (Option<u64>).
    // Fall back to the current time sentinel string if absent.
    let start_time = p
        .started_at
        .map(unix_secs_to_iso8601)
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string());
    let end_time = p.completed_at.map(unix_secs_to_iso8601);

    let trace_id = format!("codex-{}", p.thread_id);
    let gen_id = format!("codex-turn-{}", p.turn_id);

    let input_tokens = p
        .input_tokens
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0);
    let output_tokens = p
        .output_tokens
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0);

    out.push(IngestionEvent::TraceCreate(TraceBody {
        id: trace_id.clone(),
        name: format!("codex-thread-{}", p.thread_id),
        timestamp: start_time.clone(),
        user_id: None,
        session_id: Some(p.session_id.clone()),
        metadata: None,
    }));

    out.push(IngestionEvent::GenerationCreate(GenerationBody {
        id: gen_id,
        trace_id,
        name: turn.event_type.to_string(),
        start_time,
        end_time,
        model: p.model.clone(),
        usage: Some(UsageBody {
            input: input_tokens,
            output: output_tokens,
            total: input_tokens + output_tokens,
            unit: "TOKENS",
        }),
        metadata: None,
    }));
}

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use codex_login::default_client::create_client;

const LANGFUSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub(crate) async fn post_batch(
    ingestion_url: &str,
    public_key: &str,
    secret_key: &str,
    batch: &IngestionBatch,
) {
    if batch.batch.is_empty() {
        return;
    }
    let auth = format!("Basic {}", B64.encode(format!("{public_key}:{secret_key}")));
    let resp = create_client()
        .post(ingestion_url)
        .timeout(LANGFUSE_TIMEOUT)
        .header("Authorization", auth)
        .header("Content-Type", "application/json")
        .json(batch)
        .send()
        .await;
    match resp {
        Ok(r) if r.status().is_success() => {}
        Ok(r) => {
            let status = r.status();
            let body = r.text().await.unwrap_or_default();
            tracing::warn!("langfuse ingestion failed with status {status}: {body}");
        }
        Err(e) => tracing::warn!("langfuse ingestion request error: {e}"),
    }
}

/// Convert a unix-seconds timestamp to an ISO-8601 string with millisecond
/// precision, e.g. `"2024-01-15T10:30:00.000Z"`.
fn unix_secs_to_iso8601(secs: u64) -> String {
    use std::time::{Duration, UNIX_EPOCH};
    let dt = UNIX_EPOCH + Duration::from_secs(secs);
    chrono::DateTime::<chrono::Utc>::from(dt)
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translate_empty_input_returns_empty_batch() {
        let out = translate(vec![]);
        assert!(out.batch.is_empty());
    }

    #[test]
    fn translate_turn_event_emits_trace_and_generation() {
        use crate::events::*;
        use crate::facts::ThreadInitializationMode;

        // Directly construct the event structs (all pub(crate) in same crate).
        let turn = CodexTurnEventRequest {
            event_type: "codex_turn",
            event_params: CodexTurnEventParams {
                thread_id: "thread-abc".to_string(),
                session_id: "session-xyz".to_string(),
                turn_id: "turn-123".to_string(),
                submission_type: None,
                app_server_client: CodexAppServerClientMetadata {
                    product_client_id: "test-client".to_string(),
                    client_name: None,
                    client_version: None,
                    rpc_transport: AppServerRpcTransport::Stdio,
                    experimental_api_enabled: None,
                },
                runtime: CodexRuntimeMetadata {
                    codex_rs_version: "0.0.0".to_string(),
                    runtime_os: "linux".to_string(),
                    runtime_os_version: "5.15".to_string(),
                    runtime_arch: "x86_64".to_string(),
                },
                ephemeral: false,
                thread_source: None,
                initialization_mode: ThreadInitializationMode::New,
                subagent_source: None,
                parent_thread_id: None,
                model: Some("gpt-4o".to_string()),
                model_provider: "openai".to_string(),
                sandbox_policy: None,
                reasoning_effort: None,
                reasoning_summary: None,
                service_tier: "default".to_string(),
                approval_policy: "auto".to_string(),
                approvals_reviewer: "auto".to_string(),
                sandbox_network_access: false,
                collaboration_mode: None,
                personality: None,
                workspace_kind: None,
                num_input_images: 0,
                is_first_turn: true,
                status: None,
                turn_error: None,
                codex_error_kind: None,
                codex_error_http_status_code: None,
                steer_count: None,
                total_tool_call_count: None,
                shell_command_count: None,
                file_change_count: None,
                mcp_tool_call_count: None,
                dynamic_tool_call_count: None,
                subagent_tool_call_count: None,
                web_search_count: None,
                image_generation_count: None,
                input_tokens: Some(100),
                cached_input_tokens: None,
                output_tokens: Some(50),
                reasoning_output_tokens: None,
                total_tokens: Some(150),
                before_first_sampling_ms: 0,
                sampling_ms: 500,
                between_sampling_overhead_ms: 0,
                tool_blocking_ms: 0,
                after_last_sampling_ms: 0,
                sampling_request_count: 1,
                sampling_retry_count: 0,
                duration_ms: Some(500),
                started_at: Some(1_700_000_000),
                completed_at: Some(1_700_000_001),
            },
        };
        let req = TrackEventRequest::TurnEvent(Box::new(turn));

        let batch = translate(vec![req]);
        assert_eq!(batch.batch.len(), 2, "expected trace + generation");
        assert!(
            matches!(batch.batch[0], IngestionEvent::TraceCreate(_)),
            "first event should be TraceCreate"
        );
        assert!(
            matches!(batch.batch[1], IngestionEvent::GenerationCreate(_)),
            "second event should be GenerationCreate"
        );

        // Verify key fields on TraceCreate.
        if let IngestionEvent::TraceCreate(ref trace) = batch.batch[0] {
            assert_eq!(trace.id, "codex-thread-abc");
            assert_eq!(trace.session_id, Some("session-xyz".to_string()));
        }

        // Verify key fields on GenerationCreate.
        if let IngestionEvent::GenerationCreate(ref generation) = batch.batch[1] {
            assert_eq!(generation.trace_id, "codex-thread-abc");
            assert_eq!(generation.id, "codex-turn-turn-123");
            assert_eq!(generation.model, Some("gpt-4o".to_string()));
            let usage = generation
                .usage
                .as_ref()
                .expect("usage should be present");
            assert_eq!(usage.input, 100);
            assert_eq!(usage.output, 50);
            assert_eq!(usage.total, 150);
            assert_eq!(usage.unit, "TOKENS");
        }
    }

    #[tokio::test]
    async fn post_batch_sends_basic_auth_and_body() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/public/ingestion"))
            .and(header(
                "authorization",
                "Basic cGtfdGVzdDpza190ZXN0",
            )) // base64("pk_test:sk_test")
            .respond_with(ResponseTemplate::new(207))
            .expect(1)
            .mount(&server)
            .await;

        let batch = IngestionBatch {
            batch: vec![IngestionEvent::TraceCreate(TraceBody {
                id: "codex-thread_abc".into(),
                name: "codex-thread-thread_abc".into(),
                timestamp: "2026-06-17T00:00:00.000Z".into(),
                user_id: None,
                session_id: Some("thread_abc".into()),
                metadata: None,
            })],
        };
        post_batch(
            &format!("{}/api/public/ingestion", server.uri()),
            "pk_test",
            "sk_test",
            &batch,
        )
        .await;
        // Mock verifies on drop via `.expect(1)`
    }

    #[tokio::test]
    async fn post_batch_with_empty_batch_does_not_send() {
        use wiremock::matchers::any;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(207))
            .expect(0)
            .mount(&server)
            .await;

        let batch = IngestionBatch { batch: vec![] };
        post_batch(
            &format!("{}/api/public/ingestion", server.uri()),
            "pk",
            "sk",
            &batch,
        )
        .await;
    }

    #[test]
    fn translate_mcp_tool_call_emits_span_on_existing_trace() {
        use crate::events::*;

        let base = CodexToolItemEventBase {
            thread_id: "thread_abc".to_string(),
            turn_id: "turn-42".to_string(),
            item_id: "item-1".to_string(),
            app_server_client: CodexAppServerClientMetadata {
                product_client_id: "test-client".to_string(),
                client_name: None,
                client_version: None,
                rpc_transport: AppServerRpcTransport::Stdio,
                experimental_api_enabled: None,
            },
            runtime: CodexRuntimeMetadata {
                codex_rs_version: "0.0.0".to_string(),
                runtime_os: "linux".to_string(),
                runtime_os_version: "5.15".to_string(),
                runtime_arch: "x86_64".to_string(),
            },
            thread_source: None,
            subagent_source: None,
            parent_thread_id: None,
            tool_name: "semantic_search".to_string(),
            started_at_ms: 1_700_000_000_000,
            completed_at_ms: 1_700_000_001_000,
            duration_ms: Some(1_000),
            execution_duration_ms: None,
            review_count: 0,
            guardian_review_count: 0,
            user_review_count: 0,
            final_approval_outcome: FinalApprovalOutcome::NotNeeded,
            terminal_status: ToolItemTerminalStatus::Completed,
            failure_kind: None,
            requested_additional_permissions: false,
            requested_network_access: false,
        };

        let call = CodexMcpToolCallEventRequest {
            event_type: "codex_mcp_tool_call",
            event_params: CodexMcpToolCallEventParams {
                base,
                mcp_server_name: "my-server".to_string(),
                mcp_tool_name: "semantic_search".to_string(),
                mcp_error_present: false,
                plugin_id: None,
            },
        };
        let req = TrackEventRequest::McpToolCall(call);

        let batch = translate(vec![req]);
        assert_eq!(batch.batch.len(), 1, "expected exactly one SpanCreate");

        let IngestionEvent::SpanCreate(ref body) = batch.batch[0] else {
            panic!("expected SpanCreate, got {:?}", batch.batch[0]);
        };

        assert_eq!(body.trace_id, "codex-thread_abc");
        assert!(
            body.name.contains("semantic_search"),
            "span name should contain tool name; got: {}",
            body.name
        );
        assert_eq!(body.name, "mcp:my-server/semantic_search");
        assert!(body.end_time.is_some(), "end_time should be set");
    }
}
