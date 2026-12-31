use super::*;
use crate::state::view_tests::{block_at, certify, rotation::request};
use crate::{Block, Checkpoint};

pub(super) fn scheduled(release: [u8; 32]) -> StateMachine {
    let mut sm = pool_tests::parent(upgrades::v7_release());
    sm.migrate_for_block(101).unwrap();
    for (h, version, digest) in [(101, 8, upgrades::v8_release()), (121, 9, release)] {
        if h == 121 {
            sm.migrate_for_block(h).unwrap();
        }
        let proposal = submit(
            &mut sm,
            0,
            h + 1,
            TxBody::ProposeUpgrade {
                version,
                release: digest,
                first: h + 20,
            },
        )
        .unwrap();
        for i in 0..3 {
            submit(&mut sm, i, h + 2, TxBody::UpgradeReady { proposal }).unwrap();
        }
        sm.settle_staking(h + 9, version - 1).unwrap();
        sm.settle_staking(h + 19, version - 1).unwrap();
    }
    restart(&sm, 140)
}

fn certify_with(sm: &StateMachine, b: &mut Block, first: u8) {
    let keys = [first, 1, 2, 3].map(dev_validator_keypair);
    certify(sm, b, &keys.iter().collect::<Vec<_>>());
}

#[test]
fn unknown_rotation_release_stops_before_migration() {
    let mut sm = scheduled([42; 32]);
    let before = sm.export_snapshot();
    assert!(!sm.supports_height(141));
    assert!(sm.migrate_for_block(141).is_err());
    assert_eq!(sm.export_snapshot(), before);
}

#[test]
fn rotation_finalizes_once_and_recovers_from_checkpoint() {
    let mut sm = scheduled(upgrades::v9_release());
    let owner = dev_validator_keypair(0);
    let replacement = dev_validator_keypair(4);
    let addr = Address::from_public_key(&owner.public.0);
    let nonce = sm.account(&addr).unwrap().nonce;
    sm.insert_account(
        addr,
        Account {
            balance: 100,
            nonce,
        },
    );
    let mut signed = request(&sm, &owner, &replacement, 151);
    signed.tx.nonce = nonce;
    signed.tx.fee_cap = 3;
    signed.tx.tip = 2;
    signed.signature = owner.sign(&signed.tx.signing_bytes(sm.chain_id())).0;
    assert!(sm
        .validate_transaction(&signed, sm.tx_context(140))
        .is_err());
    let mut previous = block_at(140);
    previous.header.protocol_version = 8;
    previous.header.state_root = sm.state_root();
    certify_with(&sm, &mut previous, 0);
    for height in 141..=151 {
        let mut b = block_at(height);
        b.header.protocol_version = 9;
        b.header.timestamp = sm.last_timestamp_ms() + 1;
        b.header.proposer = sm
            .view_at(height)
            .position_of(&dev_validator_keypair(1).public.0)
            .unwrap();
        b.header.prev_hash = previous.hash();
        b.last_commit_precommits = previous.commit_precommits.clone();
        if height == 141 {
            b.transactions.push(signed.clone());
        }
        let before = sm.export_snapshot();
        b.header.state_root = sm.preview_state_root_after_proposal(&b).unwrap();
        assert_eq!(sm.export_snapshot(), before);
        let signer = if height < 151 { 0 } else { 4 };
        certify_with(&sm, &mut b, signer);
        if height == 141 {
            let mut bad = b.clone();
            bad.header.state_root[0] ^= 1;
            certify_with(&sm, &mut bad, 0);
            assert!(matches!(
                sm.apply_block(&bad),
                Err(CoreError::InvalidStateRoot { .. })
            ));
            assert_eq!(sm.export_snapshot(), before);
        }
        sm.audit_block(&b);
        assert_eq!(sm.account(&addr).unwrap().nonce, nonce + 1);
        assert_eq!(sm.account(&addr).unwrap().balance, 98);
        assert!(sm
            .validate_transaction(&signed, sm.tx_context(height))
            .is_err());
        sm = restart(&sm, height);
        if matches!(height, 141 | 150 | 151) {
            let cp = Checkpoint {
                height,
                block_hash: b.hash(),
            };
            let recover = |snapshot| {
                StateMachine::from_checkpoint(
                    sm.validator_set.clone(),
                    sm.chain_id(),
                    cp,
                    &b,
                    snapshot,
                )
            };
            let mut altered = sm.export_snapshot();
            altered.rotations = Default::default();
            assert!(recover(altered).is_err());
            sm = recover(sm.export_snapshot()).unwrap();
        }
        previous = b;
    }
    let id = sm.view_at(150).position_of(&owner.public.0).unwrap();
    assert_eq!(sm.view_at(151).position_of(&replacement.public.0), Some(id));
    assert!(sm.view_at(151).position_of(&owner.public.0).is_none());

    check_historical_slashing(&sm, id);
    // Even a fully funded incoming signer cannot claim a second seat.
    let other = Address::from_public_key(&replacement.public.0);
    sm.insert_account(
        other,
        Account {
            balance: 1_000_000,
            nonce: 0,
        },
    );
    let before = sm.state_root();
    assert_eq!(
        submit(
            &mut sm,
            4,
            152,
            TxBody::Bond {
                amount: 1_000_000,
                kem_key: [1; qubit_crypto::KEM_PUBKEY_LEN]
            }
        ),
        Err(CoreError::InvalidUpgrade("reserved consensus signer"))
    );
    assert_eq!(sm.state_root(), before);

    // Model withdrawal after the offence window. Keep the mapping until
    // both retained sets stop referring to the old authority.
    let key = &owner.public.0;
    let stake = sm.registry.get(key).unwrap().bonded;
    sm.registry.begin_unbond(key, stake, 152).unwrap();
    sm.settle_staking(152, 9).unwrap();
    assert!(sm.registry.get(key).is_none());
    let mut sm = restart(&sm, 152);
    assert_eq!(sm.rotations.signer(key, 151), replacement.public.0);
    sm.settle_staking(160, 9).unwrap();
    sm.settle_staking(170, 9).unwrap();
    assert_eq!(sm.rotations, Default::default());
    restart(&sm, 170);
}

fn check_historical_slashing(sm: &StateMachine, id: crate::validator::ValidatorId) {
    use crate::{vote_signing_bytes, SignedVote, Vote};
    let authority = dev_validator_keypair(0).public.0;
    let initial = sm.registry().get(&authority).unwrap().bonded;
    for (height, correct, wrong) in [(150, 0, 4), (151, 4, 0)] {
        let pair = |key| {
            let kp = dev_validator_keypair(key);
            let sign = |byte| {
                let vote = Vote {
                    vote_type: VoteType::Prevote,
                    height,
                    round: 0,
                    block_hash: [byte; 32],
                    validator: id,
                };
                let signature = kp.sign(&vote_signing_bytes(sm.chain_id(), &vote)).0;
                SignedVote { vote, signature }
            };
            EquivocationEvidence {
                signer: kp.public.0,
                vote_a: sign(1),
                vote_b: sign(2),
            }
        };
        let mut candidate = sm.clone();
        let proof = pair(correct);
        assert!(candidate.apply_evidence_at(&pair(wrong), 152).is_err());
        assert_eq!(candidate.state_root(), sm.state_root());
        candidate.apply_evidence_at(&proof, 152).unwrap();
        let mut restored = restart(&candidate, 152);
        let entry = restored.registry().get(&authority).unwrap();
        assert!(entry.banned && entry.bonded < initial);
        assert!(restored.evidence_applied(&proof.evidence_hash()));
        assert!(restored.apply_evidence_at(&proof, 153).is_err());
    }
}
