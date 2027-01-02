//! Local observations only. No telemetry enters the journal, snapshots, or voting decisions.
use super::*;
use std::time::Instant;

/// Process-lifetime counters. Each observed parent has exactly one outcome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Participation {
    pub included: u64,
    pub omitted_after_vote: u64,
    pub omitted_before_vote: u64,
    pub omitted_other_vote: u64,
    pub late_votes_accepted: u64,
    pub catch_up_deferred: u64,
    pub catch_up_blocks: u64,
    pub catch_up_included: u64,
    pub catch_up_omitted: u64,
}

#[derive(Default)]
pub(super) struct Observer {
    pub(super) totals: Participation,
    started: Option<Instant>,
    last_vote: Option<(u32, [u8; 32])>,
    pending: Option<Parent>,
}

// The child decides participation. Keep the parent's seat even if the local
// validator leaves or moves seats before the child arrives.
struct Parent {
    height: u64,
    seat: ValidatorId,
    source: &'static str,
    vote: Option<(u32, [u8; 32])>,
    finished: Instant,
}

impl ConsensusEngine {
    pub fn participation(&self) -> Participation {
        self.observer.totals
    }
}

impl Observer {
    pub(super) fn start(&mut self) {
        self.started = Some(Instant::now());
        self.last_vote = None;
    }

    pub(super) fn reset_window(&mut self) {
        self.pending = None;
        self.started = None;
        self.last_vote = None;
    }

    pub(super) fn signed(&mut self, vote: &Vote) {
        self.last_vote = Some((vote.round, vote.block_hash));
        tracing::debug!(target: "qubit_participation", height=vote.height, round=vote.round,
            seat=vote.validator, nil=vote.block_hash == [0;32], elapsed_us=self.elapsed_us(),
            "local precommit signed");
    }

    pub(super) fn elapsed_us(&self) -> Option<u64> {
        self.started.map(|t| t.elapsed().as_micros() as u64)
    }

    pub(super) fn late(&mut self, vote: &Vote) {
        if let Some(parent) = &self.pending {
            self.totals.late_votes_accepted += 1;
            tracing::debug!(target: "qubit_participation", height=vote.height, round=vote.round,
                seat=vote.validator, after_finality_us=parent.finished.elapsed().as_micros() as u64,
                "late precommit accepted");
        }
    }

    pub(super) fn finalized(
        &mut self,
        block: &Block,
        state: &StateMachine,
        seat: Option<ValidatorId>,
        source: &'static str,
    ) {
        let height = block.header.height;
        let finished = Instant::now();
        if let Some(parent) = self.pending.take() {
            // Mirror staking's same-window check. The commit spanning two
            // validator sets is deliberately excluded from missed_blocks.
            if parent.height.checked_add(1) == Some(height) {
                if let (Some(a), Some(b)) = (
                    state.active_set_at(parent.height),
                    state.active_set_at(height),
                ) {
                    if a.start_height == b.start_height {
                        self.account(parent, block, a.start_height);
                    }
                }
            }
        }
        if let Some(seat) = seat {
            tracing::debug!(target: "qubit_participation", height, seat, source,
                elapsed_us=self.elapsed_us(), signatures=block.commit_precommits.len(),
                "local finalization");
            self.pending = Some(Parent {
                height,
                seat,
                source,
                vote: self.last_vote.take(),
                finished,
            });
        }
    }

    fn account(&mut self, parent: Parent, child: &Block, epoch_start: u64) {
        let votes = &child.last_commit_precommits;
        let Some(first) = votes.first() else { return };
        let round = first.vote.round;
        let included = votes.iter().any(|v| v.vote.validator == parent.seat);
        // These are subsets of the ordinary outcomes, never additional votes.
        if parent.source == "catch_up" {
            if included {
                self.totals.catch_up_included += 1;
            } else {
                self.totals.catch_up_omitted += 1;
            }
        }
        let outcome = if included {
            self.totals.included += 1;
            "included"
        } else if parent.vote == Some((round, child.header.prev_hash)) {
            self.totals.omitted_after_vote += 1;
            "omitted_after_vote"
        } else if parent.vote.is_none() {
            self.totals.omitted_before_vote += 1;
            "omitted_before_vote"
        } else {
            // Nil, different hash or different round: don't infer a delivery failure.
            self.totals.omitted_other_vote += 1;
            "omitted_other_vote"
        };
        tracing::debug!(target: "qubit_participation",height=parent.height,epoch_start,
            seat=parent.seat,source=parent.source,round,child_proposer=child.header.proposer,
            signatures=votes.len(),outcome,"validator participation");
    }
}
