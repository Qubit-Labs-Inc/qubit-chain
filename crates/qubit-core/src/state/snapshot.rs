//! Serializable, deterministic snapshot of [`StateMachine`](super::StateMachine).
//!
//! Kept separate from the state-transition logic so `state` stays focused on
//! applying blocks/transactions while this module owns the durable wire format.
//!
//! Field ordering in the encoding is fixed; changing it is a breaking on-disk
//! format change and must be gated behind the storage schema version.

use super::upgrades::Upgrades;
use crate::account::{Account, Address, Amount};
use crate::active_set::ActiveSet;
use crate::codec::{Decode, Encode};
use crate::error::CoreError;
use crate::protocol::ProtocolSchedule;
use crate::registry::{Registry, StakingParams};
use crate::validator::MAX_VALIDATORS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateSnapshot {
    /// Network identity, fixed at genesis. Stored rather than recomputed so it
    /// cannot change when the validator set does.
    pub chain_id: [u8; 32],
    /// Which rules apply from which height. Stored so a restart cannot quietly
    /// swap in a different schedule than the one the chain has been following.
    pub protocol: ProtocolSchedule,
    pub upgrades: Upgrades,
    pub(super) rotations: super::rotations::RotationPlan,
    pub(super) pool: crate::pool::Pool,
    pub(super) assets: super::assets::Secondary,
    pub(super) issued: super::assets::issued::TokenRegistry,
    pub metadata: super::metadata::Metadata,
    pub accounts: Vec<(Address, Account)>,
    pub validator_bonds: Vec<Amount>,
    pub applied_evidence_hashes: Vec<[u8; 32]>,
    pub consecutive_absent_blocks: Vec<u32>,
    /// Everyone who has bonded stake, by public key.
    pub registry: Registry,
    /// The active sets in force, oldest first.
    pub active_sets: Vec<ActiveSet>,
    /// The staking numbers this chain runs on. Stored so a restart cannot
    /// quietly swap in different ones: they decide how blocks execute.
    pub staking: StakingParams,
    /// The fee each transaction burns in the next block.
    pub base_fee: Amount,
    /// Locked allocations and how much of each has been released.
    pub grants: Vec<crate::vesting::Grant>,
}

impl Encode for StateSnapshot {
    fn encode(&self, out: &mut Vec<u8>) {
        self.encode_with_accounts(out, &self.accounts);
    }
}

impl StateSnapshot {
    pub(crate) fn encode_with_accounts(&self, out: &mut Vec<u8>, accounts: &[(Address, Account)]) {
        self.chain_id.encode(out);
        let activations = self.protocol.activations();
        (activations.len() as u32).encode(out);
        for (height, version) in activations {
            height.encode(out);
            version.encode(out);
        }
        (accounts.len() as u32).encode(out);
        for (addr, acct) in accounts {
            addr.0.encode(out);
            acct.balance.encode(out);
            acct.nonce.encode(out);
        }
        (self.validator_bonds.len() as u32).encode(out);
        for bond in &self.validator_bonds {
            bond.encode(out);
        }
        (self.applied_evidence_hashes.len() as u32).encode(out);
        for hash in &self.applied_evidence_hashes {
            hash.encode(out);
        }
        (self.consecutive_absent_blocks.len() as u32).encode(out);
        for counter in &self.consecutive_absent_blocks {
            counter.encode(out);
        }
        self.registry.encode(out);
        (self.active_sets.len() as u32).encode(out);
        for set in &self.active_sets {
            set.encode(out);
        }
        self.staking.encode(out);
        self.base_fee.encode(out);
        crate::vesting::encode_grants(&self.grants, out);
        if self.protocol.has_governance() {
            self.upgrades.encode(out);
            if self.upgrades.v5.is_some() {
                self.metadata.encode(out);
                if self.upgrades.v6.is_some() {
                    if self.upgrades.v7.is_some() {
                        self.pool.encode(out);
                        if self.upgrades.v9.is_some() {
                            self.rotations.encode_canonical(out);
                        }
                    }
                    self.assets.encode(out);
                }
            }
        }
        if self.upgrades.v10.is_some() {
            self.issued.encode(out);
        }
    }
}

impl Decode for StateSnapshot {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let (chain_id, mut off) = <[u8; 32]>::decode(buf)?;
        let (count, n) = u32::decode(&buf[off..])?;
        off += n;
        // A schedule is a handful of entries; refuse absurd counts before
        // allocating anything for them.
        if count == 0 || count > 1024 {
            return Err(CoreError::InvalidEncoding);
        }
        let mut activations = Vec::with_capacity((count as usize).min(16));
        for _ in 0..count {
            let (height, n) = u64::decode(&buf[off..])?;
            off += n;
            let (version, n) = u32::decode(&buf[off..])?;
            off += n;
            activations.push((height, version));
        }
        let protocol =
            ProtocolSchedule::new(activations).map_err(|_| CoreError::InvalidEncoding)?;
        let (account_len, n) = u32::decode(&buf[off..])?;
        off += n;
        let (account_len, capacity) = crate::codec::checked_list_len(account_len, buf.len() - off)?;
        let mut accounts = Vec::with_capacity(capacity);
        for _ in 0..account_len {
            let (addr_bytes, n) = <[u8; 32]>::decode(&buf[off..])?;
            off += n;
            let (balance, n) = Amount::decode(&buf[off..])?;
            off += n;
            let (nonce, n) = u64::decode(&buf[off..])?;
            off += n;
            accounts.push((Address(addr_bytes), Account { balance, nonce }));
        }

        let (bond_count, n) = u32::decode(&buf[off..])?;
        off += n;
        if bond_count as usize > MAX_VALIDATORS {
            return Err(CoreError::InvalidEncoding);
        }
        let mut validator_bonds = Vec::with_capacity(bond_count as usize);
        for _ in 0..bond_count {
            let (v, n) = Amount::decode(&buf[off..])?;
            off += n;
            validator_bonds.push(v);
        }

        let (evidence_len, n) = u32::decode(&buf[off..])?;
        off += n;
        let (evidence_len, capacity) =
            crate::codec::checked_list_len(evidence_len, buf.len() - off)?;
        let mut applied_evidence_hashes = Vec::with_capacity(capacity);
        for _ in 0..evidence_len {
            let (hash, n) = <[u8; 32]>::decode(&buf[off..])?;
            off += n;
            applied_evidence_hashes.push(hash);
        }

        let (counter_count, n) = u32::decode(&buf[off..])?;
        off += n;
        if counter_count as usize > MAX_VALIDATORS {
            return Err(CoreError::InvalidEncoding);
        }
        let mut consecutive_absent_blocks = Vec::with_capacity(counter_count as usize);
        for _ in 0..counter_count {
            let (v, n) = u32::decode(&buf[off..])?;
            off += n;
            consecutive_absent_blocks.push(v);
        }

        let (registry, n) = Registry::decode(&buf[off..])?;
        off += n;
        let (set_count, n) = u32::decode(&buf[off..])?;
        off += n;
        if set_count as usize > super::epoch::ACTIVE_SET_HISTORY {
            return Err(CoreError::InvalidEncoding);
        }
        let mut active_sets = Vec::with_capacity(set_count as usize);
        for _ in 0..set_count {
            let (set, n) = ActiveSet::decode(&buf[off..])?;
            off += n;
            // Oldest first, each starting after the one before.
            if active_sets
                .last()
                .is_some_and(|l: &ActiveSet| l.start_height >= set.start_height)
            {
                return Err(CoreError::InvalidEncoding);
            }
            active_sets.push(set);
        }
        let (staking, n) = StakingParams::decode(&buf[off..])?;
        off += n;
        let (base_fee, n) = Amount::decode(&buf[off..])?;
        off += n;
        let (grants, n) = crate::vesting::decode_grants(&buf[off..])?;
        off += n;

        let upgrades = if protocol.has_governance() {
            let (u, n) = Upgrades::decode(&buf[off..])?;
            off += n;
            u
        } else {
            Upgrades::default()
        };
        let metadata = if upgrades.v5.is_some() {
            let (m, n) = super::metadata::Metadata::decode(&buf[off..])?;
            off += n;
            m
        } else {
            Default::default()
        };
        let pool = if upgrades.v7.is_some() {
            let (pool, n) = crate::pool::Pool::decode(&buf[off..])?;
            off += n;
            pool
        } else {
            Default::default()
        };
        let rotations = if upgrades.v9.is_some() {
            if !super::StateMachine::rotation_fixture(&chain_id) {
                return Err(CoreError::InvalidEncoding);
            }
            let (plan, n) =
                super::rotations::RotationPlan::decode_canonical(&buf[off..], chain_id)?;
            off += n;
            plan
        } else {
            Default::default()
        };
        let assets = if upgrades.v6.is_some() {
            let (assets, n) = super::assets::Secondary::decode_with_reserve(
                &buf[off..],
                pool.reserves().secondary,
            )?;
            off += n;
            assets
        } else {
            Default::default()
        };
        let issued = if upgrades.v10.is_some() {
            let (registry, n) = super::assets::issued::TokenRegistry::decode(&buf[off..])?;
            off += n;
            registry
        } else {
            Default::default()
        };
        Ok((
            StateSnapshot {
                issued,
                rotations,
                pool,
                assets,
                metadata,
                upgrades,
                chain_id,
                protocol,
                accounts,
                validator_bonds,
                applied_evidence_hashes,
                consecutive_absent_blocks,
                registry,
                active_sets,
                staking,
                base_fee,
                grants,
            },
            off,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trips_through_codec() {
        let snap = StateSnapshot {
            upgrades: Upgrades::default(),
            rotations: Default::default(),
            pool: Default::default(),
            assets: Default::default(),
            issued: Default::default(),
            metadata: Default::default(),
            chain_id: [5u8; 32],
            protocol: ProtocolSchedule::new(vec![(0, 1), (500, 2)]).unwrap(),
            accounts: vec![
                (
                    Address([1u8; 32]),
                    Account {
                        balance: 100,
                        nonce: 3,
                    },
                ),
                (
                    Address([9u8; 32]),
                    Account {
                        balance: 0,
                        nonce: 0,
                    },
                ),
            ],
            validator_bonds: vec![10, 20, 30, 40],
            applied_evidence_hashes: vec![[7u8; 32], [8u8; 32]],
            consecutive_absent_blocks: vec![0, 1, 2, 3],
            active_sets: vec![ActiveSet {
                start_height: 1_001,
                members: vec![crate::active_set::Member {
                    key: [3u8; qubit_crypto::DSA_PUBKEY_LEN],
                    power: 50,
                }],
            }],
            registry: {
                let mut r = Registry::new();
                r.bond(
                    &[3u8; qubit_crypto::DSA_PUBKEY_LEN],
                    &[4u8; qubit_crypto::KEM_PUBKEY_LEN],
                    50,
                    1,
                )
                .unwrap();
                r
            },
            base_fee: 77,
            grants: vec![crate::vesting::Grant {
                released: 3,
                ..crate::vesting::Grant::new(Address([8u8; 32]), 50, 5, 10, 20, true)
            }],
            staking: StakingParams {
                epoch_blocks: 77,
                ..StakingParams::MAINLINE
            },
        };

        let mut buf = Vec::new();
        snap.encode(&mut buf);
        let (decoded, read) = StateSnapshot::decode(&buf).unwrap();
        assert_eq!(decoded, snap);
        assert_eq!(read, buf.len(), "decode must consume the full snapshot");
    }

    #[test]
    fn staking_numbers_that_cannot_run_are_refused() {
        for bad in [
            StakingParams {
                epoch_blocks: 0,
                ..StakingParams::MAINLINE
            },
            StakingParams {
                cap_bps: 0,
                ..StakingParams::MAINLINE
            },
            StakingParams {
                equivocation_slash_bps: 10_001,
                ..StakingParams::MAINLINE
            },
            StakingParams {
                max_active: 0,
                ..StakingParams::MAINLINE
            },
            StakingParams {
                min_bond_divisor: 0,
                ..StakingParams::MAINLINE
            },
        ] {
            let mut buf = Vec::new();
            bad.encode(&mut buf);
            assert!(StakingParams::decode(&buf).is_err(), "{bad:?}");
        }
        let mut buf = Vec::new();
        StakingParams::MAINLINE.encode(&mut buf);
        assert_eq!(
            StakingParams::decode(&buf).unwrap().0,
            StakingParams::MAINLINE
        );
    }
}
