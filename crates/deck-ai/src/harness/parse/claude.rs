//! `claude -p --output-format stream-json --include-partial-messages --verbose`.
//!
//! `stream_event` lines carry the raw events of the Messages API; `assistant` and `user` lines
//! carry the finished blocks, from which the tool calls are read; `result` ends the run. Verified
//! with Claude Code 2.1.354.

use super::{JsonParser, Output, tool_detail};
use crate::ToolStatus;
use crate::anthropic::{read_usage, stop_reason};
use crate::http::str_field;
use serde_json::Value;

#[derive(Default)]
pub(super) struct Claude {
    /// The message whose text arrives in `stream_event` lines, so that it is not repeated.
    streamed: String,
}

impl JsonParser for Claude {
    fn line(&mut self, value: &Value, out: &mut Output) {
        // Subagents work on their own; only their results matter.
        let is_subagent = value["parent_tool_use_id"].is_string();
        match str_field(value, "type") {
            "system" if str_field(value, "subtype") == "init" => {
                out.model = value["model"].as_str().map(str::to_owned);
            }
            "stream_event" if !is_subagent => self.stream_event(&value["event"], out),
            "assistant" if !is_subagent => self.assistant(&value["message"], out),
            "user" if !is_subagent => {
                for block in blocks(&value["message"]) {
                    if str_field(block, "type") == "tool_result" {
                        let status = if block["is_error"] == true {
                            ToolStatus::Failed
                        } else {
                            ToolStatus::Finished
                        };
                        out.tool(str_field(block, "tool_use_id"), "", String::new(), status);
                    }
                }
            }
            "result" => result(value, out),
            _ => {}
        }
    }
}

impl Claude {
    fn stream_event(&mut self, event: &Value, out: &mut Output) {
        match str_field(event, "type") {
            "message_start" => {
                let message = &event["message"];
                self.streamed = str_field(message, "id").to_owned();
                if let Some(model) = message["model"].as_str() {
                    out.model = Some(model.to_owned());
                }
            }
            "content_block_start" => match str_field(&event["content_block"], "type") {
                "text" => out.begin_text(),
                "thinking" => out.begin_thinking(),
                _ => {}
            },
            "content_block_delta" => {
                let delta = &event["delta"];
                out.text(str_field(delta, "text"));
                out.thinking(str_field(delta, "thinking"));
            }
            _ => {}
        }
    }

    fn assistant(&mut self, message: &Value, out: &mut Output) {
        // Claude Code puts its own error messages into the model's mouth. `result` repeats them.
        let is_synthetic = str_field(message, "model") == "<synthetic>";
        let id = str_field(message, "id");
        let was_streamed = !id.is_empty() && id == self.streamed;
        for block in blocks(message) {
            match str_field(block, "type") {
                "text" if !was_streamed && !is_synthetic => {
                    out.begin_text();
                    out.text(str_field(block, "text"));
                }
                "thinking" if !was_streamed => {
                    out.begin_thinking();
                    out.thinking(str_field(block, "thinking"));
                }
                "tool_use" | "server_tool_use" => out.tool(
                    str_field(block, "id"),
                    str_field(block, "name"),
                    tool_detail(&block["input"]),
                    ToolStatus::Started,
                ),
                _ => {}
            }
        }
    }
}

fn blocks(message: &Value) -> impl Iterator<Item = &Value> {
    message["content"].as_array().into_iter().flatten()
}

fn result(value: &Value, out: &mut Output) {
    out.is_final = true;
    if value["usage"].is_object() {
        let mut usage = read_usage(&value["usage"]);
        usage.cost_usd = value["total_cost_usd"].as_f64();
        out.usage(usage);
    }
    let text = str_field(value, "result");
    if value["is_error"] == true {
        let errors = value["errors"].as_array().into_iter().flatten();
        let errors: Vec<_> = errors.filter_map(Value::as_str).collect();
        out.fail(
            match text {
                "" if !errors.is_empty() => errors.join("\n"),
                "" => str_field(value, "subtype").replace('_', " "),
                text => text.to_owned(),
            }
            .as_str(),
        );
        return;
    }
    if !out.has_text {
        // Built-in commands answer without a model, and so without messages.
        out.text(text);
    }
    let reason = value["stop_reason"].as_str().unwrap_or("end_turn");
    out.stop = Some(stop_reason(reason, &value["stop_details"]));
}

#[cfg(test)]
mod tests {
    use super::super::tests::{answer, error, parse};
    use crate::StopReason;
    use crate::harness::OutputFormat::Claude;

    #[test]
    fn recorded_answer() {
        let (parsed, ending) = parse(Claude, include_str!("../../../tests/fixtures/claude.jsonl"));
        assert_eq!(parsed.text, "17 × 23 = 391.");
        assert_eq!(parsed.deltas, 2);
        let usage = parsed.usage.unwrap();
        assert_eq!((usage.input_tokens, usage.output_tokens), (5097, 12));
        assert_eq!(usage.cached_tokens, 649);
        assert!(usage.cost_usd.unwrap() > 0.0);
        let done = answer(ending);
        assert_eq!(done.stop, StopReason::EndTurn);
        assert_eq!(done.model.as_deref(), Some("claude-haiku-5-5"));
    }

    #[test]
    fn recorded_tool_use() {
        let transcript = include_str!("../../../tests/fixtures/claude_tool.jsonl");
        let (parsed, ending) = parse(Claude, transcript);
        assert_eq!(parsed.text, "The secret word is \"marmot.\"");
        assert_eq!(parsed.tools, ["Read|/work/note.txt|Started", "||Finished"]);
        answer(ending);
    }

    #[test]
    fn recorded_error() {
        let transcript = include_str!("../../../tests/fixtures/claude_error.jsonl");
        let (parsed, ending) = parse(Claude, transcript);
        assert_eq!(parsed.text, "");
        assert!(error(ending).starts_with("There's an issue with the selected model"));
    }

    #[test]
    fn thinking_messages_without_partials_and_subagents() {
        // Written by hand after the recorded shapes.
        let transcript = r#"
{"type":"stream_event","event":{"type":"message_start","message":{"id":"a","model":"m"}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"thinking","thinking":""}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"Hm."}},"parent_tool_use_id":null}
{"type":"assistant","message":{"id":"a","content":[{"type":"thinking","thinking":"Hm."}]},"parent_tool_use_id":null}
{"type":"assistant","message":{"id":"b","content":[{"type":"text","text":"One."}]},"parent_tool_use_id":null}
{"type":"assistant","message":{"id":"s","content":[{"type":"text","text":"hidden"}]},"parent_tool_use_id":"t"}
{"type":"assistant","message":{"id":"c","content":[{"type":"text","text":"Two."}]},"parent_tool_use_id":null}
{"type":"result","is_error":false,"result":"Two.","stop_reason":"max_tokens"}"#;
        let (parsed, ending) = parse(Claude, transcript);
        assert_eq!(parsed.thinking, "Hm.");
        assert_eq!(parsed.text, "One.\n\nTwo.");
        assert_eq!(answer(ending).stop, StopReason::MaxTokens);
        let (_, ending) = parse(
            Claude,
            r#"{"type":"result","is_error":true,"subtype":"error_max_turns"}"#,
        );
        assert_eq!(error(ending), "error max turns");
    }
}
