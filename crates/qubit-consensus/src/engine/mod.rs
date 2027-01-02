//! BFT consensus engine, split into focused submodules.
//!
//! The engine is a simplified Tendermint-style state machine. To keep any one
//! file from becoming a god file, its behavior is partitioned by concern while
//! all state lives in the single [`ConsensusEngine`] struct defined here:
//!
//! - [`liveness`]  — periodic tick, timeouts, validator presence, halt floor.
//! - [`mempool`]   — transaction intake and block-body assembly.
//! - [`rounds`]    — round/height transitions, proposal signing, rebroadcast.
//! - [`proposal`]  — inbound message routing, proposal handling, vote casting.
//! - [`voting`]    — vote recording, equivocation evidence, quorum accounting.
//! - [`finalize`]  — precommit/commit, finalization, catch-up application.
//!
//! Persistence is deliberately NOT a consensus concern: the engine emits a
//! finalized [`ChainSnapshot`] with each finalization event and the node layer
//! (which owns the durable store) writes it. This keeps consensus free of any
//! storage dependency.
//!
//! Child modules can access the struct's private fields (Rust makes ancestor
//! private items visible to descendants); cross-module helper methods are
//! `pub(crate)` so siblings can call them without widening the public API.

mod clock;
mod finalize;
mod journal;
mod liveness;
pub(crate) mod mempool;
mod participation;
pub use participation::Participation;
mod proposal;
mod rounds;
use rounds::FutureMessages;
#[cfg(test)]
mod view_tests;
mod voting;

#[cfg(test)]
mod sim;
#[cfg(test)]
mod sim_byzantine;
#[cfg(test)]
mod sim_latency;
#[cfg(test)]
mod sim_membership;
#[cfg(test)]
mod sim_scenarios;
#[cfg(test)]
mod tests;

// Re-exported for use across the engine submodules (and tests) via `use super::*`.
pub(crate) use std::collections::{HashMap, HashSet};

pub(crate) use qubit_crypto::DsaKeypair;

pub use journal::VoteJournal;
pub(crate) use qubit_core::block::{Block, BlockHeader};
pub(crate) use qubit_core::evidence::{EquivocationEvidence, MAX_EVIDENCE_PER_BLOCK};
pub(crate) use qubit_core::snapshot::ChainSnapshot;
pub(crate) use qubit_core::state::StateMachine;
pub(crate) use qubit_core::transaction::SignedTransaction;

pub(crate) use qubit_core::protocol::STAKING_VERSION;
pub(crate) use qubit_core::validator::min_active_validator_floor;
pub(crate) use qubit_core::validator_keys as keys;
pub(crate) use qubit_core::Amount;
pub(crate) use qubit_core::ValidatorSetKeys;
pub(crate) use qubit_core::ValidatorView;

pub(crate) use crate::message::{ConsensusMessage, SignedProposal, SignedVote, Vote, VoteType};
pub(crate) use crate::signing;
#[cfg(test)]
pub(crate) use crate::validator::VALIDATOR_COUNT;
pub(crate) use crate::validator::{ValidatorId, ValidatorSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsensusStep {
    Propose,
    Prevote,
    Precommit,
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugView {
    pub live_height: u64,
    pub round: u32,
    pub step: ConsensusStep,
    pub mempool_len: u32,
    pub finalized_height: u64,
    pub has_proposal: bool,
    pub proposal_txs: u32,
    pub prevote_count: u32,
    pub precommit_count: u32,
    pub block_prevotes: u32,
    pub nil_prevotes: u32,
    pub block_precommits: u32,
    pub nil_precommits: u32,
    pub absent_count: u16,
    pub active_count: u16,
    pub min_active_floor: u16,
    pub halted_insufficient_validators: bool,
    pub quorum: u16,
    pub expected_proposer: ValidatorId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsensusEvent {
    Broadcast(ConsensusMessage),
    /// A block was finalized. Carries the durable [`ChainSnapshot`] captured at
    /// finalization (before any evidence is drained into the next proposal) so
    /// the node layer can persist block + snapshot atomically without the engine
    /// depending on storage.
    Finalized {
        height: u64,
        block: Block,
        snapshot: ChainSnapshot,
    },
    EnterRound {
        height: u64,
        round: u32,
    },
}

/// Simplified Tendermint-style BFT state machine for Milestone 1.
pub struct ConsensusEngine {
    pub validator: ValidatorId,
    signing_key: DsaKeypair,
    staged_signer: Option<DsaKeypair>,
    validator_set: ValidatorSetKeys,
    /// The validators of the current height, as votes are read against them.
    /// Replaced at every height, because under staking the set changes by epoch.
    view: ValidatorView,
    // Build the v8 order only on retries. Even a far-future round costs
    // at most one permutation per height, independent of the round number.
    retry_order: std::sync::OnceLock<Vec<ValidatorId>>,
    /// Whether this node holds a seat at the current height. Always true before
    /// staking; afterwards a node that has not been picked into the set follows
    /// the chain without voting or proposing.
    is_member: bool,
    /// A node that was never a genesis validator. It has no seat before
    /// staking, and afterwards only the one the registry gives it.
    outsider: bool,
    own_key: [u8; qubit_crypto::DSA_PUBKEY_LEN],
    height: u64,
    round: u32,
    step: ConsensusStep,
    locked_round: Option<u32>,
    locked_block_hash: Option<[u8; 32]>,
    /// Body of the locked block, kept so a locked validator can re-propose it
    /// when it is the proposer. `None` after a restart until the block is seen
    /// again; the lock itself survives through the signing journal.
    locked_block: Option<Block>,
    valid_block_hash: Option<[u8; 32]>,
    proposal: Option<Block>,
    prevotes: HashMap<ValidatorId, Vote>,
    precommits: HashMap<ValidatorId, Vote>,
    state: StateMachine,
    snapshot_rows: Vec<(qubit_core::Address, qubit_core::Account)>,
    finalized_height: u64,
    last_finalized_hash: [u8; 32],
    mempool: Vec<SignedTransaction>,
    seen_tx_hashes: mempool::SeenHashes,
    /// How much the pool may hold; the same on every node unless a test says otherwise.
    mempool_limits: mempool::MempoolLimits,
    /// Ticks spent waiting for a proposal this round (incremented by periodic_tick).
    round_waiting_ticks: u32,
    /// Ticks the proposer of a height's first round waits before proposing,
    /// which sets the pace of the chain (see `set_min_block_ticks`). Zero means
    /// propose at once.
    min_block_ticks: u32,
    /// Peers confirmed unreachable (e.g. killed validator); votes do not count toward quorum.
    absent_validators: HashSet<ValidatorId>,

    signed_prevotes: HashMap<ValidatorId, SignedVote>,
    signed_precommits: HashMap<ValidatorId, SignedVote>,
    pending_evidence: Vec<EquivocationEvidence>,
    pending_evidence_hashes: HashSet<[u8; 32]>,
    halted_insufficient_validators: bool,
    /// What this validator has already signed, per slot. Unlike
    /// `signed_prevotes`/`signed_precommits` this survives round re-entry.
    vote_slots: HashMap<qubit_core::VoteSlot, [u8; 32]>,
    /// The one block this validator signed a proposal for, per `(height, round)`.
    proposal_slots: HashMap<(u64, u32), [u8; 32]>,
    /// Highest later round each validator has been seen at, this height. Only
    /// when they hold more than a third of the voting power do we follow them.
    ahead: HashMap<ValidatorId, u32>,
    /// Authenticated messages for a round we have not reached yet, kept so
    /// they can be handled when we get there. Without this, a proposer that
    /// moves to the next round a moment before the rest sends a proposal that
    /// is dropped on arrival, and a validator locked on a block can never get
    /// it re-proposed. Bounded; see [`MAX_BUFFERED_ROUNDS_AHEAD`].
    future: FutureMessages,
    observer: participation::Observer,
    deferred_sync_height: Option<u64>,
    /// The commit (signed precommits) that finalized the last block. Carried
    /// into our next proposal so every node accounts participation identically.
    last_commit: Vec<SignedVote>,
    vote_journal: Option<Box<dyn VoteJournal>>,
}

/// The validator number of a node that holds no seat. Real seats stop short of
/// it: a set of 256 is refused when staking numbers are checked.
pub const NO_SEAT: ValidatorId = ValidatorId::MAX;

/// Main-loop ticks before non-proposers nil-vote (caller should tick every ~2s).
pub const PROPOSE_GRACE_TICKS: u32 = 4;
/// Extra ticks added per round, up to `ROUND_TIMEOUT_GROWTH_CAP` rounds.
pub(crate) const ROUND_TIMEOUT_GROWTH_TICKS: u32 = 6;
pub(crate) const ROUND_TIMEOUT_GROWTH_CAP: u32 = 16;
/// Extra patience while mempools hold txs waiting for the proposer's block.
pub(crate) const MEMPOOL_PROPOSE_GRACE_TICKS: u32 = 12;

impl ConsensusEngine {
    pub fn new(
        validator: ValidatorId,
        state: StateMachine,
        signing_key: DsaKeypair,
        validator_set: ValidatorSetKeys,
    ) -> Self {
        assert!(state.is_validator(validator));
        let view = state.view_at(0);
        let own_key = signing_key.public.0;
        Self {
            validator,
            signing_key,
            staged_signer: None,
            validator_set,
            view,
            retry_order: Default::default(),
            is_member: true,
            outsider: false,
            own_key,
            height: 0,
            round: 0,
            step: ConsensusStep::Propose,
            locked_round: None,
            locked_block_hash: None,
            locked_block: None,
            valid_block_hash: None,
            proposal: None,
            prevotes: HashMap::new(),
            precommits: HashMap::new(),
            state,
            snapshot_rows: Vec::new(),
            finalized_height: 0,
            last_finalized_hash: [0u8; 32],
            mempool: Vec::new(),
            seen_tx_hashes: mempool::SeenHashes::default(),
            mempool_limits: mempool::MempoolLimits::DEFAULT,
            round_waiting_ticks: 0,
            min_block_ticks: 0,
            absent_validators: HashSet::new(),

            signed_prevotes: HashMap::new(),
            signed_precommits: HashMap::new(),
            pending_evidence: Vec::new(),
            pending_evidence_hashes: HashSet::new(),
            halted_insufficient_validators: false,
            vote_slots: HashMap::new(),
            proposal_slots: HashMap::new(),
            ahead: HashMap::new(),
            future: FutureMessages::default(),
            observer: Default::default(),
            deferred_sync_height: None,
            last_commit: Vec::new(),
            vote_journal: None,
        }
    }

    /// Dev/test helper: deterministic keys from validator id (`--dev-keys`).
    pub fn with_dev_genesis(validator: ValidatorId, state: StateMachine, genesis: &Block) -> Self {
        let validator_set = ValidatorSetKeys::dev_derived();
        let signing_key = keys::dev_validator_keypair(validator);
        Self::with_genesis(validator, state, genesis, signing_key, validator_set)
    }

    /// Initialize engine after applying genesis (height 0 already committed).
    pub fn with_genesis(
        validator: ValidatorId,
        mut state: StateMachine,
        genesis: &Block,
        signing_key: DsaKeypair,
        validator_set: ValidatorSetKeys,
    ) -> Self {
        let _ = state
            .apply_block(genesis)
            .expect("genesis block must apply cleanly");
        let mut engine = Self::new(validator, state, signing_key, validator_set);
        engine.finalized_height = genesis.header.height;
        engine.last_finalized_hash = genesis.hash();
        engine
    }

    /// Rebuild an engine directly from a durable snapshot loaded off disk.
    ///
    /// Historical blocks stay on disk (`ChainStore`); the engine only needs the
    /// tip hash/height plus state. Serving peers reads from storage, so resume
    /// must not re-materialize `0..=finalized_height` into RAM (that OOM'd at
    /// ~98k heights with ML-DSA commit certificates).
    pub fn from_snapshot(
        validator: ValidatorId,
        snapshot: ChainSnapshot,
        signing_key: DsaKeypair,
        validator_set: ValidatorSetKeys,
    ) -> Result<Self, qubit_core::CoreError> {
        let state = StateMachine::from_snapshot(validator_set.clone(), snapshot.state)?;
        state.validate_upgrade_history(snapshot.finalized_height)?;
        let mut engine = Self::new(validator, state, signing_key, validator_set);
        engine.finalized_height = snapshot.finalized_height;
        engine.last_finalized_hash = snapshot.last_finalized_hash;
        engine.mempool = snapshot.mempool;
        engine.seen_tx_hashes =
            mempool::SeenHashes::from_hashes(engine.mempool.iter().map(|tx| tx.hash()));
        engine.pending_evidence_hashes = snapshot
            .pending_evidence
            .iter()
            .map(|e| e.evidence_hash())
            .collect();
        engine.pending_evidence = snapshot.pending_evidence;
        Ok(engine)
    }

    /// Resume under a public staking identity only when durable state assigns
    /// this distinct signing key to its seat at the next height. Consume the
    /// engine so an unsuccessful check cannot leave a partially rebound signer.
    pub fn resume_delegated(
        mut self,
        authority: qubit_core::registry::ValidatorKey,
    ) -> Result<Self, &'static str> {
        use qubit_core::SigningKeys;
        let next = self
            .finalized_height
            .checked_add(1)
            .ok_or("invalid finalized height")?;
        if self.height != 0
            || self.finalized_height == 0
            || !self.state.supports_height(next)
            || authority == self.signing_key.public.0
        {
            return Err("expected a supported restart with a distinct consensus signer");
        }
        let seat = self
            .state
            .active_set_at(next)
            .and_then(|set| set.position_of(&authority))
            .ok_or("authority has no active seat")?;
        if self.state.view_at(next).signing_key(seat as ValidatorId)
            != Some(&self.signing_key.public)
        {
            return Err("consensus key does not match finalized delegation");
        }
        self.own_key = authority;
        // start_height refreshes membership after journal restoration.
        self.is_member = false;
        Ok(self)
    }

    /// Rebuild engine state from dev genesis (used when peer chain diverged).
    pub fn rebuild_from_genesis(validator: ValidatorId) -> Self {
        let validator_set = ValidatorSetKeys::dev_derived();
        let signing_key = keys::dev_validator_keypair(validator);
        let (state, genesis) = qubit_core::dev_genesis();
        Self::with_genesis(validator, state, &genesis, signing_key, validator_set)
    }

    /// Restore the commit of the last finalized block after a restart; it is
    /// stored on that block, not in the snapshot.
    pub fn set_last_commit(&mut self, votes: Vec<SignedVote>) {
        self.last_commit = votes;
    }

    pub fn validator_set(&self) -> &ValidatorSetKeys {
        &self.validator_set
    }

    pub fn height(&self) -> u64 {
        self.height
    }

    pub fn finalized_height(&self) -> u64 {
        self.finalized_height
    }

    pub fn round(&self) -> u32 {
        self.round
    }

    pub fn step(&self) -> ConsensusStep {
        self.step
    }

    pub fn state(&self) -> &StateMachine {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut StateMachine {
        &mut self.state
    }

    pub fn mempool(&self) -> &[SignedTransaction] {
        &self.mempool
    }

    pub fn last_finalized_hash(&self) -> [u8; 32] {
        self.last_finalized_hash
    }

    pub fn status(&self) -> (u64, [u8; 32]) {
        (self.finalized_height, self.state.state_root())
    }

    /// Build the durable snapshot describing the current finalized head.
    ///
    /// Read-only; returns a `qubit-core` value so the node layer can persist it
    /// without the engine knowing anything about storage. Used both for the
    /// per-finalization snapshot and to record the genesis/head after a cold
    /// start or divergence rebuild.
    pub fn chain_snapshot(&self) -> ChainSnapshot {
        self.snapshot_with(Vec::new())
    }

    /// Accept at most one cleared allocation after its event has been persisted.
    /// A missed return, another pending event or a checkpoint only costs a refill.
    pub fn recycle_snapshot(&mut self, snapshot: ChainSnapshot) {
        let mut rows = snapshot.state.accounts;
        rows.clear();
        if rows.capacity()
            <= 64 * 1024 * 1024 / std::mem::size_of::<(qubit_core::Address, qubit_core::Account)>()
        {
            self.snapshot_rows = rows;
        }
    }

    fn finalized_snapshot(&mut self) -> ChainSnapshot {
        let rows = std::mem::take(&mut self.snapshot_rows);
        self.snapshot_with(rows)
    }

    fn snapshot_with(
        &self,
        rows: Vec<(qubit_core::Address, qubit_core::Account)>,
    ) -> ChainSnapshot {
        ChainSnapshot::new(
            self.finalized_height,
            self.last_finalized_hash,
            self.state.export_snapshot_reusing(rows),
            self.pending_evidence.clone(),
            self.mempool.clone(),
        )
    }

    pub fn halted_insufficient_validators(&self) -> bool {
        self.halted_insufficient_validators
    }

    pub fn prevote_count(&self) -> usize {
        self.prevotes.len()
    }

    pub fn precommit_count(&self) -> usize {
        self.precommits.len()
    }

    pub fn validator_id(&self) -> ValidatorId {
        self.validator
    }

    /// Turn this engine into a follower that has no genesis seat. It reads and
    /// verifies the chain, and takes a seat only if the registry gives it one.
    /// Build the engine with any seat first (the constructors need one to
    /// start), then call this before the first height.
    pub fn as_outsider(mut self) -> Self {
        self.outsider = true;
        self.is_member = false;
        self.validator = NO_SEAT;
        self
    }

    /// Whether this node started without a genesis seat.
    pub fn is_outsider(&self) -> bool {
        self.outsider
    }

    /// Public key of the validator with each seat of the current height, in
    /// seat order. The node layer uses it to tell which connected peer is
    /// which validator.
    pub fn view_keys(&self) -> Vec<[u8; qubit_crypto::DSA_PUBKEY_LEN]> {
        if let Some(set) = self.state.active_set_at(self.height) {
            return set.members.iter().map(|member| member.key).collect();
        }
        use qubit_core::SigningKeys;
        self.view
            .ids()
            .filter_map(|id| self.view.signing_key(id).map(|k| k.0))
            .collect()
    }

    /// Validators whose consensus messages are worth delivering right now.
    pub fn consensus_participants(&self) -> Vec<qubit_core::registry::ValidatorKey> {
        self.state.consensus_participants()
    }

    /// Whether this node has a seat among the validators of the current height.
    pub fn is_member(&self) -> bool {
        self.is_member
    }

    /// Provision before startup. A local file alone cannot assign a seat.
    pub fn stage_consensus_signer(&mut self, key: DsaKeypair) -> Result<(), &'static str> {
        if key.public.0 == self.own_key || self.staged_signer.is_some() {
            return Err("expected one distinct consensus signer");
        }
        self.staged_signer = Some(key);
        self.refresh_view();
        Ok(())
    }

    // Keep the same journal and transport identity across the boundary.
    // Missing or mismatched material leaves this node following without voting.
    fn select_signer(&mut self, expected: &qubit_crypto::DsaPublicKey) -> bool {
        if self.signing_key.public == *expected {
            return true;
        }
        if self
            .staged_signer
            .as_ref()
            .is_some_and(|k| k.public == *expected)
        {
            self.signing_key = self.staged_signer.take().expect("matched staged signer");
            return true;
        }
        false
    }

    /// Load the validators of the current height and find this node's seat in
    /// them by its public key. Before staking the configured validator number
    /// is authoritative, as it always was.
    pub(crate) fn refresh_view(&mut self) {
        let view = self.state.view_at(self.height);
        if self.state.protocol_version_at(self.height) >= STAKING_VERSION {
            use qubit_core::SigningKeys;
            let seat = match self.state.active_set_at(self.height) {
                Some(set) => set.position_of(&self.own_key).map(|i| i as ValidatorId),
                None => view.position_of(&self.own_key),
            };
            match seat {
                Some(id) => {
                    self.validator = id;
                    self.is_member = view
                        .signing_key(id)
                        .is_some_and(|key| self.select_signer(key));
                }
                None => self.is_member = false,
            }
            if view != self.view {
                // Validator numbers mean something different in a new epoch, so
                // what was recorded against the old numbers must not carry over.
                self.absent_validators.clear();
            }
        } else {
            self.is_member = !self.outsider;
        }
        self.retry_order.take();
        self.view = view;
    }

    /// True when this validator should be actively proposing for the current round.
    pub fn is_current_proposer(&self) -> bool {
        self.is_member && self.proposer_now() == self.validator
    }

    /// The validator that should propose at the current height and round.
    pub(crate) fn proposer_now(&self) -> ValidatorId {
        self.proposer_for(self.height, self.round)
    }

    /// Who proposes at `height` and `round`, among the current view.
    ///
    /// Under staking validators propose in proportion to their weight; before
    /// it every validator weighs the same and they simply take turns.
    pub(crate) fn proposer_for(&self, height: u64, round: u32) -> ValidatorId {
        let version = self.state.protocol_version_at(height);
        if version < STAKING_VERSION {
            return ValidatorSet::proposer_among(self.view.len(), height, round);
        }
        let chain = self.state.chain_id();
        if version >= qubit_core::state::upgrades::V8 && round != 0 {
            let build = || self.view.proposer_order(chain, height);
            let other;
            let order = if height == self.height {
                self.retry_order.get_or_init(build)
            } else {
                other = build();
                &other
            };
            if !order.is_empty() {
                return order[round as usize % order.len()];
            }
        }
        self.view.weighted_proposer(chain, height, round)
    }

    /// Snapshot for integration-test diagnostics.
    pub fn debug_view(&self) -> DebugView {
        let nil = [0u8; 32];
        let proposal_hash = self.proposal.as_ref().map(|b| b.proposal_hash());
        let block_prevotes = proposal_hash
            .map(|h| self.prevote_count_for(h))
            .unwrap_or(0);
        let block_precommits = proposal_hash
            .map(|h| self.precommit_count_for(h))
            .unwrap_or(0);
        let active_count = self.reachable_count();
        let min_active_floor = self.min_active_floor();
        let quorum_display = if self.has_min_active_validators() {
            self.effective_quorum_count()
        } else {
            0
        };
        DebugView {
            live_height: self.height,
            round: self.round,
            step: self.step,
            mempool_len: self.mempool.len() as u32,
            finalized_height: self.finalized_height,
            has_proposal: self.proposal.is_some(),
            proposal_txs: self
                .proposal
                .as_ref()
                .map(|b| b.transactions.len())
                .unwrap_or(0) as u32,
            prevote_count: self.prevotes.len() as u32,
            precommit_count: self.precommits.len() as u32,
            block_prevotes: block_prevotes as u32,
            nil_prevotes: self.nil_prevote_count() as u32,
            block_precommits: block_precommits as u32,
            nil_precommits: self
                .precommits
                .values()
                .filter(|v| v.block_hash == nil && self.is_participating(v.validator))
                .count() as u32,
            absent_count: self.absent_validators.len() as u16,
            active_count: active_count as u16,
            min_active_floor: min_active_floor as u16,
            halted_insufficient_validators: self.halted_insufficient_validators,
            quorum: quorum_display as u16,
            expected_proposer: self.proposer_now(),
        }
    }
}
