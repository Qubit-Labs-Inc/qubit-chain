use qubit_core::{
    rotation::{Role, RotationContext, RotationProof},
    CoreError,
};
use qubit_crypto::DsaKeypair;

fn key(id: u8) -> DsaKeypair {
    qubit_core::validator_keys::dev_validator_keypair(id)
}

fn context() -> RotationContext {
    RotationContext {
        chain_id: [42; 32],
        authority: key(0).public,
        current: key(1).public,
        generation: 1,
        effective_height: 1001,
    }
}

fn proof(ctx: &RotationContext, id: u8) -> RotationProof {
    let next = key(id);
    RotationProof {
        authorization: key(0).sign(&ctx.signing_bytes(&next.public, Role::Authority)),
        possession: next.sign(&ctx.signing_bytes(&next.public, Role::Incoming)),
        incoming: next.public,
    }
}

#[test]
fn initial_and_subsequent_rotations_round_trip() {
    let ctx = context();
    let first = RotationContext {
        current: ctx.authority.clone(),
        generation: 0,
        ..ctx.clone()
    };
    for ctx in [first, ctx] {
        let bytes = proof(&ctx, 2).to_bytes();
        assert_eq!(bytes.len(), 8572);
        let parsed = RotationProof::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.to_bytes(), bytes);
        parsed.verify(&ctx).unwrap();
    }
}

#[test]
fn context_is_bound_to_both_signatures() {
    let ctx = context();
    let original = proof(&ctx, 2);
    for changed in [
        RotationContext {
            chain_id: [43; 32],
            ..ctx.clone()
        },
        RotationContext {
            current: key(3).public,
            ..ctx.clone()
        },
        RotationContext {
            authority: key(3).public,
            ..ctx.clone()
        },
        RotationContext {
            generation: 2,
            ..ctx.clone()
        },
        RotationContext {
            effective_height: 2001,
            ..ctx.clone()
        },
    ] {
        assert_eq!(original.verify(&changed), Err(CoreError::InvalidSignature));
        let owner = if changed.authority == ctx.authority {
            key(0)
        } else {
            key(3)
        };
        let updated = RotationProof {
            authorization: owner.sign(&changed.signing_bytes(&original.incoming, Role::Authority)),
            possession: original.possession.clone(),
            incoming: original.incoming.clone(),
        };
        assert_eq!(updated.verify(&changed), Err(CoreError::InvalidSignature));
    }
}

#[test]
fn requires_owner_and_incoming_in_their_own_roles() {
    let ctx = context();
    let mut p = proof(&ctx, 2);
    p.possession = key(2).sign(&ctx.signing_bytes(&p.incoming, Role::Authority));
    assert_eq!(p.verify(&ctx), Err(CoreError::InvalidSignature));
    let mut p = proof(&ctx, 2);
    p.authorization = key(1).sign(&ctx.signing_bytes(&p.incoming, Role::Authority));
    assert_eq!(p.verify(&ctx), Err(CoreError::InvalidSignature));
    let mut p = proof(&ctx, 2);
    p.incoming = key(3).public;
    assert_eq!(p.verify(&ctx), Err(CoreError::InvalidSignature));
}

#[test]
fn rejects_noop_authority_reuse_and_invalid_counters() {
    let ctx = context();
    for id in [0, 1] {
        assert!(proof(&ctx, id).verify(&ctx).is_err());
    }
    for invalid in [
        RotationContext {
            effective_height: 0,
            ..ctx.clone()
        },
        RotationContext {
            generation: u64::MAX,
            ..ctx
        },
    ] {
        assert!(proof(&invalid, 2).verify(&invalid).is_err());
    }
}

#[test]
fn rejects_unknown_formats_and_wrong_lengths() {
    let bytes = proof(&context(), 2).to_bytes();
    for n in [0, 1, 2, bytes.len() - 1] {
        assert!(RotationProof::from_bytes(&bytes[..n]).is_err());
    }
    for i in [0, 1] {
        let mut other = bytes.clone();
        other[i] = 2;
        assert!(RotationProof::from_bytes(&other).is_err());
    }
    let mut extra = bytes;
    extra.push(0);
    assert!(RotationProof::from_bytes(&extra).is_err());
}
