use super::*;
use crate::{
    rotation::{Role, RotationContext, RotationProof},
    state::rotations::RotationPlan,
    Decode, Transaction,
};

fn request(
    sm: &StateMachine,
    owner: &DsaKeypair,
    next: &DsaKeypair,
    first: u64,
) -> SignedTransaction {
    signed_change(sm, owner, owner, next, first, 0)
}
fn signed_change(
    sm: &StateMachine,
    owner: &DsaKeypair,
    current: &DsaKeypair,
    next: &DsaKeypair,
    first: u64,
    generation: u64,
) -> SignedTransaction {
    let ctx = RotationContext {
        chain_id: *sm.chain_id(),
        authority: owner.public.clone(),
        current: current.public.clone(),
        generation,
        effective_height: first,
    };
    let proof = RotationProof {
        incoming: next.public.clone(),
        authorization: owner.sign(&ctx.signing_bytes(&next.public, Role::Authority)),
        possession: next.sign(&ctx.signing_bytes(&next.public, Role::Incoming)),
    };
    let tx = Transaction {
        sender: owner.public.0,
        nonce: 0,
        fee_cap: 0,
        tip: 0,
        body: TxBody::RotateSigner {
            first,
            proof: Box::new(proof),
        },
    };
    SignedTransaction {
        signature: owner.sign(&tx.signing_bytes(sm.chain_id())).0,
        tx,
    }
}

#[test]
fn boundary_votes_follow_the_correct_signer_and_keep_power() {
    let (mut sm, k) = bonded_state(&[(0, 100), (1, 100), (2, 100), (3, 100)]);
    sm.settle_staking(10, 2).unwrap();
    let mut plan = RotationPlan::default();
    let signed = request(&sm, &k[0], &k[4], 21);
    let mut bytes = Vec::new();
    signed.encode(&mut bytes);
    assert_eq!(
        SignedTransaction::decode(&bytes).unwrap(),
        (signed.clone(), bytes.len())
    );
    assert!(SignedTransaction::decode(&bytes[..bytes.len() - 1]).is_err());
    assert!(sm.validate_transaction(&signed, sm.tx_context(20)).is_err());
    plan.schedule(&sm, 20, &signed).unwrap();
    assert!(plan.view_at(&sm, 21).is_none());
    sm.settle_staking(20, 2).unwrap();
    let id = sm.view_at(20).position_of(&k[0].public.0).unwrap();
    for height in [21, 20] {
        let view = plan.view_at(&sm, height).unwrap();
        assert_eq!(view.power(id), 100);
        let vote = Vote {
            height,
            validator: id,
            round: 0,
            vote_type: VoteType::Precommit,
            block_hash: [1; 32],
        };
        for signer in [0, 4] {
            let sig = k[signer].sign(&vote_signing_bytes(sm.chain_id(), &vote));
            assert_eq!(
                verify_signed_vote(sm.chain_id(), &view, &vote, &sig.0),
                signer == if height == 20 { 0 } else { 4 }
            );
        }
    }
}

#[test]
fn scheduling_checks_context_before_reserving_a_signer() {
    let (mut sm, k) = bonded_state(&[(0, 100), (1, 100), (2, 100), (3, 100)]);
    sm.settle_staking(10, 2).unwrap();
    let mut plan = RotationPlan::default();
    let good = request(&sm, &k[0], &k[4], 21);
    let mut bad = good.clone();
    bad.signature[0] ^= 1;
    assert_eq!(
        plan.schedule(&sm, 11, &bad),
        Err(CoreError::InvalidSignature)
    );
    bad.tx.nonce = 1;
    bad.signature = k[0].sign(&bad.tx.signing_bytes(sm.chain_id())).0;
    assert!(matches!(
        plan.schedule(&sm, 11, &bad),
        Err(CoreError::InvalidNonce { .. })
    ));
    for (owner, incoming, first) in [(0, 4, 20), (0, 4, 31), (5, 4, 21), (0, 1, 21)] {
        assert!(plan
            .schedule(&sm, 11, &request(&sm, &k[owner], &k[incoming], first))
            .is_err());
    }
    plan.schedule(&sm, 11, &good).unwrap();
    assert!(plan.schedule(&sm, 12, &good).is_err());
    assert!(plan
        .schedule(&sm, 12, &request(&sm, &k[1], &k[4], 21))
        .is_err());
    assert!(plan
        .schedule(&sm, 12, &request(&sm, &k[0], &k[5], 21))
        .is_err());
}

#[test]
fn next_rotation_requires_current_assignment_and_generation() {
    let (mut sm, k) = bonded_state(&[(0, 100), (1, 100), (2, 100), (3, 100)]);
    sm.settle_staking(10, 2).unwrap();
    let mut plan = RotationPlan::default();
    plan.schedule(&sm, 19, &request(&sm, &k[0], &k[4], 21))
        .unwrap();
    sm.settle_staking(20, 2).unwrap();
    for (current, generation) in [(0, 1), (4, 0)] {
        let stale = signed_change(&sm, &k[0], &k[current], &k[5], 31, generation);
        assert_eq!(
            plan.schedule(&sm, 21, &stale),
            Err(CoreError::InvalidSignature)
        );
    }
    plan.schedule(&sm, 21, &signed_change(&sm, &k[0], &k[4], &k[5], 31, 1))
        .unwrap();
    sm.settle_staking(30, 2).unwrap();
    for (height, signer) in [(30, 4), (31, 5)] {
        let id = sm.view_at(height).position_of(&k[0].public.0).unwrap();
        assert_eq!(
            plan.view_at(&sm, height)
                .unwrap()
                .position_of(&k[signer].public.0),
            Some(id)
        );
    }
}
