//! Candidate signer assignments. The live transaction gate remains closed.
use super::{CoreError, SignedTransaction, StateMachine, TxBody};
use crate::{
    registry::{ValidatorKey, ValidatorStatus},
    rotation::RotationContext,
    view::ValidatorView,
};
use qubit_crypto::DsaPublicKey;
use std::collections::BTreeMap;

/// Retain registry order for voting power and use the signer at the signed height.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct RotationPlan {
    changes: BTreeMap<ValidatorKey, BTreeMap<u64, ValidatorKey>>,
    chain: Option<[u8; 32]>,
}

impl RotationPlan {
    pub(super) fn signer(&self, key: &ValidatorKey, height: u64) -> ValidatorKey {
        self.changes
            .get(key)
            .and_then(|h| h.range(..=height).next_back())
            .map(|(_, a)| *a)
            .unwrap_or(*key)
    }

    // A withdrawn authority may still be needed to check the parent certificate.
    pub(super) fn retire(&mut self, registry: &crate::Registry, sets: &[crate::ActiveSet]) {
        self.changes.retain(|key, _| {
            registry.get(key).is_some() || sets.iter().any(|s| s.position_of(key).is_some())
        });
        if self.changes.is_empty() {
            self.chain = None;
        }
    }
    pub(super) fn blocks_bond(&self, key: &ValidatorKey, registry: &crate::Registry) -> bool {
        self.reserved(key) || (self.changes.contains_key(key) && registry.get(key).is_none())
    }
    pub(super) fn reserved(&self, key: &ValidatorKey) -> bool {
        self.changes.values().any(|h| h.values().any(|k| k == key))
    }

    /// Preview against pre-transaction state without spending fees or a nonce.
    pub fn schedule(
        &mut self,
        state: &StateMachine,
        height: u64,
        signed: &SignedTransaction,
    ) -> Result<(), CoreError> {
        state.validate_envelope(signed, state.tx_context(height))?;
        self.check_assignment(state, height, signed)?;
        if let TxBody::RotateSigner { first, proof } = &signed.tx.body {
            self.record(
                *state.chain_id(),
                signed.tx.sender,
                *first,
                proof.incoming.0,
            );
        }
        Ok(())
    }

    pub(super) fn check_assignment(
        &self,
        state: &StateMachine,
        height: u64,
        signed: &SignedTransaction,
    ) -> Result<(), CoreError> {
        let TxBody::RotateSigner { first, proof } = &signed.tx.body else {
            return Err(CoreError::InvalidEncoding);
        };
        let key = &signed.tx.sender;
        let set = state
            .active_set_at(height)
            .ok_or(CoreError::InvalidUpgrade("missing validator set"))?;
        let next = set
            .start_height
            .checked_add(state.staking_params().epoch_blocks)
            .ok_or(CoreError::Overflow)?;
        if height == 0
            || height >= next
            || *first != next
            || self.chain.is_some_and(|id| id != *state.chain_id())
        {
            return Err(CoreError::InvalidUpgrade("invalid rotation context"));
        }
        if set.position_of(key).is_none()
            || !state
                .registry()
                .get(key)
                .is_some_and(|e| !e.banned && e.bonded > 0 && e.status == ValidatorStatus::Active)
        {
            return Err(CoreError::InvalidUpgrade("active validator required"));
        }
        let history = self.changes.get(key);
        if history.is_some_and(|h| h.range(*first..).next().is_some())
            || self.reserved(&proof.incoming.0)
            || state.registry().get(&proof.incoming.0).is_some()
            || self.changes.contains_key(&proof.incoming.0)
            || self.reserved(key)
        {
            return Err(CoreError::InvalidUpgrade(
                "duplicate rotation or reserved key",
            ));
        }
        if self.full() {
            return Err(CoreError::InvalidUpgrade("rotation fixture history full"));
        }
        proof.verify(&RotationContext {
            chain_id: *state.chain_id(),
            authority: DsaPublicKey(*key),
            current: DsaPublicKey(self.signer(key, height)),
            generation: history.map_or(0, |h| h.len() as u64),
            effective_height: *first,
        })?;
        Ok(())
    }

    pub(super) fn record(
        &mut self,
        chain: [u8; 32],
        owner: ValidatorKey,
        first: u64,
        signer: ValidatorKey,
    ) {
        self.chain = Some(chain);
        self.changes.entry(owner).or_default().insert(first, signer);
    }

    pub fn view_at(&self, state: &StateMachine, height: u64) -> Option<ValidatorView> {
        if self.chain.is_some_and(|id| id != *state.chain_id()) {
            return None;
        }
        let set = state.active_set_at(height)?;
        if height.checked_sub(set.start_height)? >= state.staking_params().epoch_blocks {
            return None;
        }
        let mut keys = Vec::new();
        let mut powers = Vec::new();
        for member in &set.members {
            if self.reserved(&member.key) {
                return None;
            }
            keys.push(DsaPublicKey(self.signer(&member.key, height)));
            powers.push(member.power);
        }
        Some(ValidatorView::from_parts(keys, powers))
    }
}

mod persistence;

impl RotationPlan {
    /// Return a candidate state so failed evidence never changes the parent.
    /// The historical seat determines both the signer and the liable stake.
    pub fn slash(
        &self,
        state: &StateMachine,
        evidence: &crate::EquivocationEvidence,
        height: u64,
    ) -> Result<StateMachine, CoreError> {
        let owner = self.evidence_owner(state, evidence, height)?;
        let mut candidate = state.clone();
        candidate.penalize_authority(evidence, &owner)?;
        Ok(candidate)
    }

    pub(super) fn evidence_owner(
        &self,
        state: &StateMachine,
        evidence: &crate::EquivocationEvidence,
        height: u64,
    ) -> Result<ValidatorKey, CoreError> {
        let vote = &evidence.vote_a.vote;
        if vote.height >= height {
            return Err(CoreError::InvalidEvidence("unfinished height".into()));
        }
        let view = self
            .view_at(state, vote.height)
            .ok_or_else(|| CoreError::InvalidEvidence("missing historical set".into()))?;
        evidence.verify(state.chain_id(), &view)?;
        let member = state
            .active_set_at(vote.height)
            .and_then(|set| set.members.get(vote.validator as usize))
            .ok_or(CoreError::InvalidValidator { id: vote.validator })?;
        Ok(member.key)
    }
}
