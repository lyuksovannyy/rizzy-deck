//! `gemini --output-format stream-json`.
//!
//! Written from the event types in the Gemini CLI's source (`packages/core/src/output/types.ts`).
//! The tool is not installed on the development machine, so this was not run.

use super::{JsonParser, Output, tool_detail};
use crate::http::{count, str_field};
use crate::{StopReason, ToolStatus, Usage};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Gemini {
    /// Whether the last message line was part of the answer, so that this one continues it.
    in_text: bool,
}

impl JsonParser for Gemini {
    fn line(&mut self, value: &Value, out: &mut Output) {
        let kind = str_field(value, "type");
        let was_in_text = std::mem::take(&mut self.in_text);
        match kind {
            "init" => out.model = value["model"].as_str().map(str::to_owned),
            "message" if str_field(value, "role") == "assistant" => {
                if !(was_in_text && value["delta"] == true) {
                    out.begin_text();
                }
                self.in_text = true;
                out.text(str_field(value, "content"));
            }
            "tool_use" => out.tool(
                str_field(value, "tool_id"),
                str_field(value, "tool_name"),
                tool_detail(&value["parameters"]),
                ToolStatus::Started,
            ),
            "tool_result" => {
                let status = match str_field(value, "status") {
                    "error" => ToolStatus::Failed,
                    _ => ToolStatus::Finished,
                };
                out.tool(str_field(value, "tool_id"), "", String::new(), status);
            }
            // `warning` is for problems it goes on after.
            "error" if str_field(value, "severity") == "error" => {
                out.fail(str_field(value, "message"));
            }
            "result" => {
                out.is_final = true;
                let stats = &value["stats"];
                if stats.is_object() {
                    out.usage(Usage {
                        input_tokens: count(stats, "/input_tokens"),
                        output_tokens: count(stats, "/output_tokens"),
                        cached_tokens: count(stats, "/cached"),
                        cost_usd: None,
                    });
                }
                if str_field(value, "status") == "error" {
                    out.fail(str_field(&value["error"], "message"));
                } else {
                    out.error = None;
                    out.stop = Some(StopReason::EndTurn);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{answer, error, parse};
    use crate::harness::OutputFormat::Gemini;

    #[test]
    fn documented_answer() {
        let transcript = include_str!("../../../tests/fixtures/gemini_documented.jsonl");
        let (parsed, ending) = parse(Gemini, transcript);
        assert_eq!(parsed.text, "I will read it.\n\nThe secret word is marmot.");
        assert_eq!(parsed.tools, ["read_file|note.txt|Started", "||Finished"]);
        let usage = parsed.usage.unwrap();
        assert_eq!((usage.input_tokens, usage.output_tokens), (900, 20));
        assert_eq!(answer(ending).model.as_deref(), Some("gemini-example"));
    }

    #[test]
    fn documented_error() {
        let transcript = r#"{"type":"error","severity":"warning","message":"Loop detected"}
{"type":"result","status":"error","error":{"type":"FatalAuthenticationError","message":"no key"}}"#;
        assert_eq!(error(parse(Gemini, transcript).1), "no key");
    }
}
