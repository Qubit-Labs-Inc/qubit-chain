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
pub const V4: u32 = 4;
pub const V5: u32 = 5;
pub const V6: u32 = 6;
pub const V7: u32 = 7;
// Provisional successor for the offline rotation network only.
pub const V10: u32 = 10;
pub(super) fn v10_release() -> [u8; 32] {
    qubit_crypto::hash256(include_bytes!("tokens.fixture"))
}
pub const V9: u32 = 9;
pub(super) fn v9_release() -> [u8; 32] {
    qubit_crypto::hash256(b"qubit/rotation/fixture/v9")
}
pub const V8: u32 = 8;
pub fn v8_release() -> [u8; 32] {
    qubit_crypto::hash256(include_bytes!("v8.manifest"))
}
pub fn v7_release() -> [u8; 32] {
    qubit_crypto::hash256(include_bytes!("v7.manifest"))
}
pub fn v6_release() -> [u8; 32] {
    qubit_crypto::hash256(include_bytes!("v6.manifest"))
}

pub fn v5_release() -> [u8; 32] {
    qubit_crypto::hash256(include_bytes!("v5.manifest"))
}

/// The same protocol manifest is embedded across operating systems.
pub fn v4_release() -> [u8; 32] {
    qubit_crypto::hash256(include_bytes!("v4.manifest"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub proposal: Id,
    pub release: Id,
    pub first: u64,
}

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
    pub v4: Option<Approval>,
    pub v5: Option<Approval>,
    pub v6: Option<Approval>,
    pub v7: Option<Approval>,
    pub v8: Option<Approval>,
    pub v9: Option<Approval>,
    pub v10: Option<Approval>,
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
        if !(GOVERNANCE_VERSION..=V10).contains(&ctx.protocol_version)
            || self.protocol_version_at(ctx.height) != ctx.protocol_version
        {
            return Err(InvalidUpgrade("requires protocol v3 through v10"));
        }
        // The mempool can still contain a withdrawal when selecting
        // transactions for the activation block. Its round has already closed.
        if (ctx.protocol_version == V4 && self.upgrades.v4.is_none())
            || (ctx.protocol_version == V10 && self.upgrades.v10.is_none())
            || (ctx.protocol_version == V9 && self.upgrades.v9.is_none())
            || (ctx.protocol_version == V8 && self.upgrades.v8.is_none())
            || (ctx.protocol_version == V7 && self.upgrades.v7.is_none())
            || (ctx.protocol_version == V6 && self.upgrades.v6.is_none())
            || (ctx.protocol_version == V5 && self.upgrades.v5.is_none())
        {
            return Err(InvalidUpgrade("previous upgrade round ended"));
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
                if *version != ctx.protocol_version + 1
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
            self.upgrades = Upgrades {
                v4: self.upgrades.v4.take(),
                v5: self.upgrades.v5.take(),
                v6: self.upgrades.v6.take(),
                v7: self.upgrades.v7.take(),
                v8: self.upgrades.v8.take(),
                v9: self.upgrades.v9.take(),
                v10: self.upgrades.v10.take(),
                ..Upgrades::default()
            };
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
        // Preserve v3 bytes, including the last block before activation.
        let flags = u8::from(self.scheduled.is_some())
            | (u8::from(self.v4.is_some()) << 1)
            | (u8::from(self.v5.is_some()) << 2)
            | (u8::from(self.v6.is_some()) << 3)
            | (u8::from(self.v7.is_some()) << 4)
            | (u8::from(self.v8.is_some()) << 5)
            | (u8::from(self.v9.is_some()) << 6)
            | (u8::from(self.v10.is_some()) << 7);
        flags.encode(out);
        for a in [
            &self.v4, &self.v5, &self.v6, &self.v7, &self.v8, &self.v9, &self.v10,
        ]
        .into_iter()
        .flatten()
        {
            a.proposal.encode(out);
            a.release.encode(out);
            a.first.encode(out);
        }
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
        let flags = take!(u8);
        if (flags & 128 != 0 && (!super::REHEARSAL || flags & 64 == 0))
            || (flags & 64 != 0 && flags & 32 == 0)
            || (flags & 32 != 0 && flags & 16 == 0)
            || (flags & 16 != 0 && flags & 8 == 0)
            || (flags & 8 != 0 && flags & 4 == 0)
            || (flags & 4 != 0 && flags & 2 == 0)
            || (flags & 1 != 0 && proposals != 1)
        {
            return Err(CoreError::InvalidEncoding);
        }
        if flags & 1 != 0 {
            u.scheduled = u.proposals.keys().next().copied();
        }
        for (bit, slot, digest) in [
            (2, &mut u.v4, v4_release as fn() -> Id),
            (4, &mut u.v5, v5_release),
            (8, &mut u.v6, v6_release),
            (16, &mut u.v7, v7_release),
            (32, &mut u.v8, v8_release),
            (64, &mut u.v9, v9_release),
            (128, &mut u.v10, v10_release),
        ] {
            if flags & bit == 0 {
                continue;
            }
            let a = Approval {
                proposal: take!(Id),
                release: take!(Id),
                first: take!(u64),
            };
            if a.release != digest() || a.first <= 1 || a.first == u64::MAX {
                return Err(CoreError::InvalidEncoding);
            }
            *slot = Some(a);
        }
        let target = if u.v10.is_some() {
            V10 + 1
        } else if u.v9.is_some() {
            V9 + 1
        } else if u.v8.is_some() {
            V8 + 1
        } else if u.v7.is_some() {
            V7 + 1
        } else if u.v6.is_some() {
            V6 + 1
        } else if u.v5.is_some() {
            V5 + 1
        } else if u.v4.is_some() {
            V4 + 1
        } else {
            V4
        };
        if u.proposals.values().any(|p| p.version != target) {
            return Err(CoreError::InvalidEncoding);
        }
        Ok((u, off))
    }
}
