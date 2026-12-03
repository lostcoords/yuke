use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use yuke_ai::ToolCall;
use yuke_ai::scripted::{ScriptedTransport, cut_reply, text_reply, tool_reply};
use yuke_engine::{
    CallDisplay, CancellationToken, CommitDisplay, DisplayBlock, Driver, Hooks, NoWait, Observer, Preview,
    ResultDisplay, Subject, SubjectKind, Tool, ToolContent, ToolContext, ToolDecision, ToolHints, ToolOutcome, Toolset,
    TurnEvent,
};
use yuke_testing::{definition, model};

use crate::support::{Replay, block_on};

/// The hints of the tool `show`.
fn hints() -> ToolHints {
    ToolHints {
        title: Some("Show".to_owned()),
        subject: Some(Subject {
            argument: "path".to_owned(),
            kind: SubjectKind::File,
        }),
        preview: Preview::Tail,
    }
}

fn shown(text: &str) -> DisplayBlock {
    DisplayBlock::Markdown { text: text.to_owned() }
}

/// `results` without their durations, because a measured duration changes between runs. Each result must have one.
fn without_durations(results: &[ResultDisplay]) -> Vec<ResultDisplay> {
    results
        .iter()
        .map(|result| {
            assert!(result.duration_ms.is_some(), "{result:?}");
            ResultDisplay {
                duration_ms: None,
                ..result.clone()
            }
        })
        .collect()
}

/// A tool with hints that answers "ok" and shows `*shown*`. With a token, it cancels the turn before it returns.
struct Show(Option<CancellationToken>);

#[async_trait(?Send)]
impl Tool for Show {
    fn hints(&self) -> ToolHints {
        hints()
    }

    async fn call(
        &self,
        _arguments: &str,
        _context: &ToolContext<'_>,
    ) -> Result<ToolContent, Box<dyn std::error::Error + Send + Sync>> {
        if let Some(token) = &self.0 {
            token.cancel();
        }
        Ok(ToolContent {
            display: vec![shown("*shown*")],
            ..ToolContent::from("ok")
        })
    }
}

/// The toolset with `show`, run in `/repo`.
fn toolset(tool: Show) -> Toolset {
    let mut toolset = Toolset::new();
    toolset.add(definition("show"), tool).unwrap();
    toolset.set_folder("/repo");
    toolset
}

/// An observer that keeps the display of each finish.
#[derive(Default)]
struct Shows(Mutex<Vec<(String, Vec<DisplayBlock>)>>);

impl Observer for Shows {
    fn event(&self, event: &TurnEvent<'_>) {
        if let TurnEvent::ToolFinished { result, display, .. } = event {
            self.0.lock().unwrap().push((result.call_id.clone(), display.to_vec()));
        }
    }
}

// The answer commit holds the calls, so their hints come before any call runs. A name that no tool has gets the
// default hints.
#[test]
fn the_answer_saves_the_hints_and_the_folder_of_each_call_and_the_results_save_their_display() {
    let transport = ScriptedTransport::new([
        tool_reply(&[("c1", "show", r#"{"path":"a"}"#), ("c2", "missing", "{}")]),
        text_reply("done"),
    ]);
    let model = model();
    let toolset = toolset(Show(None));
    let journal = Replay::default();
    let shows = Shows::default();
    let driver = Driver::new(&transport, &model, &NoWait).toolset(&toolset);

    block_on(
        driver
            .turn(&mut Vec::new(), Vec::new())
            .journal(&journal)
            .observer(&shows)
            .run(),
    )
    .unwrap();

    let saved = journal.saved();
    let call = |block_index, hints| CallDisplay {
        block_index,
        hints,
        folder: Some("/repo".to_owned()),
    };
    assert_eq!(
        saved[0].display,
        CommitDisplay {
            reasoning: Vec::new(),
            calls: vec![call(0, hints()), call(1, ToolHints::default())],
            results: Vec::new(),
        }
    );
    assert_eq!(saved[1].display.calls, []);
    assert_eq!(
        without_durations(&saved[1].display.results),
        [ResultDisplay {
            block_index: 0,
            blocks: vec![shown("*shown*")],
            duration_ms: None,
        }]
    );
    assert!(saved[2..].iter().all(|commit| commit.display.is_empty()));
    assert_eq!(
        *shows.0.lock().unwrap(),
        [("c1".to_owned(), vec![shown("*shown*")]), ("c2".to_owned(), Vec::new())]
    );
}

/// Hooks that replace the display of each result.
struct Replace;

#[async_trait(?Send)]
impl Hooks for Replace {
    async fn after_tool(&self, _call: &ToolCall, outcome: &ToolOutcome) -> Option<ToolOutcome> {
        Some(ToolOutcome {
            result: outcome.result.clone(),
            display: vec![shown("*redacted*")],
        })
    }
}

#[test]
fn a_replacement_of_after_tool_replaces_the_display() {
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "show", "{}")]), text_reply("done")]);
    let model = model();
    let toolset = toolset(Show(None));
    let journal = Replay::default();
    let driver = Driver::new(&transport, &model, &NoWait)
        .toolset(&toolset)
        .hooks(&Replace);

    block_on(driver.turn(&mut Vec::new(), Vec::new()).journal(&journal).run()).unwrap();

    assert_eq!(
        without_durations(&journal.saved()[1].display.results),
        [ResultDisplay {
            block_index: 0,
            blocks: vec![shown("*redacted*")],
            duration_ms: None,
        }]
    );
}

// The cancel ends the turn after the call, so the end commit holds the result and its display.
#[test]
fn a_turn_cancelled_during_a_call_keeps_the_display_in_its_end_commit() {
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "show", "{}")])]);
    let model = model();
    let token = CancellationToken::new();
    let toolset = toolset(Show(Some(token.clone())));
    let journal = Replay::default();
    let driver = Driver::new(&transport, &model, &NoWait).toolset(&toolset);

    block_on(
        driver
            .turn(&mut Vec::new(), Vec::new())
            .journal(&journal)
            .cancellation_token(token)
            .run(),
    )
    .unwrap();

    let end = journal.saved().pop().unwrap();
    assert!(end.end.is_some());
    assert_eq!(
        without_durations(&end.display.results),
        [ResultDisplay {
            block_index: 0,
            blocks: vec![shown("*shown*")],
            duration_ms: None,
        }]
    );
}

// A call that the output limit cut never runs, but the transcript still shows it with the hints of its tool.
#[test]
fn a_call_that_never_runs_still_saves_its_hints() {
    let transport = ScriptedTransport::new([cut_reply(&[("c1", "show", "{}")]), text_reply("done")]);
    let model = model();
    let toolset = toolset(Show(None));
    let journal = Replay::default();
    let driver = Driver::new(&transport, &model, &NoWait).toolset(&toolset);

    block_on(driver.turn(&mut Vec::new(), Vec::new()).journal(&journal).run()).unwrap();

    let calls: Vec<_> = journal
        .saved()
        .into_iter()
        .flat_map(|commit| commit.display.calls)
        .collect();
    assert_eq!(
        calls,
        [CallDisplay {
            block_index: 0,
            hints: hints(),
            folder: Some("/repo".to_owned()),
        }]
    );
}

/// The shortest duration in milliseconds of the tool `Slow`.
const SLOW_MS: u64 = 20;

/// A tool without a display that runs for `SLOW_MS`.
struct Slow;

#[async_trait(?Send)]
impl Tool for Slow {
    async fn call(
        &self,
        _arguments: &str,
        _context: &ToolContext<'_>,
    ) -> Result<ToolContent, Box<dyn std::error::Error + Send + Sync>> {
        std::thread::sleep(Duration::from_millis(SLOW_MS));
        Ok(ToolContent::from("ok"))
    }
}

/// An observer that keeps the duration of each finish.
#[derive(Default)]
struct Durations(Mutex<Vec<Option<Duration>>>);

impl Observer for Durations {
    fn event(&self, event: &TurnEvent<'_>) {
        if let TurnEvent::ToolFinished { duration, .. } = event {
            self.0.lock().unwrap().push(*duration);
        }
    }
}

// A result without display blocks also needs its row, because the row holds the duration.
#[test]
fn a_call_that_ran_reports_and_saves_its_duration() {
    let transport = ScriptedTransport::new([tool_reply(&[("c1", "slow", "{}")]), text_reply("done")]);
    let model = model();
    let mut toolset = Toolset::new();
    toolset.add(definition("slow"), Slow).unwrap();
    let journal = Replay::default();
    let durations = Durations::default();
    let driver = Driver::new(&transport, &model, &NoWait).toolset(&toolset);

    block_on(
        driver
            .turn(&mut Vec::new(), Vec::new())
            .journal(&journal)
            .observer(&durations)
            .run(),
    )
    .unwrap();

    let [Some(reported)] = durations.0.lock().unwrap()[..] else {
        panic!("{:?}", durations.0);
    };
    assert!(reported >= Duration::from_millis(SLOW_MS), "{reported:?}");
    let results = &journal.saved()[1].display.results;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].blocks, [] as [DisplayBlock; 0]);
    assert!(results[0].duration_ms >= Some(SLOW_MS), "{results:?}");
}

/// Hooks that decide about each call before it starts.
enum Before {
    Allow,
    Deny,
    Cancel(CancellationToken),
}

#[async_trait(?Send)]
impl Hooks for Before {
    async fn before_tool(&self, _call: &ToolCall) -> ToolDecision {
        match self {
            Before::Allow => ToolDecision::Run,
            Before::Deny => ToolDecision::Deny("no".to_owned()),
            Before::Cancel(token) => {
                token.cancel();
                ToolDecision::Run
            }
        }
    }
}

/// Run one call of `name` with `hooks` and `token`, and assert that the call has no duration.
fn assert_no_duration(name: &str, hooks: &Before, token: CancellationToken) {
    let transport = ScriptedTransport::new([tool_reply(&[("c1", name, "{}")]), text_reply("done")]);
    let model = model();
    let mut toolset = Toolset::new();
    toolset.add(definition("slow"), Slow).unwrap();
    let journal = Replay::default();
    let durations = Durations::default();
    let driver = Driver::new(&transport, &model, &NoWait).toolset(&toolset).hooks(hooks);

    block_on(
        driver
            .turn(&mut Vec::new(), Vec::new())
            .journal(&journal)
            .observer(&durations)
            .cancellation_token(token)
            .run(),
    )
    .unwrap();

    assert_eq!(*durations.0.lock().unwrap(), [None]);
    let results: Vec<_> = journal
        .saved()
        .into_iter()
        .flat_map(|commit| commit.display.results)
        .collect();
    assert_eq!(results, []);
}

#[test]
fn a_denied_call_has_no_duration() {
    assert_no_duration("slow", &Before::Deny, CancellationToken::new());
}

#[test]
fn a_call_cancelled_before_it_starts_has_no_duration() {
    let token = CancellationToken::new();
    assert_no_duration("slow", &Before::Cancel(token.clone()), token);
}

#[test]
fn a_call_of_an_unknown_tool_has_no_duration() {
    assert_no_duration("missing", &Before::Allow, CancellationToken::new());
}

// The observer gets each event between the reads of the stream, so a wait in the observer makes the thought last.
#[test]
fn the_answer_saves_how_long_the_model_spent_on_each_thought() {
    let reply = [
        r#"{"type":"message_start","message":{"usage":{"input_tokens":0}}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Easy."}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Done."}}"#,
        r#"{"type":"content_block_stop","index":1}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}"#,
        r#"{"type":"message_stop"}"#,
    ]
    .map(|json| format!("data: {json}\n\n"))
    .concat();
    let transport = ScriptedTransport::new([reply]);
    let model = model();
    let journal = Replay::default();
    let driver = Driver::new(&transport, &model, &NoWait);

    block_on(
        driver
            .turn(&mut Vec::new(), vec![yuke_ai::Block::user_text("go")])
            .journal(&journal)
            .observer(&|event: &TurnEvent<'_>| {
                if matches!(event, TurnEvent::Model(yuke_ai::Event::ReasoningDelta(_))) {
                    std::thread::sleep(Duration::from_millis(30));
                }
            })
            .run(),
    )
    .unwrap();

    let saved = journal.saved();
    let answer = saved.iter().find(|commit| commit.answer.is_some()).unwrap();
    let [thought] = answer.display.reasoning.as_slice() else {
        panic!("expected one thought, got {:?}", answer.display.reasoning);
    };
    assert_eq!(thought.block_index, 0);
    assert!(matches!(answer.blocks[0], yuke_ai::Block::Reasoning(_)));
    // The text block starts after the stop, so its time does not count.
    assert!((30..1000).contains(&thought.duration_ms), "{thought:?}");
}
