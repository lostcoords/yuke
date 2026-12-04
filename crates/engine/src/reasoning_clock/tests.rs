use std::time::{Duration, Instant};

use yuke_ai::{
    BlockId, BlockResult, BlockStarted, BlockStopped, Delta, Done, Event, FinishReason, StartedBlock, Usage,
};

use super::ReasoningClock;
use crate::turn_state::ReasoningDisplay;

/// Feed `events` to a new clock, each at its second after a fixed start, and return the durations.
fn measure(events: &[(u64, Event<'_>)]) -> Vec<ReasoningDisplay> {
    let start = Instant::now();
    let mut clock = ReasoningClock::default();
    for (second, event) in events {
        clock.event(event, start + Duration::from_secs(*second));
    }
    clock.durations()
}

fn thought(block_index: usize, duration_ms: u64) -> ReasoningDisplay {
    ReasoningDisplay {
        block_index,
        duration_ms,
    }
}

fn started(block: BlockId, content: StartedBlock<'static>) -> Event<'static> {
    Event::BlockStarted(BlockStarted { block, content })
}

fn reasoning_delta(block: BlockId) -> Event<'static> {
    Event::ReasoningDelta(Delta { block, text: "think" })
}

fn text_delta(block: BlockId) -> Event<'static> {
    Event::TextDelta(Delta { block, text: "answer" })
}

fn stopped(block: BlockId, result: BlockResult<'static>) -> Event<'static> {
    Event::BlockStopped(BlockStopped { block, result })
}

fn done() -> Event<'static> {
    Event::Done(Done {
        finish_reason: FinishReason::Stop,
        raw_finish_reason: "stop",
        usage: Usage::default(),
    })
}

#[test]
fn a_thought_lasts_from_its_start_to_its_stop() {
    let durations = measure(&[
        (1, started(0, StartedBlock::Reasoning)),
        (3, reasoning_delta(0)),
        (6, stopped(0, BlockResult::Reasoning(None))),
        (6, started(1, StartedBlock::Text)),
        (9, text_delta(1)),
        (9, stopped(1, BlockResult::Text(None))),
        (10, done()),
    ]);

    assert_eq!(durations, [thought(0, 5000)]);
}

#[test]
fn a_thought_that_stops_at_the_end_of_the_response_ends_when_the_answer_starts() {
    // The OpenAI chat dialect stops every block at `[DONE]`.
    let durations = measure(&[
        (0, started(0, StartedBlock::Reasoning)),
        (4, reasoning_delta(0)),
        (5, started(1, StartedBlock::Text)),
        (20, text_delta(1)),
        (30, stopped(0, BlockResult::Reasoning(None))),
        (30, stopped(1, BlockResult::Text(None))),
        (30, done()),
    ]);

    assert_eq!(durations, [thought(0, 5000)]);
}

#[test]
fn a_thought_that_mixes_with_the_answer_counts_only_its_own_gaps() {
    let durations = measure(&[
        (0, started(0, StartedBlock::Reasoning)),
        (2, started(1, StartedBlock::Text)),
        (5, reasoning_delta(0)),
        (6, text_delta(1)),
        (9, stopped(0, BlockResult::Reasoning(None))),
        (9, stopped(1, BlockResult::Text(None))),
        (9, done()),
    ]);

    assert_eq!(durations, [thought(0, 3000)]);
}

#[test]
fn a_dropped_block_moves_the_index_of_a_later_thought() {
    // A tool call cut off in its arguments never stops, so the completion leaves it out.
    let durations = measure(&[
        (0, started(0, StartedBlock::Text)),
        (1, stopped(0, BlockResult::Text(None))),
        (1, started(1, StartedBlock::ToolCall { name: "read" })),
        (2, started(2, StartedBlock::Reasoning)),
        (4, stopped(2, BlockResult::Reasoning(None))),
        (4, done()),
    ]);

    assert_eq!(durations, [thought(1, 2000)]);
}
