use super::*;
use crate::validator_keys::dev_validator_keypair;
use crate::{ChainSnapshot, Decode, FeeParams, Transaction};

fn network() -> StateMachine {
    let (state, _) = crate::dev_genesis();
    let mut state = state
        .with_chain_id([0xad; 32])
        .with_protocol_schedule(ProtocolSchedule::new(vec![(0, 2)]).unwrap())
        .with_staking_params(StakingParams {
            epoch_blocks: 10,
            fee: FeeParams::FREE,
            ..StakingParams::MAINLINE
        });
    state.settle_genesis();
    state.migrate_for_block(21).unwrap();
    state
}

fn submit(sm: &mut StateMachine, id: u8, h: u64, body: TxBody) -> Result<[u8; 32], CoreError> {
    let kp = dev_validator_keypair(id);
    let sender = kp.public.0;
    let nonce = sm
        .account(&Address::from_public_key(&sender))
        .map_or(0, |a| a.nonce);
    let tx = Transaction {
        sender,
        nonce,
        body,
        fee_cap: 0,
        tip: 0,
    };
    let signature = kp.sign(&tx.signing_bytes(sm.chain_id())).0;
    let signed = SignedTransaction { tx, signature };
    sm.apply_transaction(&signed, sm.tx_context(h))?;
    Ok(signed.hash())
}

fn propose() -> TxBody {
    TxBody::ProposeUpgrade {
        version: 4,
        release: [9; 32],
        first: 41,
    }
}

fn ready(sm: &mut StateMachine, ids: &[u8]) -> [u8; 32] {
    let proposal = submit(sm, 0, 22, propose()).unwrap();
    for id in ids {
        submit(sm, *id, 23, TxBody::UpgradeReady { proposal }).unwrap();
    }
    proposal
}

fn restart(sm: &StateMachine, h: u64) -> StateMachine {
    let snap = ChainSnapshot::new(h, [1; 32], sm.export_snapshot(), vec![], vec![]);
    assert_eq!(
        snap.schema_version,
        if sm.upgrades.v10.is_some() {
            19
        } else if sm.upgrades.v9.is_some() {
            18
        } else if sm.upgrades.v8.is_some() {
            17
        } else if sm.upgrades.v7.is_some() {
            16
        } else if sm.upgrades.v6.is_some() {
            15
        } else if sm.upgrades.v5.is_some() {
            14
        } else if sm.upgrades.v4.is_some() {
            13
        } else {
            12
        }
    );
    let mut bytes = vec![];
    snap.encode(&mut bytes);
    let restored = ChainSnapshot::decode(&bytes).unwrap();
    assert_eq!(snap, restored);
    bytes[0] = 11;
    assert!(ChainSnapshot::decode(&bytes).is_err());
    let state = StateMachine::from_snapshot(sm.validator_set.clone(), restored.state).unwrap();
    state.validate_upgrade_history(h).unwrap();
    assert_eq!(state.state_root(), sm.state_root());
    state
}

#[test]
fn activation_requires_confirmation_and_halts_unsupported_nodes() {
    let mut sm = network();
    let id = ready(&mut sm, &[0, 1, 2]);
    assert_eq!(sm.upgrades.scheduled, None);
    let mut sm = restart(&sm, 23);
    sm.settle_staking(30, 3).unwrap();
    assert_eq!(sm.upgrades.scheduled, Some(id));
    assert_eq!(sm.protocol_version_at(41), 3);
    let mut sm = restart(&sm, 30);
    sm.settle_staking(40, 3).unwrap();
    let sm = restart(&sm, 40);
    assert_eq!(sm.protocol_version_at(40), 3);
    assert_eq!(sm.protocol_version_at(41), 4);
    assert!(!sm.supports_height(41));
    let mut block = crate::genesis_block(&sm);
    block.header.height = 41;
    assert!(matches!(
        sm.preview_state_root_after_proposal(&block),
        Err(CoreError::UpgradeRequired {
            height: 41,
            version: 4
        })
    ));
}

#[test]
fn withdrawal_or_churn_cancels_without_blocking_the_chain() {
    let mut sm = network();
    let proposal = ready(&mut sm, &[0, 1, 2]);
    sm.settle_staking(30, 3).unwrap();
    let mut churn = sm.clone();
    submit(&mut sm, 2, 31, TxBody::WithdrawReadiness { proposal }).unwrap();
    sm.settle_staking(40, 3).unwrap();
    assert_eq!(sm.upgrades, Upgrades::default());
    assert_eq!(sm.protocol_version_at(41), 3);
    // Replace a ready member in the incoming set. The seat does not inherit its vote.
    let mut incoming = churn.active_sets.last().unwrap().clone();
    incoming.start_height = 41;
    let seat = incoming
        .position_of(&dev_validator_keypair(2).public.0)
        .unwrap();
    incoming.members[seat].key = dev_validator_keypair(6).public.0;
    incoming.members.sort_by_key(|m| m.key);
    churn.active_sets.push(incoming);
    churn.settle_upgrades(40).unwrap();
    assert_eq!(churn.upgrades, Upgrades::default());
    assert_eq!(churn.protocol_version_at(41), 3);
}

#[test]
fn stake_not_count_and_strictly_above_two_thirds() {
    for (powers, pass) in [([40, 30, 20, 10], true), ([40, 20, 15, 15], false)] {
        let mut sm = network();
        let set = sm.active_sets.last_mut().unwrap();
        for (id, power) in powers.into_iter().enumerate() {
            let pos = set
                .position_of(&dev_validator_keypair(id as u8).public.0)
                .unwrap();
            set.members[pos].power = power;
        }
        let id = ready(&mut sm, &[0, 1]);
        sm.settle_upgrades(30).unwrap();
        assert_eq!(sm.upgrades.scheduled, pass.then_some(id));
    }
}

#[test]
fn competing_proposals_require_distinct_signals_and_expire() {
    let mut sm = network();
    assert!(submit(&mut sm, 0, 20, propose()).is_err());
    assert!(submit(&mut sm, 5, 21, propose()).is_err());
    assert!(submit(
        &mut sm,
        0,
        21,
        TxBody::ProposeUpgrade {
            version: 5,
            release: [1; 32],
            first: 41
        }
    )
    .is_err());
    assert!(submit(
        &mut sm,
        0,
        21,
        TxBody::ProposeUpgrade {
            version: 4,
            release: [1; 32],
            first: 40
        }
    )
    .is_err());
    let id = ready(&mut sm, &[1, 2]);
    let other = submit(&mut sm, 3, 24, propose()).unwrap();
    assert_ne!(id, other);
    let before = sm.export_snapshot();
    assert!(submit(&mut sm, 3, 24, propose()).is_err());
    assert!(submit(&mut sm, 1, 24, TxBody::UpgradeReady { proposal: other }).is_err());
    assert!(submit(
        &mut sm,
        1,
        24,
        TxBody::WithdrawReadiness { proposal: other }
    )
    .is_err());
    assert_eq!(sm.export_snapshot(), before);
    submit(&mut sm, 0, 24, TxBody::UpgradeReady { proposal: other }).unwrap();
    let root = sm.state_root();
    sm.settle_upgrades(30).unwrap();
    assert_ne!(sm.state_root(), root);
    assert_eq!(sm.upgrades, Upgrades::default());
    assert!(submit(&mut sm, 1, 31, TxBody::UpgradeReady { proposal: id }).is_err());
}

#[test]
fn reject_malformed_or_oversized_governance_snapshots() {
    assert!(Upgrades::decode(&257u16.to_le_bytes()).is_err());
    let mut u = Upgrades::default();
    u.votes.insert(Address([0; 32]), [8; 32]);
    let mut bytes = vec![];
    u.encode(&mut bytes);
    assert!(Upgrades::decode(&bytes).is_err());
    assert!(Upgrades::decode(&[0, 0, 0, 0, 1]).is_err());
}

fn approved() -> (StateMachine, [u8; 32]) {
    let mut sm = network();
    let proposal = submit(
        &mut sm,
        0,
        22,
        TxBody::ProposeUpgrade {
            version: 4,
            release: upgrades::v4_release(),
            first: 41,
        },
    )
    .unwrap();
    for id in 0..3 {
        submit(&mut sm, id, 23, TxBody::UpgradeReady { proposal }).unwrap();
    }
    sm.settle_staking(30, 3).unwrap();
    sm.settle_staking(40, 3).unwrap();
    (restart(&sm, 40), proposal)
}

#[test]
fn matching_v4_migrates_only_governance_and_replays_identically() {
    let (mut sm, proposal) = approved();
    let mut replay = sm.clone();
    let mut expected = sm.export_snapshot();
    assert!(sm.supports_height(41));
    assert!(submit(&mut sm, 1, 41, TxBody::WithdrawReadiness { proposal }).is_err());
    assert_eq!(sm.export_snapshot(), expected);
    sm.migrate_for_block(41).unwrap();
    expected.upgrades = Upgrades {
        v4: Some(upgrades::Approval {
            proposal,
            release: upgrades::v4_release(),
            first: 41,
        }),
        ..Upgrades::default()
    };
    assert_eq!(sm.export_snapshot(), expected);
    replay.migrate_for_block(41).unwrap();
    let mut sm = restart(&sm, 41);
    assert_eq!(sm.state_root(), replay.state_root());
    sm.migrate_for_block(42).unwrap();
    assert_eq!(sm.export_snapshot(), expected);
    assert!(sm.migrate_for_block(41).is_err());
    assert_eq!(sm.export_snapshot(), expected);
    sm.upgrades.v4.as_mut().unwrap().release = [0; 32];
    assert!(!sm.supports_height(42));
    assert!(sm.validate_upgrade_history(41).is_err());
}

#[test]
fn v4_keeps_receipt_through_cancellation_and_stops_before_v5() {
    let (mut sm, _) = approved();
    sm.migrate_for_block(41).unwrap();
    let receipt = sm.upgrades.v4.clone();
    let next = |first| TxBody::ProposeUpgrade {
        version: 5,
        release: [8; 32],
        first,
    };
    submit(&mut sm, 0, 42, next(61)).unwrap();
    sm.settle_staking(50, 4).unwrap();
    assert_eq!(sm.upgrades.v4, receipt);
    let proposal = submit(&mut sm, 0, 51, next(71)).unwrap();
    for id in 0..3 {
        submit(&mut sm, id, 52, TxBody::UpgradeReady { proposal }).unwrap();
    }
    sm.settle_staking(60, 4).unwrap();
    let mut sm = restart(&sm, 60);
    sm.settle_staking(70, 4).unwrap();
    let sm = restart(&sm, 70);
    assert_eq!(sm.upgrades.v4, receipt);
    assert_eq!(sm.protocol_version_at(71), 5);
    assert!(!sm.supports_height(71));
}

#[test]
fn v5_names_and_time_survive_restart_and_the_next_round() {
    let (mut sm, _) = approved();
    sm.migrate_for_block(41).unwrap();
    let set = |s| TxBody::SetValidatorName {
        name: metadata::ValidatorName::parse(s).unwrap(),
    };
    assert!(submit(&mut sm, 0, 42, set("Node01")).is_err());
    let proposal = submit(
        &mut sm,
        0,
        42,
        TxBody::ProposeUpgrade {
            version: 5,
            release: upgrades::v5_release(),
            first: 61,
        },
    )
    .unwrap();
    for id in 0..3 {
        submit(&mut sm, id, 43, TxBody::UpgradeReady { proposal }).unwrap();
    }
    sm.settle_staking(50, 4).unwrap();
    sm.settle_staking(60, 4).unwrap();
    let mut sm = restart(&sm, 60);
    assert!(sm.supports_height(61));
    sm.migrate_for_block(61).unwrap();
    let time = 1_800_000_000_000;
    sm.metadata.record_time(time).unwrap();
    let old = sm.export_snapshot();
    assert!(submit(&mut sm, 6, 61, set("Node01")).is_err());
    assert_eq!(old, sm.export_snapshot());
    for id in 0..2 {
        submit(&mut sm, id, 61, set("Node01")).unwrap();
    }
    let mut sm = restart(&sm, 61);
    let before = sm.export_snapshot();
    assert!(submit(&mut sm, 0, 62, set("Node01")).is_err());
    for bad in [62, time, time - 1, u64::MAX] {
        assert!(sm.metadata.record_time(bad).is_err());
    }
    assert_eq!(before, sm.export_snapshot());
    sm.metadata.record_time(time + 1).unwrap();
    submit(&mut sm, 0, 62, set("New-name_2.0")).unwrap();
    let key = |i| dev_validator_keypair(i).public.0;
    assert_eq!(sm.validator_name(&key(0)), Some("New-name_2.0"));
    assert_eq!(sm.validator_name(&key(1)), Some("Node01"));
    assert_eq!(sm.validator_name(&key(2)), None);
    assert_eq!(before.registry, sm.export_snapshot().registry);
    submit(
        &mut sm,
        0,
        63,
        TxBody::ProposeUpgrade {
            version: 6,
            release: [42; 32],
            first: 81,
        },
    )
    .unwrap();
    sm.settle_staking(70, 5).unwrap();
    let mut sm = restart(&sm, 70);
    assert!(sm.upgrades.proposals.is_empty());
    assert_eq!(sm.last_timestamp_ms(), time + 1);
    assert_eq!(sm.validator_name(&key(0)), Some("New-name_2.0"));
    let amount = sm.registry.get(&key(0)).unwrap().bonded;
    sm.registry.begin_unbond(&key(0), amount, 72).unwrap();
    sm.release_matured_stake(72).unwrap();
    assert_eq!(sm.validator_name(&key(0)), None);
    assert_eq!(restart(&sm, 72).validator_name(&key(1)), Some("Node01"));
}

#[test]
fn names_are_bounded_and_canonical() {
    use metadata::ValidatorName;
    for bad in ["", "ab", "a b", "Node/1", "abé", "x\ny", &"a".repeat(33)] {
        assert!(ValidatorName::parse(bad).is_err());
    }
    for valid in ["a_1", &"Z".repeat(32)] {
        let name = ValidatorName::parse(valid).unwrap();
        let mut bytes = vec![];
        name.encode(&mut bytes);
        assert_eq!(ValidatorName::decode(&bytes).unwrap(), (name, bytes.len()));
        bytes.pop();
        assert!(ValidatorName::decode(&bytes).is_err());
    }
    assert!(ValidatorName::decode(&[3, 0xff, 0, 1]).is_err());
}

fn asset_parent(release: [u8; 32]) -> StateMachine {
    let (mut sm, _) = approved();
    sm.migrate_for_block(41).unwrap();
    for (version, release, first) in [(5, upgrades::v5_release(), 61), (6, release, 81)] {
        let proposal = submit(
            &mut sm,
            0,
            first - 19,
            TxBody::ProposeUpgrade {
                version,
                release,
                first,
            },
        )
        .unwrap();
        for id in 0..3 {
            submit(&mut sm, id, first - 18, TxBody::UpgradeReady { proposal }).unwrap();
        }
        sm.settle_staking(first - 11, version - 1).unwrap();
        sm = restart(&sm, first - 11);
        sm.settle_staking(first - 1, version - 1).unwrap();
        sm = restart(&sm, first - 1);
        if version == 5 {
            sm.migrate_for_block(first).unwrap();
            sm.metadata.record_time(1_800_000_000_000).unwrap();
        }
    }
    sm
}

#[test]
fn v6_migrates_once_and_preserves_prior_state_and_receipts() {
    let mut sm = asset_parent(upgrades::v6_release());
    let mut replay = restart(&sm, 80);
    let mut expected = sm.export_snapshot();
    let before = sm.state_root();
    let proposal = sm.upgrades.scheduled.unwrap();
    assert!(sm.supports_height(81));
    assert_eq!(sm.asset_supply(1), None);
    let transfer = TxBody::AssetTransfer {
        asset_id: 1,
        recipient: Address([7; 32]),
        value: 1,
    };
    for h in [80, 81] {
        assert_eq!(
            submit(&mut sm, 0, h, transfer.clone()),
            Err(CoreError::InvalidAssetTransfer)
        );
        assert_eq!(sm.export_snapshot(), expected);
    }
    let mut invalid = expected.clone();
    invalid.assets.mint(Address([4; 32]), 1).unwrap();
    assert!(StateMachine::from_snapshot(sm.validator_set.clone(), invalid).is_err());
    expected.upgrades = Upgrades {
        v4: sm.upgrades.v4.clone(),
        v5: sm.upgrades.v5.clone(),
        v6: Some(upgrades::Approval {
            proposal,
            first: 81,
            release: upgrades::v6_release(),
        }),
        ..Default::default()
    };
    sm.migrate_for_block(81).unwrap();
    replay.migrate_for_block(81).unwrap();
    assert_eq!(sm.export_snapshot(), expected);
    assert_ne!(before, sm.state_root());
    assert_eq!(restart(&sm, 81).state_root(), replay.state_root());
    assert_eq!(sm.asset_supply(1), Some(0));
    assert_eq!(sm.asset_supply(0), None);
    assert!(sm.migrate_for_block(81).is_err());
    sm.settle_staking(90, 6).unwrap();
    assert_eq!(restart(&sm, 90).upgrades.v6, expected.upgrades.v6);
}

#[test]
fn v6_wrong_release_halts_before_mutating_the_parent() {
    let mut sm = asset_parent([42; 32]);
    let parent = sm.export_snapshot();
    assert!(!sm.supports_height(81));
    assert_eq!(
        sm.migrate_for_block(81),
        Err(CoreError::UpgradeRequired {
            height: 81,
            version: 6
        })
    );
    assert_eq!(sm.export_snapshot(), parent);
}

#[test]
fn v6_signed_transfers_charge_native_fees_and_reject_replay_atomically() {
    let mut sm = asset_parent(upgrades::v6_release());
    sm.migrate_for_block(81).unwrap();
    let kp = crate::genesis::dev_keypair(0);
    let sender = Address::from_public_key(&kp.public.0);
    let recipient = Address([7; 32]);
    let proposer = Address([8; 32]);
    let mut ctx = sm.tx_context(82);
    ctx.proposer = Some(proposer);
    sm.base_fee = 3;
    let original = sm.account(&sender).unwrap().clone();
    let chain = *sm.chain_id();
    let sign = |asset_id, value| {
        let tx = Transaction {
            sender: kp.public.0,
            nonce: original.nonce,
            fee_cap: 5,
            tip: 2,
            body: TxBody::AssetTransfer {
                asset_id,
                recipient,
                value,
            },
        };
        let signature = kp.sign(&tx.signing_bytes(&chain)).0;
        SignedTransaction { tx, signature }
    };
    let signed = sign(1, 25);
    assert!(!signed.verify(&[2; 32]));
    let mut changed = signed.clone();
    changed.tx.body = TxBody::AssetTransfer {
        asset_id: 2,
        recipient,
        value: 25,
    };
    assert!(!changed.verify(&chain));
    let empty = sm.state_root();
    assert!(sm.apply_transaction(&signed, ctx).is_err());
    // Only test state is funded. No transaction can issue an asset.
    sm.assets.mint(sender, 40).unwrap();
    assert_ne!(sm.state_root(), empty);
    let mut same_supply = sm.clone();
    same_supply.assets.mint(sender, 1).unwrap();
    same_supply.assets.burn(sender, 1).unwrap();
    assert_ne!(sm.state_root(), same_supply.state_root());
    let mut redistributed = sm.clone();
    redistributed.assets.transfer(sender, recipient, 1).unwrap();
    assert_ne!(sm.state_root(), redistributed.state_root());
    let before = sm.export_snapshot();
    for bad in [sign(0, 1), sign(2, 1), sign(1, 0), sign(1, 41), changed] {
        assert!(sm.apply_transaction(&bad, ctx).is_err());
        assert_eq!(sm.export_snapshot(), before);
    }
    let mut replay = restart(&sm, 81);
    for node in [&mut sm, &mut replay] {
        node.apply_transaction(&signed, ctx).unwrap();
        let after = node.export_snapshot();
        assert!(matches!(
            node.apply_transaction(&signed, ctx),
            Err(CoreError::InvalidNonce { .. })
        ));
        assert_eq!(after, node.export_snapshot());
        assert_eq!(node.asset_supply(1), Some(40));
        assert_eq!(node.asset_balance(1, sender), Some(15));
        assert_eq!(node.asset_balance(1, recipient), Some(25));
        assert_eq!(node.account(&sender).unwrap().balance, original.balance - 5);
        assert_eq!(node.account(&sender).unwrap().nonce, original.nonce + 1);
        assert_eq!(node.account(&proposer).unwrap().balance, 2);
        assert!(node.account(&recipient).is_none());
    }
    assert_eq!(restart(&sm, 82).state_root(), replay.state_root());
}

pub(super) fn token_parent(release: [u8; 32], voters: u8) -> StateMachine {
    let mut sm = canonical_rotation_tests::scheduled(upgrades::v9_release());
    sm.migrate_for_block(141).unwrap();
    let proposal = submit(
        &mut sm,
        0,
        142,
        TxBody::ProposeUpgrade {
            version: upgrades::V10,
            release,
            first: 161,
        },
    )
    .unwrap();
    for id in 0..voters {
        submit(&mut sm, id, 143, TxBody::UpgradeReady { proposal }).unwrap();
    }
    sm.settle_staking(150, upgrades::V9).unwrap();
    sm = restart(&sm, 150);
    sm.settle_staking(160, upgrades::V9).unwrap();
    restart(&sm, 160)
}

#[test]
fn token_upgrade_requires_quorum_and_matching_release() {
    let mut minority = token_parent(upgrades::v10_release(), 2);
    minority.migrate_for_block(161).unwrap();
    assert_eq!(minority.protocol_version_at(161), upgrades::V9);
    assert!(minority.upgrades.v10.is_none());

    let mut wrong = token_parent([42; 32], 3);
    let before = wrong.export_snapshot();
    assert!(!wrong.supports_height(161));
    assert!(wrong.migrate_for_block(161).is_err());
    assert_eq!(before, wrong.export_snapshot());

    let mut sm = token_parent(upgrades::v10_release(), 3);
    let mut replay = restart(&sm, 160);
    assert!(sm.supports_height(161));
    let mut expected = sm.export_snapshot();
    let proposal = expected.upgrades.scheduled.take().unwrap();
    expected.upgrades.proposals.clear();
    expected.upgrades.votes.clear();
    expected.upgrades.v10 = Some(upgrades::Approval {
        proposal,
        release: upgrades::v10_release(),
        first: 161,
    });
    sm.migrate_for_block(161).unwrap();
    assert_eq!(expected, sm.export_snapshot());
    replay.migrate_for_block(161).unwrap();
    assert_eq!(sm.state_root(), restart(&replay, 161).state_root());
    sm.settle_staking(170, upgrades::V10).unwrap();
    assert!(restart(&sm, 170).upgrades.v10.is_some());
}

#[path = "pool_tests.rs"]
mod pool_tests;

#[path = "canonical_rotation_tests.rs"]
mod canonical_rotation_tests;
