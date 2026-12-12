//! Turns one line of `claude --output-format stream-json` into a `ChatEvent`.

use base64::Engine;
use serde::{Serialize, Serializer};
use serde_json::Value;

/// What the chat needs to know from one stream-json line. Sent to the screen as JSON with a `kind`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatEvent {
    Init {
        session_id: String,
        tools: Vec<String>,
    },
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        is_error: bool,
        text: String,
        #[serde(serialize_with = "pictures_as_base64")]
        images: Vec<Vec<u8>>,
    },
    /// The turn ended in an error Claude reported (for example signed out, or the usage limit).
    /// `message` is Claude's own words; the app turns it into a plain line before showing it.
    TurnFailed {
        message: String,
    },
    TurnDone {
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    },
    Limits {
        five_hour: f64,
        seven_day: f64,
        resets_at: u64,
    },
    Other,
}

/// Pictures reach the screen as base64 text, ready for a data address.
#[allow(clippy::ptr_arg)]
fn pictures_as_base64<S: Serializer>(
    images: &Vec<Vec<u8>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(
        images
            .iter()
            .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes)),
    )
}

/// The first event in a line, or `None` for a blank or half-written line.
pub fn parse_line(line: &str) -> Option<ChatEvent> {
    parse_events(line).into_iter().next()
}

/// Every event in a line. An assistant message with text and tool calls gives
/// one `Text` per text block and one `ToolUse` per tool call, in order.
/// Returns an empty list for a blank or half-written line.
pub fn parse_events(line: &str) -> Vec<ChatEvent> {
    let line = line.trim();
    if line.is_empty() {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    match value.get("type").and_then(Value::as_str) {
        Some("system") => parse_system(&value),
        Some("assistant") => parse_assistant(&value),
        Some("user") => parse_user(&value),
        Some("result") => parse_result(&value),
        Some("rate_limit_event") => vec![parse_limits(&value)],
        _ => vec![ChatEvent::Other],
    }
}

fn parse_system(value: &Value) -> Vec<ChatEvent> {
    if value.get("subtype").and_then(Value::as_str) != Some("init") {
        return vec![ChatEvent::Other];
    }
    let session_id = str_field(value, "session_id");
    let tools = value
        .get("tools")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    vec![ChatEvent::Init { session_id, tools }]
}

fn parse_assistant(value: &Value) -> Vec<ChatEvent> {
    let mut events = Vec::new();
    for block in &content_blocks(value) {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => events.push(ChatEvent::Text {
                text: str_field(block, "text"),
            }),
            Some("tool_use") => events.push(ChatEvent::ToolUse {
                id: str_field(block, "id"),
                name: str_field(block, "name"),
                input: block.get("input").cloned().unwrap_or(Value::Null),
            }),
            _ => {}
        }
    }
    if events.is_empty() {
        events.push(ChatEvent::Other);
    }
    events
}

fn parse_user(value: &Value) -> Vec<ChatEvent> {
    let results: Vec<ChatEvent> = content_blocks(value)
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        .map(|block| ChatEvent::ToolResult {
            id: str_field(block, "tool_use_id"),
            is_error: block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            text: result_text(block.get("content")),
            images: result_images(block.get("content")),
        })
        .collect();
    if results.is_empty() {
        vec![ChatEvent::Other]
    } else {
        results
    }
}

/// A result line: `TurnDone`, after a `TurnFailed` when Claude reports an error. Every error
/// result is a failed turn here; the chat decides whether to show it (a resume that has not
/// started yet may only mean the session is missing, which the chat handles itself).
fn parse_result(value: &Value) -> Vec<ChatEvent> {
    let mut events = Vec::new();
    let is_error = value.get("is_error").and_then(Value::as_bool) == Some(true);
    let subtype = str_field(value, "subtype");
    if is_error || subtype.starts_with("error") {
        let mut message = str_field(value, "result");
        if message.is_empty() {
            message = subtype;
        }
        events.push(ChatEvent::TurnFailed { message });
    }
    events.push(turn_done(value));
    events
}

fn turn_done(value: &Value) -> ChatEvent {
    let usage = value.get("usage");
    let count = |key: &str| {
        usage
            .and_then(|u| u.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    ChatEvent::TurnDone {
        input_tokens: count("input_tokens"),
        output_tokens: count("output_tokens"),
        cost_usd: value
            .get("total_cost_usd")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
    }
}

fn parse_limits(value: &Value) -> ChatEvent {
    let info = value.get("rate_limit_info");
    let window = |name: &str| {
        info.and_then(|i| i.get("unifiedWindows"))
            .and_then(|w| w.get(name))
            .and_then(|w| w.get("utilization"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    ChatEvent::Limits {
        five_hour: window("five_hour"),
        seven_day: window("seven_day"),
        resets_at: info
            .and_then(|i| i.get("resetsAt"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
    }
}

fn content_blocks(value: &Value) -> Vec<Value> {
    value
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// A tool result is either a plain string or a list of text and image blocks.
fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter(|i| i.get("type").and_then(Value::as_str) == Some("text"))
            .map(|i| str_field(i, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn result_images(content: Option<&Value>) -> Vec<Vec<u8>> {
    let Some(Value::Array(items)) = content else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|i| i.get("type").and_then(Value::as_str) == Some("image"))
        .filter_map(|i| i.get("source")?.get("data")?.as_str())
        .filter_map(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn error_result_is_a_failed_turn() {
        let line = r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login","num_turns":1}"#;
        let events = parse_events(line);
        assert_eq!(
            events[0],
            ChatEvent::TurnFailed {
                message: "Not logged in · Please run /login".to_string()
            }
        );
        assert!(matches!(events[1], ChatEvent::TurnDone { .. }));
        let no_text =
            parse_events(r#"{"type":"result","subtype":"error_max_turns","num_turns":3}"#);
        assert_eq!(
            no_text[0],
            ChatEvent::TurnFailed {
                message: "error_max_turns".to_string()
            }
        );
        // A failure before any turn is still a failed turn; the chat decides what to show.
        let first = parse_events(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0}"#,
        );
        assert_eq!(
            first[0],
            ChatEvent::TurnFailed {
                message: "error_during_execution".to_string()
            }
        );
        assert!(matches!(first[1], ChatEvent::TurnDone { .. }));
    }

    const INIT: &str = r#"{"type":"system","subtype":"init","cwd":"C:\\work","session_id":"2b32-aaaa","tools":["Read","Glob","mcp__arch-apps__apps_status"]}"#;

    const ASSISTANT_TEXT: &str = r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"שלום"}],"stop_reason":null},"session_id":"2b32-aaaa"}"#;

    const ASSISTANT_TOOL: &str = r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_016dwX1","name":"ToolSearch","input":{"query":"select:mcp__arch-apps__apps_status"},"caller":{"type":"direct"}}]},"session_id":"2b32-aaaa"}"#;

    const RESULT_PNG: &str = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":[{"type":"text","text":"ok"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}]}]},"session_id":"2b32-aaaa"}"#;

    const RESULT_TEXT: &str = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_2","content":"{\n  \"rhino\": {\"connected\": false}\n}"}]},"session_id":"2b32-aaaa"}"#;

    const RESULT_USAGE: &str = r#"{"type":"result","subtype":"success","duration_api_ms":5021,"stop_reason":"end_turn","session_id":"2b32-aaaa","total_cost_usd":0.005298,"usage":{"input_tokens":8,"cache_creation_input_tokens":20725,"cache_read_input_tokens":91539,"output_tokens":474}}"#;

    #[test]
    fn parses_init() {
        assert_eq!(
            parse_line(INIT),
            Some(ChatEvent::Init {
                session_id: "2b32-aaaa".to_string(),
                tools: vec![
                    "Read".to_string(),
                    "Glob".to_string(),
                    "mcp__arch-apps__apps_status".to_string()
                ],
            })
        );
    }

    #[test]
    fn parses_text_hebrew() {
        assert_eq!(
            parse_line(ASSISTANT_TEXT),
            Some(ChatEvent::Text {
                text: "שלום".to_string()
            })
        );
    }

    #[test]
    fn parses_tool_use() {
        assert_eq!(
            parse_line(ASSISTANT_TOOL),
            Some(ChatEvent::ToolUse {
                id: "toolu_016dwX1".to_string(),
                name: "ToolSearch".to_string(),
                input: json!({"query": "select:mcp__arch-apps__apps_status"}),
            })
        );
    }

    #[test]
    fn parses_tool_result_with_png() {
        let events = parse_events(RESULT_PNG);
        assert_eq!(
            events,
            vec![ChatEvent::ToolResult {
                id: "toolu_1".to_string(),
                is_error: false,
                text: "ok".to_string(),
                images: vec![vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]],
            }]
        );
    }

    #[test]
    fn parses_tool_result_text_and_error_flag() {
        match parse_line(RESULT_TEXT) {
            Some(ChatEvent::ToolResult {
                id,
                is_error,
                text,
                images,
            }) => {
                assert_eq!(id, "toolu_2");
                assert!(!is_error);
                assert!(text.contains("\"rhino\""));
                assert!(images.is_empty());
            }
            other => panic!("expected a tool result, got {other:?}"),
        }
    }

    #[test]
    fn parses_result_usage() {
        assert_eq!(
            parse_line(RESULT_USAGE),
            Some(ChatEvent::TurnDone {
                input_tokens: 8,
                output_tokens: 474,
                cost_usd: 0.005298,
            })
        );
    }

    #[test]
    fn parses_rate_limit_as_limits() {
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796994600,"rateLimitType":"five_hour","unifiedWindows":{"five_hour":{"utilization":0.2,"resetsAt":1796994600,"status":"allowed"},"seven_day":{"utilization":0.15,"resetsAt":1797163200,"status":"allowed"}}}}"#;
        assert_eq!(
            parse_line(line),
            Some(ChatEvent::Limits {
                five_hour: 0.2,
                seven_day: 0.15,
                resets_at: 1796994600,
            })
        );
    }

    #[test]
    fn half_line_is_none() {
        assert_eq!(parse_line(&INIT[..40]), None);
        assert_eq!(parse_line("   "), None);
        assert_eq!(parse_line(""), None);
    }

    #[test]
    fn unknown_type_is_other() {
        assert_eq!(
            parse_line(r#"{"type":"system","subtype":"hook_started","hook_id":"x"}"#),
            Some(ChatEvent::Other)
        );
        assert_eq!(
            parse_line(r#"{"type":"something_new"}"#),
            Some(ChatEvent::Other)
        );
    }

    #[test]
    fn assistant_with_text_and_tool_keeps_both() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Checking."},{"type":"tool_use","id":"t9","name":"Read","input":{}}]}}"#;
        let events = parse_events(line);
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0], ChatEvent::Text { .. }));
        assert!(matches!(events[1], ChatEvent::ToolUse { .. }));
    }
}
