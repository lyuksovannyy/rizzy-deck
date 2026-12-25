//! `codex exec --json`.
//!
//! Items (messages, commands, searches) start and complete inside a turn. Messages arrive whole:
//! Codex does not stream words in this mode. Messages in the `commentary` phase tell what it is
//! about to do and are shown as thinking. Verified with codex-cli 0.179.0.

use super::{JsonParser, Output, tool_detail};
use crate::http::{count, str_field};
use crate::types::one_line;
use crate::{StopReason, ToolStatus, Usage};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Codex {
    /// The item being written and how much of it was passed on, in case a version sends updates.
    partial: Option<(String, usize)>,
}

impl JsonParser for Codex {
    fn line(&mut self, value: &Value, out: &mut Output) {
        match str_field(value, "type") {
            "item.started" => self.item(&value["item"], Some(ToolStatus::Started), out),
            "item.updated" => self.item(&value["item"], None, out),
            "item.completed" => self.item(&value["item"], Some(ToolStatus::Finished), out),
            "turn.completed" => {
                let usage = &value["usage"];
                out.usage(Usage {
                    input_tokens: count(usage, "/input_tokens"),
                    output_tokens: count(usage, "/output_tokens"),
                    cached_tokens: count(usage, "/cached_input_tokens"),
                    cost_usd: None,
                });
                out.stop = Some(StopReason::EndTurn);
                out.error = None;
                out.is_final = true;
            }
            "turn.failed" => {
                out.fail(str_field(&value["error"], "message"));
                out.is_final = true;
            }
            // Also sent for each attempt to reconnect, so a completed turn takes it back.
            "error" => out.fail(str_field(value, "message")),
            _ => {}
        }
    }
}

impl Codex {
    fn item(&mut self, item: &Value, status: Option<ToolStatus>, out: &mut Output) {
        let id = str_field(item, "id");
        // Older versions called it `item_type`.
        let kind = match str_field(item, "type") {
            "" => str_field(item, "item_type"),
            kind => kind,
        };
        let detail = match kind {
            "agent_message" | "assistant_message" | "reasoning" => {
                let is_answer = kind != "reasoning" && str_field(item, "phase") != "commentary";
                self.message(id, str_field(item, "text"), is_answer, out);
                if status == Some(ToolStatus::Finished) {
                    self.partial = None;
                }
                return;
            }
            "command_execution" => one_line(str_field(item, "command"), 120),
            "file_change" => {
                let changes = item["changes"].as_array().into_iter().flatten();
                let paths: Vec<_> = changes.map(|change| str_field(change, "path")).collect();
                one_line(&paths.join(", "), 120)
            }
            "web_search" => one_line(str_field(item, "query"), 120),
            "mcp_tool_call" => tool_detail(&item["arguments"]),
            // `tool_call` wraps the items above, `todo_list` is a plan, `error` is a warning.
            _ => return,
        };
        let name = match kind {
            "command_execution" => "command",
            "file_change" => "edit",
            "web_search" => "search",
            _ => str_field(item, "tool"),
        };
        let Some(mut status) = status else { return };
        let failed = matches!(str_field(item, "status"), "failed" | "declined")
            || item["exit_code"].as_i64().is_some_and(|code| code != 0);
        if status == ToolStatus::Finished && failed {
            status = ToolStatus::Failed;
        }
        out.tool(id, name, detail, status);
    }

    /// Pass on what is new in a message.
    fn message(&mut self, id: &str, text: &str, is_answer: bool, out: &mut Output) {
        let sent = match &self.partial {
            Some((partial, sent)) if partial == id => *sent,
            _ => {
                if is_answer {
                    out.begin_text();
                } else {
                    out.begin_thinking();
                }
                0
            }
        };
        self.partial = Some((id.to_owned(), text.len().max(sent)));
        let new = text.get(sent..).unwrap_or_default();
        if is_answer {
            out.text(new);
        } else {
            out.thinking(new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{answer, error, parse};
    use crate::harness::OutputFormat::Codex;

    #[test]
    fn recorded_answer() {
        let (parsed, ending) = parse(Codex, include_str!("../../../tests/fixtures/codex.jsonl"));
        assert_eq!(parsed.text, "17 × 23 = 391.");
        let usage = parsed.usage.unwrap();
        assert_eq!((usage.input_tokens, usage.cached_tokens), (14851, 11008));
        answer(ending);
    }

    #[test]
    fn recorded_tool_use() {
        let transcript = include_str!("../../../tests/fixtures/codex_tool.jsonl");
        let (parsed, ending) = parse(Codex, transcript);
        assert_eq!(parsed.thinking, "I’ll read `note.txt` now.");
        assert_eq!(parsed.text, "The secret word is **marmot**.");
        assert_eq!(
            parsed.tools,
            [
                "command|/usr/bin/zsh -lc 'cat note.txt'|Started",
                "command|/usr/bin/zsh -lc 'cat note.txt'|Finished"
            ]
        );
        answer(ending);
    }

    #[test]
    fn recorded_error() {
        let transcript = include_str!("../../../tests/fixtures/codex_error.jsonl");
        let (_, ending) = parse(Codex, transcript);
        assert!(error(ending).starts_with("The 'no-such-model' model is not supported"));
    }

    #[test]
    fn updates_and_reconnects() {
        // Written by hand: neither showed up in the recordings.
        let transcript = r#"
{"type":"error","message":"Reconnecting... 1/5"}
{"type":"item.updated","item":{"id":"1","type":"agent_message","text":"On"}}
{"type":"item.completed","item":{"id":"1","type":"agent_message","text":"One."}}
{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"Two."}}
{"type":"item.completed","item":{"id":"3","type":"command_execution","command":"false","exit_code":1,"status":"failed"}}
{"type":"turn.completed","usage":{}}"#;
        let (parsed, ending) = parse(Codex, transcript);
        assert_eq!(parsed.text, "One.\n\nTwo.");
        assert_eq!(parsed.tools, ["command|false|Failed"]);
        answer(ending);
    }
}
