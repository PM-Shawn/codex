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
        // Other variants intentionally no-op for now; T4+ will extend.
        _ => {}
    }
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
}
