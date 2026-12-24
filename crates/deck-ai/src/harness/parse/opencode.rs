//! `opencode run --format json --thinking`.
//!
//! Each line holds a finished part of a message: text, reasoning or a tool call. Words are not
//! streamed in this mode. Verified with opencode 2.6.7.

use super::{JsonParser, Output, tool_detail};
use crate::http::{count, str_field};
use crate::{StopReason, ToolStatus, Usage};
use serde_json::Value;

#[derive(Default)]
pub(super) struct OpenCode {
    usage: Usage,
}

impl JsonParser for OpenCode {
    fn line(&mut self, value: &Value, out: &mut Output) {
        let part = &value["part"];
        match str_field(value, "type") {
            "text" => {
                out.begin_text();
                out.text(str_field(part, "text"));
            }
            "reasoning" => {
                out.begin_thinking();
                out.thinking(str_field(part, "text"));
            }
            "tool_use" => {
                let state = &part["state"];
                let status = match str_field(state, "status") {
                    "error" => ToolStatus::Failed,
                    _ => ToolStatus::Finished,
                };
                let id = match str_field(part, "callID") {
                    "" => str_field(part, "id"),
                    id => id,
                };
                let detail = tool_detail(&state["input"]);
                out.tool(id, str_field(part, "tool"), detail, status);
            }
            "step_finish" => self.step_finish(part, out),
            "error" => {
                let error = &value["error"];
                // Version 1 put the message into `data`.
                let message = [
                    &error["message"],
                    &error["data"]["message"],
                    &error["name"],
                    error,
                ]
                .into_iter()
                .find_map(Value::as_str);
                out.fail(message.unwrap_or_default());
            }
            _ => {}
        }
    }
}

impl OpenCode {
    fn step_finish(&mut self, part: &Value, out: &mut Output) {
        // Each step is a request of its own.
        let tokens = &part["tokens"];
        let cached = count(tokens, "/cache/read");
        self.usage.input_tokens += count(tokens, "/input") + cached + count(tokens, "/cache/write");
        self.usage.output_tokens += count(tokens, "/output") + count(tokens, "/reasoning");
        self.usage.cached_tokens += cached;
        // Subscriptions and models without a known price report 0.
        if let Some(cost) = part["cost"].as_f64().filter(|cost| *cost > 0.0) {
            *self.usage.cost_usd.get_or_insert_default() += cost;
        }
        out.usage(self.usage);
        out.stop = match str_field(part, "reason") {
            "tool-calls" => None,
            "length" => Some(StopReason::MaxTokens),
            "content-filter" => Some(StopReason::Refusal(None)),
            "stop" | "" => Some(StopReason::EndTurn),
            other => Some(StopReason::Other(other.to_owned())),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{answer, error, parse};
    use crate::harness::OutputFormat::OpenCode;

    #[test]
    fn recorded_answer() {
        let transcript = include_str!("../../../tests/fixtures/opencode.jsonl");
        let (parsed, ending) = parse(OpenCode, transcript);
        assert_eq!(parsed.text, "17 × 23 = 391.");
        assert!(parsed.thinking.contains("340 + 51"));
        let usage = parsed.usage.unwrap();
        assert_eq!((usage.input_tokens, usage.output_tokens), (15993, 62));
        answer(ending);
    }

    #[test]
    fn recorded_tool_use() {
        let transcript = include_str!("../../../tests/fixtures/opencode_tool.jsonl");
        let (parsed, ending) = parse(OpenCode, transcript);
        assert_eq!(parsed.text, "The secret word in note.txt is \"marmot\".");
        assert_eq!(parsed.tools, ["read|/work/note.txt|Finished"]);
        answer(ending);
    }

    #[test]
    fn recorded_error() {
        let transcript = include_str!("../../../tests/fixtures/opencode_error.jsonl");
        let (_, ending) = parse(OpenCode, transcript);
        assert_eq!(error(ending), "Model unavailable: nosuch/model");
        let old = r#"{"type":"error","error":{"name":"UnknownError","data":{"message":"m"}}}"#;
        assert_eq!(error(parse(OpenCode, old).1), "m");
    }
}
