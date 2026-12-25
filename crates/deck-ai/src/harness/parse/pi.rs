//! `omp --mode json` and `pi --mode json`, which share their origin and this format.
//!
//! `message_update` lines carry the deltas, `message_end` the usage and any error, and
//! `tool_execution_*` the tool calls. A failed request is tried again after a while, which starts a
//! new agent run in the same output. Verified with omp 19.8.14; for pi, written from its `json.md`
//! and not run.

use super::{JsonParser, Output, tool_detail};
use crate::http::{count, str_field};
use crate::{StopReason, ToolStatus, Usage};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Pi {
    usage: Usage,
}

impl JsonParser for Pi {
    fn line(&mut self, value: &Value, out: &mut Output) {
        match str_field(value, "type") {
            "message_update" => {
                let event = &value["assistantMessageEvent"];
                match str_field(event, "type") {
                    "text_start" => out.begin_text(),
                    "text_delta" => out.text(str_field(event, "delta")),
                    "thinking_start" => out.begin_thinking(),
                    "thinking_delta" => out.thinking(str_field(event, "delta")),
                    _ => {}
                }
            }
            "message_end" if str_field(&value["message"], "role") == "assistant" => {
                self.message_end(&value["message"], out);
            }
            "tool_execution_start" => out.tool(
                str_field(value, "toolCallId"),
                str_field(value, "toolName"),
                tool_detail(&value["args"]),
                ToolStatus::Started,
            ),
            "tool_execution_end" => {
                let status = if value["isError"] == true {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Finished
                };
                let id = str_field(value, "toolCallId");
                out.tool(id, str_field(value, "toolName"), String::new(), status);
            }
            // Only omp says whether another run may follow.
            "agent_end" => out.is_final = value["isTerminal"] == true,
            _ => {}
        }
    }
}

impl Pi {
    fn message_end(&mut self, message: &Value, out: &mut Output) {
        if let Some(model) = message["model"].as_str() {
            out.model = Some(model.to_owned());
        }
        // Each message is a request of its own.
        let usage = &message["usage"];
        let cached = count(usage, "/cacheRead");
        self.usage.input_tokens += count(usage, "/input") + cached + count(usage, "/cacheWrite");
        self.usage.output_tokens += count(usage, "/output");
        self.usage.cached_tokens += cached;
        // Models without a known price are listed as free.
        let cost = usage.pointer("/cost/total").and_then(Value::as_f64);
        if let Some(cost) = cost.filter(|cost| *cost > 0.0) {
            *self.usage.cost_usd.get_or_insert_default() += cost;
        }
        out.usage(self.usage);

        out.error = None;
        out.stop = match str_field(message, "stopReason") {
            "error" | "aborted" => {
                out.fail(str_field(message, "errorMessage"));
                None
            }
            "length" => Some(StopReason::MaxTokens),
            "toolUse" => None,
            _ => Some(StopReason::EndTurn),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{answer, error, parse};
    use crate::harness::OutputFormat::Pi;

    #[test]
    fn recorded_answer() {
        let (parsed, ending) = parse(Pi, include_str!("../../../tests/fixtures/omp.jsonl"));
        assert_eq!(parsed.text, "17 × 23 = 391.");
        assert!(parsed.deltas > 5);
        let usage = parsed.usage.unwrap();
        assert_eq!((usage.input_tokens, usage.output_tokens), (3221, 12));
        assert_eq!(usage.cost_usd, None);
        assert_eq!(answer(ending).model.as_deref(), Some("example-model"));
    }

    #[test]
    fn recorded_tool_use() {
        let transcript = include_str!("../../../tests/fixtures/omp_tool.jsonl");
        let (parsed, ending) = parse(Pi, transcript);
        assert_eq!(parsed.text, "The secret word is marmot.");
        assert_eq!(parsed.tools, ["read|note.txt|Started", "read||Finished"]);
        let usage = parsed.usage.unwrap();
        assert_eq!((usage.input_tokens, usage.output_tokens), (20918, 29));
        assert_eq!(usage.cached_tokens, 10439);
        answer(ending);
    }

    #[test]
    fn errors_and_retries() {
        // Written by hand after pi's documentation.
        let failed = r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"529 overloaded"}}
{"type":"agent_end","messages":[]}"#;
        assert_eq!(error(parse(Pi, failed).1), "529 overloaded");
        let retried = format!(
            "{failed}\n{}\n{}\n{}",
            r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"Hm."}}"#,
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"Hi"}}"#,
            r#"{"type":"message_end","message":{"role":"assistant","stopReason":"stop"}}"#
        );
        let (parsed, ending) = parse(Pi, &retried);
        assert_eq!(
            (parsed.text.as_str(), parsed.thinking.as_str()),
            ("Hi", "Hm.")
        );
        answer(ending);
    }
}
