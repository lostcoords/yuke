//! The work of the running turn that no saved event holds yet: the draft of the answer, the tools that run, and the
//! failure that a retry waits for. A snapshot has it, so a client that joins during a turn shows the same as the others.

use tokio::time::Instant;
use yuke_protocol::{
    CommitEvent, DraftModelUpdate, LiveUpdate, ModelUpdate, RetryScheduled, SessionEvent, SessionUpdate, StoredEvent,
    ToolOutput,
};

/// The most bytes of the output of one tool that a snapshot has. The end of the output counts.
const OUTPUT_BYTES: usize = 64 * 1024;

/// The unsaved work of a session.
#[derive(Debug, Default)]
pub(crate) struct Unsaved {
    /// The updates that give the draft and the tools, in order. The text of one block and the output of one tool take
    /// one update.
    work: Vec<LiveUpdate>,
    /// The last failure of the round, until its next attempt starts, with the time when it came.
    failure: Option<(Instant, LiveUpdate)>,
}

impl Unsaved {
    /// Keep what `update` adds to the unsaved work, or drop the work that it ends.
    pub(crate) fn apply(&mut self, update: &SessionUpdate) {
        match update {
            SessionUpdate::Saved(StoredEvent {
                event: SessionEvent::Commit(CommitEvent { commit, .. }),
                ..
            }) => {
                // The commit holds the answer or the results.
                self.work.clear();
                if commit.end.is_some() {
                    self.failure = None;
                }
            }
            SessionUpdate::Saved(_) => {}
            SessionUpdate::Live(live) => match live {
                LiveUpdate::DraftStarted(_) => {
                    *self = Unsaved::default();
                    self.work.push(live.clone());
                }
                LiveUpdate::DraftCommitted(_) | LiveUpdate::DraftDiscarded(_) | LiveUpdate::TurnUnconfirmed => {
                    self.work.clear();
                }
                LiveUpdate::State(_) | LiveUpdate::Opened(_) => *self = Unsaved::default(),
                LiveUpdate::Model(update) => {
                    if !self.extend_block(update) {
                        self.work.push(live.clone());
                    }
                }
                LiveUpdate::ToolOutput(output) => self.add_output(output),
                LiveUpdate::ToolStarted(_) | LiveUpdate::ToolFinished(_) => self.work.push(live.clone()),
                LiveUpdate::RetryScheduled(_) | LiveUpdate::RoundFailed(_) => {
                    self.failure = Some((Instant::now(), live.clone()));
                }
                _ => {}
            },
        }
    }

    /// The updates for a snapshot. A scheduled retry has the rest of its wait.
    pub(crate) fn updates(&self) -> impl Iterator<Item = SessionUpdate> + '_ {
        let failure = self.failure.as_ref().map(|(at, failure)| match failure {
            LiveUpdate::RetryScheduled(retry) => {
                let waited = u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX);
                LiveUpdate::RetryScheduled(RetryScheduled {
                    after_ms: retry.after_ms.saturating_sub(waited),
                    error: retry.error.clone(),
                })
            }
            other => other.clone(),
        });
        self.work.iter().cloned().chain(failure).map(SessionUpdate::Live)
    }

    /// Whether a snapshot has what `update` tells, so a client that gets the snapshot needs no `update` from before it.
    pub(crate) fn covers(update: &SessionUpdate) -> bool {
        matches!(
            update,
            SessionUpdate::Live(
                // A replay of an old state would also end the unsaved work of the snapshot.
                LiveUpdate::State(_)
                    | LiveUpdate::DraftStarted(_)
                    | LiveUpdate::Model(_)
                    | LiveUpdate::DraftCommitted(_)
                    | LiveUpdate::DraftDiscarded(_)
                    | LiveUpdate::TurnUnconfirmed
                    | LiveUpdate::ToolStarted(_)
                    | LiveUpdate::ToolOutput(_)
                    | LiveUpdate::ToolFinished(_)
                    | LiveUpdate::RetryScheduled(_)
                    | LiveUpdate::RoundFailed(_)
            )
        )
    }

    /// Add the text of `update` to the last update of its block. `false` when that one holds no text of the same kind.
    fn extend_block(&mut self, update: &DraftModelUpdate) -> bool {
        let Some(block) = block_of(&update.event) else {
            return false;
        };
        let last = self.work.iter_mut().rev().find_map(|kept| match kept {
            LiveUpdate::Model(kept) if block_of(&kept.event) == Some(block) => Some(&mut kept.event),
            _ => None,
        });
        match (last, &update.event) {
            (Some(ModelUpdate::TextDelta(kept)), ModelUpdate::TextDelta(delta)) => kept.text.push_str(&delta.text),
            (Some(ModelUpdate::RefusalDelta(kept)), ModelUpdate::RefusalDelta(delta)) => {
                kept.text.push_str(&delta.text);
            }
            (Some(ModelUpdate::ReasoningDelta(kept)), ModelUpdate::ReasoningDelta(delta)) => {
                kept.text.push_str(&delta.text);
            }
            (Some(ModelUpdate::ToolInputDelta(kept)), ModelUpdate::ToolInputDelta(delta)) => {
                kept.text.push_str(&delta.text);
            }
            _ => return false,
        }
        true
    }

    /// Add `output` to the output of its tool, and keep the end of it.
    fn add_output(&mut self, output: &ToolOutput) {
        let known = self
            .work
            .iter()
            .position(|kept| matches!(kept, LiveUpdate::ToolOutput(kept) if kept.position == output.position));
        let index = known.unwrap_or_else(|| {
            self.work.push(LiveUpdate::ToolOutput(ToolOutput {
                position: output.position,
                text: String::new(),
            }));
            self.work.len() - 1
        });
        let LiveUpdate::ToolOutput(ToolOutput { text, .. }) = &mut self.work[index] else {
            return;
        };
        let end = end_of(&output.text);
        if end.len() < output.text.len() {
            text.clear();
        }
        text.push_str(end);
        // The cut waits for twice the size, so a long output does not move its text at each update.
        if text.len() > 2 * OUTPUT_BYTES {
            let cut = text.len() - end_of(text).len();
            text.drain(..cut);
        }
    }
}

/// The last [`OUTPUT_BYTES`] of `text`, from the start of a character.
fn end_of(text: &str) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(OUTPUT_BYTES))..]
}

/// The block that `event` belongs to, or `None` for an event of the whole response.
fn block_of(event: &ModelUpdate) -> Option<u32> {
    match event {
        ModelUpdate::BlockStarted(update) => Some(update.block_id),
        ModelUpdate::TextDelta(update) => Some(update.block_id),
        ModelUpdate::RefusalDelta(update) => Some(update.block_id),
        ModelUpdate::ReasoningDelta(update) => Some(update.block_id),
        ModelUpdate::ReasoningSectionStarted(update) => Some(update.block_id),
        ModelUpdate::ToolInputDelta(update) => Some(update.block_id),
        ModelUpdate::BlockStopped(update) => Some(update.block_id),
        ModelUpdate::ResponseCompleted(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use yuke_protocol::{
        BlockPosition, DraftDiscardReason, DraftDiscarded, DraftId, DraftStarted, EventNumber, TextDelta,
    };

    use super::*;

    fn output(block_index: usize, text: &str) -> SessionUpdate {
        SessionUpdate::Live(LiveUpdate::ToolOutput(ToolOutput {
            position: BlockPosition {
                event_number: EventNumber(3),
                block_index,
            },
            text: text.to_owned(),
        }))
    }

    #[test]
    fn each_tool_keeps_its_own_output_and_the_end_of_a_long_one() {
        let mut unsaved = Unsaved::default();
        unsaved.apply(&output(0, "a"));
        unsaved.apply(&output(1, "x"));
        unsaved.apply(&output(0, "b"));
        assert_eq!(unsaved.updates().collect::<Vec<_>>(), [output(0, "ab"), output(1, "x")]);

        // Each character has three bytes, so a cut at any byte would break one.
        for _ in 0..10 {
            unsaved.apply(&output(1, &"語".repeat(10_000)));
        }
        unsaved.apply(&output(1, "end"));
        let Some(SessionUpdate::Live(LiveUpdate::ToolOutput(long))) = unsaved.updates().last() else {
            panic!("no output");
        };
        assert!(
            long.text.ends_with("end") && long.text.len() <= 2 * OUTPUT_BYTES + 30_000,
            "{}",
            long.text.len()
        );
    }

    #[test]
    fn one_large_output_keeps_only_its_end() {
        let mut unsaved = Unsaved::default();
        unsaved.apply(&output(0, "before"));
        unsaved.apply(&output(0, &format!("start{}end", "x".repeat(5 * OUTPUT_BYTES))));

        let kept = output(0, &format!("{}end", "x".repeat(OUTPUT_BYTES - 3)));
        assert!(unsaved.updates().eq([kept]));
    }

    #[tokio::test(start_paused = true)]
    async fn a_retry_shows_the_rest_of_its_wait_until_the_next_attempt_starts() {
        let retry = |after_ms| {
            SessionUpdate::Live(LiveUpdate::RetryScheduled(RetryScheduled {
                after_ms,
                error: "overloaded".to_owned(),
            }))
        };
        let mut unsaved = Unsaved::default();
        unsaved.apply(&retry(4000));
        tokio::time::advance(std::time::Duration::from_millis(1500)).await;
        assert_eq!(unsaved.updates().collect::<Vec<_>>(), [retry(2500)]);

        let started = SessionUpdate::Live(LiveUpdate::DraftStarted(DraftStarted {
            draft_id: DraftId::generate(),
        }));
        unsaved.apply(&started);
        assert_eq!(unsaved.updates().collect::<Vec<_>>(), [started]);
    }

    #[test]
    fn a_draft_that_ends_leaves_nothing() {
        let draft_id = DraftId::generate();
        let mut unsaved = Unsaved::default();
        unsaved.apply(&SessionUpdate::Live(LiveUpdate::DraftStarted(DraftStarted {
            draft_id,
        })));
        unsaved.apply(&SessionUpdate::Live(LiveUpdate::Model(DraftModelUpdate {
            draft_id,
            event: ModelUpdate::TextDelta(TextDelta {
                block_id: 0,
                text: "half".to_owned(),
            }),
        })));
        unsaved.apply(&SessionUpdate::Live(LiveUpdate::DraftDiscarded(DraftDiscarded {
            draft_id,
            reason: DraftDiscardReason::Failed,
        })));
        assert_eq!(unsaved.updates().count(), 0);
    }
}
