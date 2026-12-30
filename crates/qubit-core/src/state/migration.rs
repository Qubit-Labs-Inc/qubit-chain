//! Bootstrap the first post-genesis upgrade without rewriting the launch
//! schedule. A release specifies the first block of a new epoch. The schedule
//! in snapshots records the transition only once that block has executed.
use super::{CoreError, ProtocolSchedule, StateMachine, STAKING_VERSION};

use super::upgrades::{
    v10_release, v4_release, v5_release, v6_release, v7_release, v8_release, v9_release, Approval,
    Upgrades, GOVERNANCE_VERSION as LIVE_VERSION, V10, V4, V5, V6, V7, V8, V9,
};
const TESTNET_ID: [u8; 32] = [
    0xaf, 0x0b, 0x09, 0xbe, 0xeb, 0xb1, 0x56, 0x7b, 0xc3, 0x3b, 0xc6, 0x88, 0x0b, 0x0d, 0xbb, 0x0f,
    0x8a, 0x59, 0x50, 0xc0, 0x63, 0xe7, 0x30, 0x3d, 0x51, 0xe6, 0x8d, 0xdd, 0xa0, 0x8d, 0x2f, 0xdc,
];
// Retain this height in future releases so historical replay uses the same rules.
// Never take it from a peer, a local flag, or the wall clock.
const TESTNET_ACTIVATION: u64 = 92_001;

impl StateMachine {
    // No node build can activate the candidate rules or restore their receipts.
    pub(super) fn rotation_fixture(id: &[u8; 32]) -> bool {
        cfg!(test) && *id == [0xad; 32]
    }

    /// First v3 block configured in this binary for this chain.
    pub fn live_activation(&self) -> Option<u64> {
        #[cfg(test)]
        if self.chain_id == [0xad; 32] {
            return Some(21);
        }
        if self.chain_id == TESTNET_ID {
            return Some(TESTNET_ACTIVATION);
        }
        None
    }

    /// The proposer and verifier must see the new version while the
    /// activation block's parent still has the old schedule.
    pub fn protocol_version_at(&self, height: u64) -> u32 {
        if self.live_activation().is_some_and(|first| height >= first) {
            return self.protocol.version_at(height).max(LIVE_VERSION);
        }
        self.protocol.version_at(height)
    }

    /// Version three is implemented only for a release that selects this chain.
    pub fn supports_height(&self, height: u64) -> bool {
        if let Some(first) = self.live_activation() {
            if height >= first {
                if !self.valid_activation(first) {
                    return false;
                }
                return match self.protocol_version_at(height) {
                    LIVE_VERSION => true,
                    version @ (V4 | V5 | V6 | V7 | V8 | V9 | V10) => {
                        let (receipt, digest) = if version == V4 {
                            (&self.upgrades.v4, v4_release())
                        } else if version == V5 {
                            (&self.upgrades.v5, v5_release())
                        } else if version == V6 {
                            (&self.upgrades.v6, v6_release())
                        } else if version == V7 {
                            (&self.upgrades.v7, v7_release())
                        } else if version == V10 {
                            if !Self::rotation_fixture(&self.chain_id) || self.upgrades.v9.is_none()
                            {
                                return false;
                            }
                            (&self.upgrades.v10, v10_release())
                        } else if version == V9 {
                            if !Self::rotation_fixture(&self.chain_id) {
                                return false;
                            }
                            (&self.upgrades.v9, v9_release())
                        } else {
                            (&self.upgrades.v8, v8_release())
                        };
                        receipt.as_ref().map_or_else(
                            || self.pending_release(height, version, digest).is_some(),
                            |a| a.release == digest && height >= a.first,
                        )
                    }
                    _ => false,
                };
            }
        }
        self.protocol.is_supported_at(height)
    }

    // A version number alone cannot distinguish competing releases.
    fn pending_release(&self, height: u64, version: u32, digest: [u8; 32]) -> Option<Approval> {
        let proposal = self.upgrades.scheduled?;
        let p = self.upgrades.proposals.get(&proposal)?;
        (p.version == version
            && p.first == height
            && p.release == digest
            && self.protocol.activations().last() == Some(&(height, version)))
        .then_some(Approval {
            proposal,
            release: p.release,
            first: height,
        })
    }

    fn valid_activation(&self, first: u64) -> bool {
        first > 1
            && first < u64::MAX
            && self.staking.epoch_blocks != 0
            && self.is_epoch_boundary(first - 1)
    }

    /// Snapshots must contain precisely the schedule committed at their
    /// finalized height. A pre-upgrade snapshot can still replay across it.
    pub fn validate_upgrade_history(&self, finalized: u64) -> Result<(), CoreError> {
        let Some(first) = self.live_activation() else {
            return Ok(());
        };
        if !self
            .rotations
            .valid_at(finalized, self.staking.epoch_blocks)
        {
            return Err(CoreError::InvalidEncoding);
        }
        let entries = self.protocol.activations();
        let mut expected = vec![(0, STAKING_VERSION)];
        if finalized >= first {
            expected.push((first, LIVE_VERSION));
        } else if self.upgrades != Upgrades::default() {
            return Err(CoreError::InvalidEncoding);
        }
        for (receipt, version, digest) in [
            (&self.upgrades.v4, V4, v4_release as fn() -> [u8; 32]),
            (&self.upgrades.v5, V5, v5_release),
            (&self.upgrades.v6, V6, v6_release),
            (&self.upgrades.v7, V7, v7_release),
            (&self.upgrades.v8, V8, v8_release),
            (&self.upgrades.v9, V9, v9_release),
            (&self.upgrades.v10, V10, v10_release),
        ] {
            if let Some(a) = receipt {
                let &(prior, parent) = expected.last().unwrap();
                if parent + 1 != version
                    || a.first <= prior
                    || a.first > finalized
                    || !self.valid_activation(a.first)
                    || a.release != digest()
                {
                    return Err(CoreError::InvalidEncoding);
                }
                expected.push((a.first, version));
            }
        }
        if let Some(id) = self.upgrades.scheduled {
            let p = self
                .upgrades
                .proposals
                .get(&id)
                .ok_or(CoreError::InvalidEncoding)?;
            if p.first <= finalized
                || !self.valid_activation(p.first)
                || p.version != expected.last().unwrap().1 + 1
            {
                return Err(CoreError::InvalidEncoding);
            }
            // An unsupported release is still a valid finalized parent.
            if p.first == finalized + 1 {
                expected.push((p.first, p.version));
            }
        }
        if !self.valid_activation(first) || entries != expected {
            return Err(CoreError::InvalidEncoding);
        }
        Ok(())
    }

    pub(super) fn migrate_for_block(&mut self, height: u64) -> Result<(), CoreError> {
        let Some(first) = self.live_activation() else {
            return Ok(());
        };
        self.validate_upgrade_history(height.saturating_sub(1))?;
        if height == first {
            // The new schedule enables the empty governance section.
            // No account, bond, grant or validator key changes here.
            self.protocol =
                ProtocolSchedule::new(vec![(0, STAKING_VERSION), (first, LIVE_VERSION)])
                    .map_err(|_| CoreError::InvalidEncoding)?;
        } else {
            let version = self.protocol_version_at(height);
            let digest = match version {
                V4 if self.upgrades.v4.is_none() => v4_release(),
                V5 if self.upgrades.v5.is_none() => v5_release(),
                V6 if self.upgrades.v6.is_none() => v6_release(),
                V7 if self.upgrades.v7.is_none() => v7_release(),
                V8 if self.upgrades.v8.is_none() => v8_release(),
                V9 if self.upgrades.v9.is_none() && Self::rotation_fixture(&self.chain_id) => {
                    v9_release()
                }
                V10 if self.upgrades.v10.is_none() && Self::rotation_fixture(&self.chain_id) => {
                    v10_release()
                }
                V10 if self.upgrades.v10.is_none() => {
                    return Err(CoreError::UpgradeRequired { height, version })
                }
                V9 if self.upgrades.v9.is_none() => {
                    return Err(CoreError::UpgradeRequired { height, version })
                }
                _ => return Ok(()),
            };
            let approval = self
                .pending_release(height, version, digest)
                .ok_or(CoreError::UpgradeRequired { height, version })?;
            let mut next = Upgrades {
                v4: self.upgrades.v4.take(),
                v5: self.upgrades.v5.take(),
                v6: self.upgrades.v6.take(),
                v7: self.upgrades.v7.take(),
                v8: self.upgrades.v8.take(),
                v9: self.upgrades.v9.take(),
                ..Default::default()
            };
            match version {
                V4 => next.v4 = Some(approval),
                V5 => next.v5 = Some(approval),
                V6 => {
                    // Commit an empty ledger without moving native funds.
                    self.assets = Default::default();
                    next.v6 = Some(approval);
                }
                V7 => {
                    self.pool = Default::default();
                    next.v7 = Some(approval);
                }
                V8 => next.v8 = Some(approval),
                V9 => next.v9 = Some(approval),
                V10 => next.v10 = Some(approval),
                _ => unreachable!(),
            }
            self.upgrades = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_launch_is_unchanged() {
        let spec = crate::genesis_spec::GenesisSpec::parse(include_str!(
            "../../../../networks/qubit-testnet-1/genesis.txt"
        ))
        .unwrap();
        let (mut sm, genesis) = spec.build().unwrap();
        assert_eq!(sm.chain_id(), &TESTNET_ID);
        let hex = |bytes: [u8; 32]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(genesis.hash()),
            "289545f9bfeed4905cd8c25283d5fe92663110c0ba6a3da61ab69e95d4998d38"
        );
        sm.apply_block(&genesis).unwrap();
        assert_eq!(
            hex(sm.state_root()),
            "cbf623a1c3acfadc645e6ca2300d048abd2c78ac9a7f733c861bb531a2159d16"
        );
        assert_eq!(sm.live_activation(), Some(92_001));
        assert!(sm.valid_activation(92_001));
        assert_eq!(sm.protocol_version_at(92_000), 2);
        assert_eq!(sm.protocol_version_at(92_001), 3);
        assert!(sm.supports_height(92_001));
        assert_eq!(sm.protocol_version_at(u64::MAX), 3);
        let other = sm.clone().with_chain_id([0x17; 32]);
        assert_eq!(other.live_activation(), None);
        assert_eq!(other.protocol_version_at(92_001), 2);
        sm.validate_upgrade_history(92_000).unwrap();
        assert!(sm.validate_upgrade_history(92_001).is_err());
        let mut expected = sm.export_snapshot();
        expected.protocol = ProtocolSchedule::new(vec![(0, 2), (92_001, 3)]).unwrap();
        sm.migrate_for_block(92_001).unwrap();
        assert_eq!(sm.export_snapshot(), expected);
        sm.validate_upgrade_history(92_001).unwrap();
        assert!(sm.validate_upgrade_history(92_000).is_err());
        assert!(!sm.valid_activation(0));
        assert!(!sm.valid_activation(1));
        assert!(!sm.valid_activation(1_000));
        assert!(sm.valid_activation(1_001));
    }
}
