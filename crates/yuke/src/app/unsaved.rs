//! The work of the running turn that no saved event holds yet: the draft of the answer, and the tools that run. A snapshot
//! has it, so a client that joins during a turn shows the same as the others.

use yuke_protocol::{
    DraftModelUpdate, LiveUpdate, ModelUpdate, SessionEvent, SessionUpdate, StateUpdate, StoredEvent, ToolOutput,
};

/// The most bytes of the output of one tool that a snapshot has. The end of the output counts.
const OUTPUT_BYTES: usize = 64 * 1024;

/// The updates that give the unsaved work, in order. The text of one block and the output of one tool take one update.
#[derive(Debug, Default)]
pub(crate) struct Unsaved(Vec<LiveUpdate>);

impl Unsaved {
    /// Keep what `update` adds to the unsaved work, or drop the work that it ends.
    pub(crate) fn apply(&mut self, update: &SessionUpdate) {
        match update {
            // The commit holds the answer or the results.
            SessionUpdate::Saved(StoredEvent {
                event: SessionEvent::Commit(_),
                ..
            }) => self.0.clear(),
            SessionUpdate::Saved(_) => {}
            SessionUpdate::Live(live) => match live {
                LiveUpdate::DraftStarted(_) => {
                    self.0.clear();
                    self.0.push(live.clone());
                }
                LiveUpdate::DraftCommitted(_) | LiveUpdate::DraftDiscarded(_) | LiveUpdate::TurnUnconfirmed => {
                    self.0.clear();
                }
                LiveUpdate::State(StateUpdate { .. }) | LiveUpdate::Opened(_) => self.0.clear(),
                LiveUpdate::Model(update) => {
                    if !self.extend_block(update) {
                        self.0.push(live.clone());
                    }
                }
                LiveUpdate::ToolOutput(output) => self.add_output(output),
                LiveUpdate::ToolStarted(_) | LiveUpdate::ToolFinished(_) => self.0.push(live.clone()),
                _ => {}
            },
        }
    }

    /// The updates for a snapshot.
    pub(crate) fn updates(&self) -> impl Iterator<Item = SessionUpdate> + '_ {
        self.0.iter().cloned().map(SessionUpdate::Live)
    }

    /// Whether a snapshot has what `update` tells, so a client that gets the snapshot needs no `update` from before it.
    pub(crate) fn covers(update: &SessionUpdate) -> bool {
        matches!(
            update,
            SessionUpdate::Live(
                LiveUpdate::DraftStarted(_)
                    | LiveUpdate::Model(_)
                    | LiveUpdate::DraftCommitted(_)
                    | LiveUpdate::DraftDiscarded(_)
                    | LiveUpdate::TurnUnconfirmed
                    | LiveUpdate::ToolStarted(_)
                    | LiveUpdate::ToolOutput(_)
                    | LiveUpdate::ToolFinished(_)
            )
        )
    }

    /// Add the text of `update` to the last update of its block. `false` when that one holds no text of the same kind.
    fn extend_block(&mut self, update: &DraftModelUpdate) -> bool {
        let Some(block) = block_of(&update.event) else {
            return false;
        };
        let last = self.0.iter_mut().rev().find_map(|kept| match kept {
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
        let kept = self.0.iter_mut().find_map(|kept| match kept {
            LiveUpdate::ToolOutput(kept) if kept.position == output.position => Some(&mut kept.text),
            _ => None,
        });
        let Some(text) = kept else {
            self.0.push(LiveUpdate::ToolOutput(output.clone()));
            return;
        };
        text.push_str(&output.text);
        // The cut waits for twice the size, so a long output does not move its text at each update.
        if text.len() > 2 * OUTPUT_BYTES {
            let cut = text.ceil_char_boundary(text.len() - OUTPUT_BYTES);
            text.drain(..cut);
        }
    }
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
