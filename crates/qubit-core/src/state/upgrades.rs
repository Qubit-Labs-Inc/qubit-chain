//! Upgrade decisions are made only from finalized transactions and epoch sets.
//! Validator addresses survive seat reordering. Never cache a voter's stake.
use super::{
    Address, Amount, CoreError, ProtocolSchedule, SignedTransaction, StateMachine, TxBody,
    TxContext,
};
use crate::codec::{Decode, Encode};
use crate::validator::MAX_VALIDATORS;
use std::collections::{BTreeMap, BTreeSet};
use CoreError::InvalidUpgrade;

pub const GOVERNANCE_VERSION: u32 = 3;
type Id = [u8; 32];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradeProposal {
    pub proposer: Address,
    pub version: u32,
    pub release: Id,
    pub first: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Upgrades {
    pub proposals: BTreeMap<Id, UpgradeProposal>,
    pub votes: BTreeMap<Address, Id>,
    /// The sole candidate that survived the first tally.
    pub scheduled: Option<Id>,
}

impl StateMachine {
    pub fn upgrades(&self) -> &Upgrades {
        &self.upgrades
    }

    /// One complete confirmation epoch follows the proposal epoch.
    pub fn upgrade_target(&self, height: u64) -> Option<u64> {
        let epoch = self.staking.epoch_blocks;
        height
            .checked_sub(1)?
            .checked_div(epoch)?
            .checked_add(2)?
            .checked_mul(epoch)?
            .checked_add(1)
    }

    pub(super) fn check_upgrade(
        &self,
        signed: &SignedTransaction,
        ctx: TxContext,
    ) -> Result<(), CoreError> {
        if ctx.protocol_version != GOVERNANCE_VERSION
            || self.protocol_version_at(ctx.height) != GOVERNANCE_VERSION
        {
            return Err(InvalidUpgrade("requires protocol v3"));
        }
        let key = &signed.tx.sender;
        let sender = Address::from_public_key(key);
        if self
            .active_set_at(ctx.height)
            .and_then(|set| set.position_of(key))
            .is_none()
            || self.registry.get(key).is_none_or(|entry| entry.banned)
        {
            return Err(InvalidUpgrade("active validator required"));
        }
        let u = &self.upgrades;
        match &signed.tx.body {
            TxBody::ProposeUpgrade {
                version,
                release,
                first,
            } => {
                if *version != GOVERNANCE_VERSION + 1
                    || *release == [0; 32]
                    || self.upgrade_target(ctx.height) != Some(*first)
                    || *first == u64::MAX
                {
                    return Err(InvalidUpgrade("wrong version, release or epoch"));
                }
                if u.scheduled.is_some() || u.proposals.values().any(|p| p.proposer == sender) {
                    return Err(InvalidUpgrade("proposal already outstanding"));
                }
            }
            TxBody::UpgradeReady { proposal } => {
                if !u.proposals.contains_key(proposal) || u.votes.contains_key(&sender) {
                    return Err(InvalidUpgrade("unknown proposal or already ready"));
                }
            }
            TxBody::WithdrawReadiness { proposal } => {
                if u.votes.get(&sender) != Some(proposal) {
                    return Err(InvalidUpgrade("no matching readiness"));
                }
            }
            _ => return Err(InvalidUpgrade("unknown operation")),
        }
        Ok(())
    }

    pub(super) fn record_upgrade(&mut self, signed: &SignedTransaction) {
        let sender = Address::from_public_key(&signed.tx.sender);
        match signed.tx.body {
            TxBody::ProposeUpgrade {
                version,
                release,
                first,
            } => {
                self.upgrades.proposals.insert(
                    signed.hash(),
                    UpgradeProposal {
                        proposer: sender,
                        version,
                        release,
                        first,
                    },
                );
            }
            TxBody::UpgradeReady { proposal } => {
                self.upgrades.votes.insert(sender, proposal);
            }
            TxBody::WithdrawReadiness { .. } => {
                self.upgrades.votes.remove(&sender);
            }
            _ => unreachable!("validated upgrade transaction"),
        }
    }

    /// Count every seat in the denominator, including offline validators.
    /// Signals from removed or banned validators cannot carry an upgrade.
    pub fn readiness(&self, height: u64) -> BTreeMap<Id, Amount> {
        let mut counts = BTreeMap::new();
        if let Some(set) = self.active_set_at(height) {
            for m in &set.members {
                if self.registry.get(&m.key).is_none_or(|e| e.banned) {
                    continue;
                }
                if let Some(id) = self.upgrades.votes.get(&Address::from_public_key(&m.key)) {
                    let ready = counts.entry(*id).or_insert(0u128);
                    *ready = ready.saturating_add(m.power);
                }
            }
        }
        counts
    }

    /// Run after selecting the next validator set, so churn can veto the
    /// switch even when the outgoing set has enough ready power.
    pub(super) fn settle_upgrades(&mut self, height: u64) -> Result<(), CoreError> {
        if self.upgrades.proposals.is_empty() {
            return Ok(());
        }
        let next = height.checked_add(1).ok_or(CoreError::Overflow)?;
        let incoming = self.active_set_at(next).ok_or(CoreError::InvalidEncoding)?;
        let eligible: BTreeSet<_> = incoming
            .members
            .iter()
            .map(|m| Address::from_public_key(&m.key))
            .collect();
        let current = self.readiness(height);
        let future = self.readiness(next);
        let required = self.view_at(height).quorum_power();
        let next_required = self.view_at(next).quorum_power();
        let winner = current.into_iter().find_map(|(id, power)| {
            (power >= required && future.get(&id).copied().unwrap_or(0) >= next_required)
                .then_some(id)
        });
        let Some(id) = winner else {
            self.upgrades = Upgrades::default();
            return Ok(());
        };
        let p = self
            .upgrades
            .proposals
            .get(&id)
            .ok_or(CoreError::InvalidEncoding)?;
        if let Some(scheduled) = self.upgrades.scheduled {
            if scheduled != id || p.first != next {
                return Err(CoreError::InvalidEncoding);
            }
            let mut entries = self.protocol.activations().to_vec();
            entries.push((next, p.version));
            self.protocol =
                ProtocolSchedule::new(entries).map_err(|_| CoreError::InvalidEncoding)?;
        } else {
            self.upgrades.scheduled = Some(id);
            self.upgrades
                .proposals
                .retain(|candidate, _| *candidate == id);
            self.upgrades
                .votes
                .retain(|address, candidate| *candidate == id && eligible.contains(address));
        }
        Ok(())
    }
}

impl Encode for Upgrades {
    fn encode(&self, out: &mut Vec<u8>) {
        (self.proposals.len() as u16).encode(out);
        for (id, p) in &self.proposals {
            id.encode(out);
            p.proposer.0.encode(out);
            p.version.encode(out);
            p.release.encode(out);
            p.first.encode(out);
        }
        (self.votes.len() as u16).encode(out);
        for (address, id) in &self.votes {
            address.0.encode(out);
            id.encode(out);
        }
        u8::from(self.scheduled.is_some()).encode(out);
    }
}

impl Decode for Upgrades {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let mut off = 0;
        macro_rules! take {
            ($ty:ty) => {{
                let (v, n) = <$ty>::decode(&buf[off..])?;
                off += n;
                v
            }};
        }
        let mut u = Self::default();
        let proposals = take!(u16) as usize;
        if proposals > MAX_VALIDATORS {
            return Err(CoreError::InvalidEncoding);
        }
        let mut authors = BTreeSet::new();
        for _ in 0..proposals {
            let id = take!(Id);
            let p = UpgradeProposal {
                proposer: Address(take!(Id)),
                version: take!(u32),
                release: take!(Id),
                first: take!(u64),
            };
            if u.proposals
                .last_key_value()
                .is_some_and(|(last, _)| *last >= id)
                || !authors.insert(p.proposer)
                || p.version != GOVERNANCE_VERSION + 1
                || p.release == [0; 32]
                || p.first <= 1
                || p.first == u64::MAX
            {
                return Err(CoreError::InvalidEncoding);
            }
            u.proposals.insert(id, p);
        }
        let votes = take!(u16) as usize;
        if votes > MAX_VALIDATORS {
            return Err(CoreError::InvalidEncoding);
        }
        for _ in 0..votes {
            let address = Address(take!(Id));
            let id = take!(Id);
            if u.votes
                .last_key_value()
                .is_some_and(|(last, _)| *last >= address)
                || !u.proposals.contains_key(&id)
            {
                return Err(CoreError::InvalidEncoding);
            }
            u.votes.insert(address, id);
        }
        match take!(u8) {
            0 => {}
            1 if proposals == 1 => u.scheduled = u.proposals.keys().next().copied(),
            _ => return Err(CoreError::InvalidEncoding),
        }
        Ok((u, off))
    }
}
