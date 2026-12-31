//! The rehearsal envelope has its own domain and never changes ChainSnapshot.
//! Restore requires a root supplied independently of the snapshot bytes.
use super::*;
use crate::{Decode, Encode, StateSnapshot, ValidatorSetKeys};
use qubit_crypto::{hash256, Hash256, DSA_PUBKEY_LEN};
use std::collections::BTreeSet;

const MAGIC: &[u8] = b"qubit/rotation-snapshot/v1";
const DOMAIN: &[u8] = b"qubit/rotation-root/v1";
const RECORD: usize = 2 * DSA_PUBKEY_LEN + 8;

impl RotationPlan {
    // Fixed size records in (authority, first height) order. The count of
    // records per authority also commits its next signing generation.
    fn encode_history(&self, state: &StateMachine, out: &mut Vec<u8>) -> Result<(), CoreError> {
        if self.chain.is_some_and(|id| id != *state.chain_id()) {
            return Err(CoreError::InvalidEncoding);
        }
        self.write_records(out);
        Ok(())
    }
    fn write_records(&self, out: &mut Vec<u8>) {
        for (authority, history) in &self.changes {
            for (first, signer) in history {
                authority.encode(out);
                first.encode(out);
                signer.encode(out);
            }
        }
    }

    pub fn state_root(&self, state: &StateMachine) -> Result<Hash256, CoreError> {
        let mut bytes = DOMAIN.to_vec();
        state.state_root().encode(&mut bytes);
        self.encode_history(state, &mut bytes)?;
        Ok(hash256(&bytes))
    }

    pub fn snapshot(&self, state: &StateMachine) -> Result<Vec<u8>, CoreError> {
        let mut bytes = MAGIC.to_vec();
        state.export_snapshot().encode(&mut bytes);
        self.encode_history(state, &mut bytes)?;
        Ok(bytes)
    }

    pub fn restore(
        validators: ValidatorSetKeys,
        bytes: &[u8],
        expected: Hash256,
    ) -> Result<(StateMachine, Self), CoreError> {
        let payload = bytes
            .strip_prefix(MAGIC)
            .ok_or(CoreError::InvalidEncoding)?;
        let (snapshot, n) = StateSnapshot::decode(payload)?;
        let state = StateMachine::from_snapshot(validators, snapshot)?;
        let mut plan = Self::default();
        let mut signers = BTreeSet::new();
        let (records, remainder) = payload[n..].as_chunks::<RECORD>();
        if !remainder.is_empty() {
            return Err(CoreError::InvalidEncoding);
        }
        for row in records {
            let (owner, n) = ValidatorKey::decode(row)?;
            let (first, m) = u64::decode(&row[n..])?;
            let (signer, _) = ValidatorKey::decode(&row[n + m..])?;
            if first <= 1
                || (first - 1) % state.staking_params().epoch_blocks != 0
                || state.registry().get(&owner).is_none()
                || state.registry().get(&signer).is_some()
                || !signers.insert(signer)
                || plan
                    .changes
                    .entry(owner)
                    .or_default()
                    .insert(first, signer)
                    .is_some()
            {
                return Err(CoreError::InvalidEncoding);
            }
            plan.chain = Some(*state.chain_id());
        }
        // Reject reordered or lossy encodings even if they decode to the same map.
        if plan.state_root(&state)? != expected || plan.snapshot(&state)? != bytes {
            return Err(CoreError::InvalidEncoding);
        }
        Ok((state, plan))
    }
}

// Limit the fixture until production history retention has been decided.
const MAX_RECORDS: usize = 1024;

impl RotationPlan {
    fn count(&self) -> usize {
        self.changes.values().map(BTreeMap::len).sum()
    }
    pub(super) fn full(&self) -> bool {
        self.count() >= MAX_RECORDS
    }

    pub(in crate::state) fn encode_canonical(&self, out: &mut Vec<u8>) {
        (self.count() as u32).encode(out);
        self.write_records(out);
    }
    pub(in crate::state) fn decode_canonical(
        buf: &[u8],
        chain: Hash256,
    ) -> Result<(Self, usize), CoreError> {
        let (count, n) = u32::decode(buf)?;
        let count = count as usize;
        if count > MAX_RECORDS {
            return Err(CoreError::InvalidEncoding);
        }
        let end = n + count * RECORD;
        let data = buf.get(n..end).ok_or(CoreError::BufferTooShort)?;
        let mut plan = Self::default();
        let mut previous = None;
        for row in data.as_chunks::<RECORD>().0 {
            let (key, n) = ValidatorKey::decode(row)?;
            let (first, m) = u64::decode(&row[n..])?;
            let (signer, _) = ValidatorKey::decode(&row[n + m..])?;
            if previous.is_some_and(|last| last >= (key, first)) {
                return Err(CoreError::InvalidEncoding);
            }
            previous = Some((key, first));
            plan.record(chain, key, first, signer);
        }
        Ok((plan, end))
    }

    pub(in crate::state) fn valid_at(&self, height: u64, epoch: u64) -> bool {
        self.changes.values().all(|h| {
            h.last_key_value()
                .is_some_and(|(&first, _)| first <= height.saturating_add(epoch))
        })
    }
    pub(in crate::state) fn validate_history(
        &self,
        s: &StateSnapshot,
        activation: u64,
    ) -> Result<(), CoreError> {
        let mut seen = BTreeSet::new();
        for (key, history) in &self.changes {
            if s.registry.get(key).is_none()
                && !s
                    .active_sets
                    .iter()
                    .any(|set| set.position_of(key).is_some())
            {
                return Err(CoreError::InvalidEncoding);
            }
            for (&first, signer) in history {
                if first <= activation
                    || !(first - 1).is_multiple_of(s.staking.epoch_blocks)
                    || s.registry.get(signer).is_some()
                    || !seen.insert(*signer)
                {
                    return Err(CoreError::InvalidEncoding);
                }
            }
        }
        Ok(())
    }
}
