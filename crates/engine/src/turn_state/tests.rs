use std::borrow::Cow;

use yuke_ai::{
    AssistantText, Block, Completion, Content, FinishReason, Partial, Reasoning, ToolCall, ToolResult, Usage,
};
use yuke_testing::origin;

use super::{
    Action, Answer, CallDisplay, Commit, CommitDisplay, Ended, Outcome, ReasoningDisplay, Replaced, ResultDisplay,
    TurnEnd, TurnState, answer_text,
};
use crate::model::RoundError;
use crate::tool::{DisplayBlock, Finished, Preview, Subject, SubjectKind, ToolHints};

/// Each block of `context` as one line.
fn lines(context: &[Block]) -> Vec<String> {
    context
        .iter()
        .map(|block| match block {
            Block::UserText { text } => format!("user {text}"),
            Block::AssistantText(text) => format!("assistant {}", text.text),
            Block::Reasoning(reasoning) => format!("reasoning {}", reasoning.text),
            Block::ToolCall(call) => format!("call {}", call.call_id),
            Block::ToolResult(result) if result.is_error => format!("error {} {}", result.call_id, result.content),
            Block::ToolResult(result) => format!("result {} {}", result.call_id, result.content),
            Block::Media(media) => format!("media {}", media.mime_type),
        })
        .collect()
}

/// The names of the calls that `action` asks to run.
fn called_names(action: Action<'_>) -> Vec<String> {
    match action {
        Action::CallTools(commit) => commit
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::ToolCall(call) => Some(call.name.clone()),
                _ => None,
            })
            .collect(),
        other => panic!("expected tool calls, got {other:?}"),
    }
}

/// An answer with two calls between text and reasoning blocks.
fn tool_answer(finish_reason: FinishReason) -> Completion {
    Completion {
        content: vec![
            Content::Text(AssistantText::new("Let me check.")),
            Content::Reasoning(Reasoning {
                text: "Two files.".to_owned(),
                replay: None,
            }),
            Content::ToolCall(ToolCall {
                call_id: "c1".to_owned(),
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
            }),
            Content::Text(AssistantText::new("And the other.")),
            Content::ToolCall(ToolCall {
                call_id: "c2".to_owned(),
                name: "write".to_owned(),
                arguments: "{}".to_owned(),
            }),
        ],
        finish_reason,
        raw_finish_reason: finish_reason.as_str().to_owned(),
        usage: Usage::default(),
    }
}

#[test]
fn tool_call_answer_asks_for_its_calls_and_the_results_and_new_input_join_the_next_request() {
    let mut context = Vec::new();
    let mut turn_state = TurnState::new(&mut context, None);
    assert!(matches!(
        turn_state.send(vec![Block::user_text("one")]),
        Action::Send(_)
    ));

    let action = turn_state.model_finished(tool_answer(FinishReason::ToolCalls), origin(), Vec::new());
    assert_eq!(called_names(action), ["read", "write"]);

    let results = vec![
        ToolResult::success("c1", "file text"),
        ToolResult::success("c2", "written"),
    ];
    let action = turn_state.tools_finished(results.into_iter().map(Finished::from).collect());
    assert!(matches!(
        action,
        Action::AfterRound {
            finish_reason: None,
            ..
        }
    ));
    assert!(matches!(
        turn_state.proceed(vec![Block::user_text("also run the tests")]),
        Action::Send(_)
    ));
    assert_eq!(
        lines(&context),
        [
            "user one",
            "assistant Let me check.",
            "reasoning Two files.",
            "call c1",
            "assistant And the other.",
            "call c2",
            "result c1 file text",
            "result c2 written",
            "user also run the tests",
        ]
    );
}

#[test]
fn stop_finish_with_tool_calls_runs_them() {
    let mut context = Vec::new();
    let mut turn_state = TurnState::new(&mut context, None);
    assert!(matches!(
        turn_state.send(vec![Block::user_text("one")]),
        Action::Send(_)
    ));

    let action = turn_state.model_finished(tool_answer(FinishReason::Stop), origin(), Vec::new());

    assert_eq!(called_names(action), ["read", "write"]);
}

#[test]
fn length_finish_runs_no_tool_and_asks_the_model_again() {
    let mut context = Vec::new();
    let mut turn_state = TurnState::new(&mut context, None);
    assert!(matches!(
        turn_state.send(vec![Block::user_text("one")]),
        Action::Send(_)
    ));

    let action = turn_state.model_finished(tool_answer(FinishReason::Length), origin(), Vec::new());
    assert!(matches!(
        action,
        Action::AfterRound {
            finish_reason: None,
            ..
        }
    ));
    assert!(matches!(turn_state.proceed(Vec::new()), Action::Send(_)));

    let not_run = "was not executed: the response hit the output token limit, so its arguments may be truncated.";
    assert_eq!(
        lines(&context),
        [
            "user one".to_owned(),
            "assistant Let me check.".to_owned(),
            "reasoning Two files.".to_owned(),
            "call c1".to_owned(),
            "assistant And the other.".to_owned(),
            "call c2".to_owned(),
            format!("error c1 Tool call \"read\" {not_run}"),
            format!("error c2 Tool call \"write\" {not_run}"),
        ]
    );
}

#[test]
fn content_filter_finish_runs_no_tool_and_ends_the_turn() {
    let mut context = Vec::new();
    let mut turn_state = TurnState::new(&mut context, None);
    assert!(matches!(
        turn_state.send(vec![Block::user_text("one")]),
        Action::Send(_)
    ));
    assert!(matches!(
        turn_state.model_finished(tool_answer(FinishReason::ContentFilter), origin(), Vec::new()),
        Action::AfterRound { .. }
    ));

    assert!(matches!(
        turn_state.proceed(Vec::new()),
        Action::Done {
            result: Ok(Outcome::Completed {
                finish_reason: FinishReason::ContentFilter
            }),
            ..
        }
    ));
    let results: Vec<(&str, bool)> = context
        .iter()
        .filter_map(|block| match block {
            Block::ToolResult(result) if result.content.ends_with("finish reason contentFilter.") => {
                Some((result.call_id.as_str(), result.is_error))
            }
            _ => None,
        })
        .collect();
    assert_eq!(results, [("c1", true), ("c2", true)]);
}

#[test]
fn cancelled_request_keeps_its_text_and_gives_each_call_an_error_result() {
    let mut context = Vec::new();
    let mut turn_state = TurnState::new(&mut context, None);
    assert!(matches!(
        turn_state.send(vec![Block::user_text("one")]),
        Action::Send(_)
    ));

    let action = turn_state.model_cancelled(vec![
        Partial::Text("Let me check.".to_owned()),
        Partial::ToolCall(ToolCall {
            call_id: "c1".to_owned(),
            name: "read".to_owned(),
            arguments: "{}".to_owned(),
        }),
    ]);

    assert!(matches!(
        action,
        Action::Done {
            result: Ok(Outcome::Cancelled),
            ..
        }
    ));
    assert_eq!(
        context,
        [
            Block::user_text("one"),
            Block::assistant_text("Let me check."),
            Block::ToolCall(ToolCall {
                call_id: "c1".to_owned(),
                name: "read".to_owned(),
                arguments: "{}".to_owned()
            }),
            Block::ToolResult(ToolResult::error(
                "c1",
                "Tool call \"read\" was not executed: the user cancelled the turn."
            )),
        ]
    );
}

// The protocol sends a commit as this JSON, and the store saves the same JSON in its log.
// A transparent error gives its cause only through `source`. The saved text must keep that cause.
#[test]
fn a_failed_turn_saves_the_causes_of_its_error() {
    let error = RoundError::Model(yuke_ai::Error::Encode(yuke_ai::EncodeError::BlobRead {
        digest: yuke_ai::Digest([0; 32]),
        source: Box::new(std::io::Error::other("the disk is gone")),
    }));

    let mut context = Vec::new();
    let mut turn_state = TurnState::new(&mut context, None);
    let Action::Done { commit, .. } = turn_state.fail(error) else {
        panic!("a failed turn did not end");
    };

    let expected = format!(
        "the blob store failed to read the attachment blob {}: the disk is gone",
        "0".repeat(64)
    );
    assert_eq!(commit.end, Some(TurnEnd::Failed { error: expected }.into()));
}

#[test]
fn a_commit_reads_back_from_its_json() {
    let head = [Block::user_text("summary")];
    let blocks = [Block::assistant_text("a")];
    let cases = [
        (
            Commit {
                replaced: Some(Replaced {
                    head: Cow::Borrowed(&head),
                    keep: 2,
                }),
                blocks: Cow::Borrowed(&blocks),
                answer: Some(Answer {
                    origin: yuke_ai::Origin {
                        model: "m".to_owned(),
                        base_url: "https://h".to_owned(),
                    },
                    usage: Usage {
                        input: Some(1),
                        output: Some(2),
                        reasoning: Some(3),
                        cache_read: Some(4),
                        cache_write: Some(5),
                    },
                    finish_reason: FinishReason::Stop,
                }),
                end: Some(Ended {
                    end: TurnEnd::Completed {
                        finish_reason: FinishReason::ToolCalls,
                    },
                    duration_ms: 1500,
                }),
                display: CommitDisplay::default(),
            },
            r#"{"replaced":{"head":[{"kind":"userText","text":"summary"}],"keep":2},"blocks":[{"kind":"assistantText","text":"a"}],"answer":{"origin":{"model":"m","baseUrl":"https://h"},"usage":{"input":1,"output":2,"reasoning":3,"cacheRead":4,"cacheWrite":5},"finishReason":"stop"},"end":{"kind":"completed","finishReason":"toolCalls","durationMs":1500}}"#,
        ),
        (
            Commit {
                replaced: None,
                blocks: Cow::Borrowed(&[]),
                answer: None,
                end: Some(
                    TurnEnd::Failed {
                        error: "the request failed".to_owned(),
                    }
                    .into(),
                ),
                display: CommitDisplay::default(),
            },
            r#"{"blocks":[],"end":{"kind":"failed","error":"the request failed","durationMs":0}}"#,
        ),
        (
            Commit {
                replaced: None,
                blocks: Cow::Borrowed(&[]),
                answer: None,
                end: Some(TurnEnd::Cancelled.into()),
                display: CommitDisplay::default(),
            },
            r#"{"blocks":[],"end":{"kind":"cancelled","durationMs":0}}"#,
        ),
        (
            Commit {
                display: CommitDisplay {
                    reasoning: vec![ReasoningDisplay {
                        block_index: 2,
                        duration_ms: 1200,
                    }],
                    calls: vec![CallDisplay {
                        block_index: 0,
                        hints: ToolHints {
                            title: Some("Read".to_owned()),
                            subject: Some(Subject {
                                argument: "path".to_owned(),
                                kind: SubjectKind::File,
                            }),
                            preview: Preview::None,
                        },
                        folder: Some("/repo".to_owned()),
                    }],
                    results: vec![ResultDisplay {
                        block_index: 1,
                        blocks: vec![
                            DisplayBlock::Markdown { text: "*a*".to_owned() },
                            DisplayBlock::Diff {
                                path: "a.rs".to_owned(),
                                patch: "@@ -1 +1 @@\n-a\n+b\n".to_owned(),
                            },
                        ],
                        duration_ms: Some(40),
                    }],
                },
                ..Commit::blocks(&[][..])
            },
            r#"{"blocks":[],"display":{"reasoning":[{"blockIndex":2,"durationMs":1200}],"calls":[{"blockIndex":0,"hints":{"title":"Read","subject":{"argument":"path","kind":"file"},"preview":"none"},"folder":"/repo"}],"results":[{"blockIndex":1,"blocks":[{"kind":"markdown","text":"*a*"},{"kind":"diff","path":"a.rs","patch":"@@ -1 +1 @@\n-a\n+b\n"}],"durationMs":40}]}}"#,
        ),
    ];
    for (commit, json) in cases {
        assert_eq!(serde_json::to_string(&commit).unwrap(), json);
        assert_eq!(serde_json::from_str::<Commit<'static>>(json).unwrap(), commit);
    }
}

#[test]
fn a_saved_end_without_a_duration_reads_as_zero() {
    let commit: Commit<'static> =
        serde_json::from_str(r#"{"blocks":[],"end":{"kind":"completed","finishReason":"stop"}}"#).unwrap();

    assert_eq!(commit.end.map(|ended| ended.duration_ms), Some(0));
}

#[test]
fn a_saved_display_without_reasoning_reads_as_empty() {
    let commit: Commit<'static> = serde_json::from_str(r#"{"blocks":[],"display":{"calls":[],"results":[]}}"#).unwrap();

    assert_eq!(commit.display.reasoning, []);
}

#[test]
fn the_answer_commit_saves_the_reasoning_durations_at_their_block_index() {
    let mut context = Vec::new();
    let mut turn_state = TurnState::new(&mut context, None);
    assert!(matches!(
        turn_state.send(vec![Block::user_text("one")]),
        Action::Send(_)
    ));

    let action = turn_state.model_finished(
        tool_answer(FinishReason::ToolCalls),
        origin(),
        vec![ReasoningDisplay {
            block_index: 1,
            duration_ms: 2500,
        }],
    );

    let Action::CallTools(commit) = action else {
        panic!("expected tool calls, got {action:?}");
    };
    assert_eq!(lines(&commit.blocks)[1], "reasoning Two files.");
    assert_eq!(
        commit.display.reasoning,
        [ReasoningDisplay {
            block_index: 1,
            duration_ms: 2500,
        }]
    );
}

#[test]
fn a_final_answer_saves_its_reasoning_durations_once() {
    let mut context = Vec::new();
    let mut turn_state = TurnState::new(&mut context, None);
    assert!(matches!(
        turn_state.send(vec![Block::user_text("one")]),
        Action::Send(_)
    ));
    let answer = Completion {
        content: vec![
            Content::Reasoning(Reasoning {
                text: "Easy.".to_owned(),
                replay: None,
            }),
            Content::Text(AssistantText::new("Done.")),
        ],
        finish_reason: FinishReason::Stop,
        raw_finish_reason: "stop".to_owned(),
        usage: Usage::default(),
    };

    let action = turn_state.model_finished(
        answer,
        origin(),
        vec![ReasoningDisplay {
            block_index: 0,
            duration_ms: 900,
        }],
    );
    let Action::AfterRound { commit, .. } = action else {
        panic!("expected the end of the round, got {action:?}");
    };
    assert_eq!(
        commit.display.reasoning,
        [ReasoningDisplay {
            block_index: 0,
            duration_ms: 900,
        }]
    );

    let Action::Done { commit, .. } = turn_state.stop() else {
        panic!("expected the end of the turn");
    };
    assert_eq!(commit.display.reasoning, []);
}

#[test]
fn the_answer_text_is_the_text_of_the_last_run_of_assistant_blocks() {
    let context = [
        Block::user_text("Go."),
        Block::assistant_text("Early."),
        Block::ToolResult(ToolResult::error("call-1", "failed")),
        Block::assistant_text("One."),
        Block::assistant_text("Two."),
        Block::ToolCall(ToolCall {
            call_id: "call-2".to_owned(),
            name: "exec".to_owned(),
            arguments: "{}".to_owned(),
        }),
        Block::ToolResult(ToolResult::error("call-2", "not run")),
    ];

    assert_eq!(answer_text(&context), "One.\nTwo.");
    assert_eq!(answer_text(&context[..1]), "");
    // An empty answer adds no block, so the input of its round ends the context.
    assert_eq!(
        answer_text(&[Block::assistant_text("Old."), Block::user_text("New.")]),
        ""
    );
}
