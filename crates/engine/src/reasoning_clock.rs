//! The duration of each reasoning block of one attempt, measured from the times of its events.

use std::time::{Duration, Instant};

use yuke_ai::{BlockId, Event, StartedBlock};

use crate::turn_state::{ReasoningDisplay, duration_ms};

/// Measures the reasoning blocks of one attempt. Each gap between two events belongs to the block of the earlier event,
/// and the duration of a block is the sum of its gaps. A stream can stop a reasoning block only at the end of the
/// response, or mix it with answer text, so the time from its start to its stop can hold answer time.
#[derive(Debug, Default)]
pub(crate) struct ReasoningClock {
    /// One entry per started block, by block id.
    blocks: Vec<Measured>,
    /// The block of the last event, and the time of that event.
    last: Option<(BlockId, Instant)>,
}

/// The facts of one block that the clock keeps.
#[derive(Debug)]
struct Measured {
    reasoning: bool,
    stopped: bool,
    duration: Duration,
}

impl ReasoningClock {
    /// Take `event`, which arrived at `at`.
    pub(crate) fn event(&mut self, event: &Event<'_>, at: Instant) {
        if let Some((block, since)) = self.last {
            let measured = &mut self.blocks[block as usize];
            if measured.reasoning {
                measured.duration += at.saturating_duration_since(since);
            }
        }
        let block = match event {
            Event::BlockStarted(started) => {
                self.blocks.push(Measured {
                    reasoning: started.content == StartedBlock::Reasoning,
                    stopped: false,
                    duration: Duration::ZERO,
                });
                started.block
            }
            Event::TextDelta(delta)
            | Event::RefusalDelta(delta)
            | Event::ReasoningDelta(delta)
            | Event::ToolInputDelta(delta) => delta.block,
            Event::ReasoningSectionStarted(block) => *block,
            Event::BlockStopped(stopped) => {
                self.blocks[stopped.block as usize].stopped = true;
                stopped.block
            }
            Event::Done(_) => return,
        };
        self.last = Some((block, at));
    }

    /// The duration of each reasoning block of the completion, by the index of the block in the completion. A
    /// completion holds the stopped blocks in start order.
    pub(crate) fn durations(&self) -> Vec<ReasoningDisplay> {
        self.blocks
            .iter()
            .filter(|measured| measured.stopped)
            .enumerate()
            .filter(|(_, measured)| measured.reasoning)
            .map(|(block_index, measured)| ReasoningDisplay {
                block_index,
                duration_ms: duration_ms(measured.duration),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
