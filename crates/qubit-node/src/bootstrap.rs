//! Durable load-or-genesis: construct the consensus engine at startup.
//!
//! This is also where the chain's root of identity trust — the validator set —
//! is reconciled. The set is embedded in the atomic genesis commit (see
//! [`qubit_storage::ChainStore::commit_genesis`]); on resume it is loaded from
//! durable storage and cross-checked against any local `--validator-set` file so
//! operator drift is caught, while a node with valid persisted genesis is never
//! fully dependent on that external file surviving every restart.

use std::path::Path;
use std::sync::Arc;

use qubit_consensus::engine::ConsensusEngine;
use qubit_core::{
    dev_accounts, genesis_on, protocol::ProtocolSchedule, StakingParams, StateMachine,
    ValidatorKeyMaterial, ValidatorSetKeys,
};
use qubit_storage::ChainStore;

use crate::config::NetworkOptions;
use crate::keys::{self, KeyMode};
use qubit_node::persistence::StoreJournal;

/// Everything startup needs after durable load-or-genesis: the engine, the open
/// store, this node's private material, and the authoritative validator set.
pub struct Bootstrapped {
    pub engine: ConsensusEngine,
    pub store: Arc<ChainStore>,
    pub material: ValidatorKeyMaterial,
    pub offline_authority: Option<qubit_crypto::DsaPublicKey>,
    pub validator_set: ValidatorSetKeys,
}

/// Build the consensus engine, resuming from durable state when available.
pub fn bootstrap_engine(
    validator_id: u8,
    data_dir: &Path,
    key_mode: &KeyMode,
    network: &NetworkOptions,
    join: bool,
) -> Result<Bootstrapped, String> {
    let db_path = data_dir.join(format!("validator-{validator_id}.redb"));
    let delegated = matches!(key_mode, KeyMode::Delegated { .. });
    if delegated && !db_path.is_file() {
        return Err("offline authority requires the existing validator database".into());
    }
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("create data dir {}: {e}", data_dir.display()))?;
    let store = Arc::new(ChainStore::open(&db_path).map_err(|e| format!("open store: {e}"))?);

    let material = keys::resolve_material(key_mode, validator_id)?;
    let external = keys::load_external_set(key_mode)?;

    match store
        .load_snapshot()
        .map_err(|e| format!("load snapshot: {e}"))?
    {
        Some(snapshot) => {
            let persisted = store
                .load_validator_set()
                .map_err(|e| format!("load validator-set: {e}"))?;
            if delegated && persisted.is_none() {
                return Err("missing embedded validator set for delegated restart".into());
            }
            let validator_set = reconcile_validator_set(persisted, external)?;
            if !delegated {
                check_identity(&validator_set, validator_id, &material, join)?;
            } else if !join && !validator_set.contains(validator_id) {
                return Err("unknown genesis validator".into());
            }

            let height = snapshot.finalized_height;
            // Tip-only integrity check: refuse a torn store, but do NOT load
            // 0..=height into RAM (ML-DSA commit certs make that O(height) GiB).
            let (tip_commit, tip_root) = match store
                .load_block(height)
                .map_err(|e| format!("load tip block {height}: {e}"))?
            {
                Some(tip) => {
                    let tip_hash = tip.hash();
                    if tip_hash != snapshot.last_finalized_hash {
                        return Err(format!(
                            "inconsistent store: tip block {height} hash mismatch vs snapshot"
                        ));
                    }
                    // The next proposal must carry this block's commit.
                    (tip.commit_precommits, tip.header.state_root)
                }
                None => {
                    return Err(format!(
                        "inconsistent store: missing tip block at height {height}"
                    ));
                }
            };
            tracing::info!(
                validator = validator_id,
                height,
                path = %db_path.display(),
                "resuming from durable state"
            );
            let mut engine = ConsensusEngine::from_snapshot(
                engine_seat(validator_id, join),
                snapshot,
                material.dsa.clone(),
                validator_set.clone(),
            )
            .map_err(|e| format!("durable state does not match the validator set: {e:?}"))?;
            if join {
                engine = engine.as_outsider();
            }
            let offline_authority = if let KeyMode::Delegated { authority, .. } = key_mode {
                if engine.state().state_root() != tip_root {
                    return Err("delegated snapshot does not match finalized state root".into());
                }
                let next = height.checked_add(1).ok_or("invalid finalized height")?;
                let key = engine
                    .state()
                    .active_set_at(next)
                    .and_then(|set| {
                        set.members.iter().find(|m| {
                            qubit_network::NodeId::from_public_key(&qubit_crypto::DsaPublicKey(
                                m.key,
                            )) == *authority
                        })
                    })
                    .ok_or("offline authority has no active seat")?
                    .key;
                let genesis_id =
                    (0..validator_set.len()).find(|i| validator_set.dsa(*i as u8).0 == key);
                if genesis_id != (!join).then_some(validator_id as usize) {
                    return Err("offline authority does not match --id or --join".into());
                }
                engine = engine.resume_delegated(key)?;
                Some(qubit_crypto::DsaPublicKey(key))
            } else {
                None
            };
            // Reload what this validator already signed for the live height, so
            // the restart cannot sign a different vote for the same round.
            let saved = store
                .load_vote_records(height + 1)
                .map_err(|e| format!("load vote journal: {e}"))?;
            engine.restore_vote_records(saved);
            let proposals = store
                .load_proposal_records(height + 1)
                .map_err(|e| format!("load proposal journal: {e}"))?;
            engine.restore_proposal_records(proposals);
            engine.set_last_commit(tip_commit);
            match store.load_late_precommits(height) {
                Ok(votes) => engine.restore_late_precommits(votes),
                Err(error) => {
                    tracing::warn!(%error, height, "using original tip certificate without supplementary votes")
                }
            }
            engine.set_vote_journal(Box::new(StoreJournal(Arc::clone(&store))));
            Ok(Bootstrapped {
                engine,
                store,
                material,
                offline_authority,
                validator_set,
            })
        }
        None if delegated => Err("delegated restart requires a finalized snapshot".into()),
        None => {
            let validator_set = external.ok_or_else(|| {
                "no validator-set available for genesis: durable store is empty and no \
                 --validator-set file was provided"
                    .to_string()
            })?;
            check_identity(&validator_set, validator_id, &material, join)?;

            tracing::info!(
                validator = validator_id,
                path = %db_path.display(),
                "no durable state; initializing from genesis"
            );
            // Only a dev network gets the funded dev accounts: their secret keys
            // are derived from public constants, so on a real network anyone
            // could spend them.
            let (state, genesis_block) = match key_mode {
                KeyMode::Delegated { .. } => {
                    unreachable!("delegated startup cannot initialize genesis")
                }
                KeyMode::File {
                    genesis: Some(path),
                    ..
                } => keys::load_genesis(path)?.build()?,
                KeyMode::Dev { .. } => {
                    genesis_on(configured_state(&validator_set, network)?, &dev_accounts())
                }
                // A real network begins under staking, from a genesis file every
                // node loads identically. Without one this node would invent a
                // fixed-validator chain of its own, which the other nodes could
                // not join and which cannot punish a double-signer safely.
                KeyMode::File { .. } => {
                    return Err(
                        "this node has no durable state and no --genesis file; a real \
                         network starts from a genesis file (see `genesis check`). \
                         --dev-keys is the only way to start without one"
                            .to_string(),
                    );
                }
            };
            let mut engine = ConsensusEngine::with_genesis(
                engine_seat(validator_id, join),
                state,
                &genesis_block,
                material.dsa.clone(),
                validator_set.clone(),
            );
            if join {
                engine = engine.as_outsider();
            }
            engine.set_vote_journal(Box::new(StoreJournal(Arc::clone(&store))));
            // Genesis is the one commit that embeds the validator set, atomically
            // alongside the block + snapshot (reuses the two-phase redb txn).
            store
                .commit_genesis(&genesis_block, &engine.chain_snapshot(), &validator_set)
                .map_err(|e| format!("commit genesis: {e}"))?;
            Ok(Bootstrapped {
                engine,
                store,
                material,
                offline_authority: None,
                validator_set,
            })
        }
    }
}

/// A fresh state carrying the rules the network options ask for.
fn configured_state(
    validator_set: &ValidatorSetKeys,
    network: &NetworkOptions,
) -> Result<StateMachine, String> {
    let mut state = StateMachine::new(validator_set.clone());
    if let Some(height) = network.staking_from {
        let schedule = ProtocolSchedule::new(vec![(0, 1), (height, 2)])
            .map_err(|e| format!("--staking-from: {e:?}"))?;
        state = state.with_protocol_schedule(schedule);
    }
    if let Some(epoch_blocks) = network.epoch_blocks {
        let staking = StakingParams {
            epoch_blocks,
            // Dev accounts hold small round numbers, so the flat minimum is small too.
            fee: qubit_core::FeeParams::DEV,
            ..StakingParams::default()
        };
        staking
            .validate()
            .map_err(|e| format!("--epoch-blocks: {e:?}"))?;
        state = state.with_staking_params(staking);
    }
    Ok(state)
}

/// The seat the engine is built with. A joining node has none of its own, and
/// the engine's constructors need some genesis seat to start from, so it gets
/// seat 0 and is turned into an outsider right after.
fn engine_seat(validator_id: u8, join: bool) -> u8 {
    if join {
        0
    } else {
        validator_id
    }
}

/// A genesis validator must match its row of the validator set. A joining node
/// must not be in the set at all: if its key is already there, it should start
/// without `--join` and keep the seat it has.
fn check_identity(
    set: &ValidatorSetKeys,
    validator_id: u8,
    material: &ValidatorKeyMaterial,
    join: bool,
) -> Result<(), String> {
    if !join {
        return assert_local(set, validator_id, material);
    }
    let already_there = (0..set.len()).any(|i| set.dsa(i as u8).0 == material.dsa.public.0);
    if already_there {
        return Err(
            "--join is for nodes outside the genesis validator set, but this key is in it; \
             start without --join"
                .into(),
        );
    }
    Ok(())
}

/// Confirm this node's own public keys match its row in the authoritative set,
/// so a swapped registry entry or wrong key file refuses startup loudly.
fn assert_local(
    set: &ValidatorSetKeys,
    validator_id: u8,
    material: &ValidatorKeyMaterial,
) -> Result<(), String> {
    set.assert_local_keys(validator_id, &material.dsa.public, &material.kem.public)
        .map_err(|e| format!("local key vs validator-set mismatch: {e:?}"))
}

/// Choose the authoritative validator set from the durably-persisted copy and
/// the (optional) local file, refusing on drift between the two.
fn reconcile_validator_set(
    persisted: Option<ValidatorSetKeys>,
    external: Option<ValidatorSetKeys>,
) -> Result<ValidatorSetKeys, String> {
    match (persisted, external) {
        (Some(p), Some(e)) => {
            if p != e {
                return Err("validator-set drift: local --validator-set file does not \
                     match the set embedded in durable genesis; refusing to start (restore \
                     the correct file, or remove it to trust persisted genesis)"
                    .into());
            }
            Ok(p)
        }
        (Some(p), None) => {
            tracing::warn!("no local validator-set file; using set embedded in durable genesis");
            Ok(p)
        }
        (None, Some(e)) => {
            tracing::warn!("durable store predates validator-set embedding; using local file");
            Ok(e)
        }
        (None, None) => Err("no validator-set available: none embedded in durable \
             storage and no --validator-set file provided"
            .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("qubit-boot-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn delegated_restart_never_creates_a_chain_or_signer() {
        let dir = tmp_dir("delegated");
        let data = dir.join("data");
        let signer = dir.join("signer");
        let mode = KeyMode::Delegated {
            authority: qubit_network::NodeId::from_public_key(
                ValidatorSetKeys::dev_derived().dsa(0),
            ),
            signer: signer.clone(),
            validator_set: dir.join("absent"),
            genesis: None,
        };
        let resume = || bootstrap_engine(0, &data, &mode, &NetworkOptions::default(), false);
        assert!(resume()
            .err()
            .unwrap()
            .contains("existing validator database"));
        assert!(!data.exists());
        std::fs::create_dir(&data).unwrap();
        drop(ChainStore::open(data.join("validator-0.redb")).unwrap());
        assert!(resume()
            .err()
            .unwrap()
            .contains("cannot load delegated signer"));
        assert!(!signer.exists());
        ValidatorKeyMaterial::generate().write(&signer).unwrap();
        assert!(resume().err().unwrap().contains("finalized snapshot"));
        drop(
            bootstrap_engine(0, &data, &KeyMode::dev(), &NetworkOptions::default(), false).unwrap(),
        );
        assert!(resume().is_err(), "genesis has no delegated signer");
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Task 1: a node whose local key-file pubkey is absent from its
    // validator-set row must refuse to start with a clear error.
    #[test]
    fn refuses_start_on_local_key_validator_set_mismatch() {
        let dir = tmp_dir("mismatch");
        let key_file = dir.join("validator.key");
        let vset_file = dir.join("validator-set");
        let data_dir = dir.join("data");

        // Local identity is a fresh random key; the validator-set is the dev
        // registry, so row 0 cannot match — simulates a swapped registry entry.
        ValidatorKeyMaterial::generate().write(&key_file).unwrap();
        ValidatorSetKeys::dev_derived().write(&vset_file).unwrap();

        let mode = KeyMode::File {
            require_existing: true,
            key_file,
            validator_set: vset_file,
            genesis: None,
        };
        match bootstrap_engine(0, &data_dir, &mode, &NetworkOptions::default(), false) {
            Err(err) => assert!(
                err.contains("does not match validator-set"),
                "unexpected error: {err}"
            ),
            Ok(_) => panic!("mismatched identity must refuse to start"),
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    // Without a genesis file a real node would invent a fixed-validator chain
    // of its own. It must refuse instead.
    #[test]
    fn a_real_node_with_no_state_and_no_genesis_refuses_to_start() {
        let dir = tmp_dir("nogenesis");
        let key_file = dir.join("validator.key");
        let vset_file = dir.join("validator-set");
        let data_dir = dir.join("data");

        let material = ValidatorKeyMaterial::generate();
        material.write(&key_file).unwrap();
        // A set that really contains this node, so only the missing genesis can fail.
        let dev = ValidatorSetKeys::dev_derived();
        let mut dsa: Vec<_> = (0..dev.len() as u8).map(|i| dev.dsa(i).clone()).collect();
        let mut kem: Vec<_> = (0..dev.len() as u8).map(|i| dev.kem(i).clone()).collect();
        dsa[0] = material.dsa.public.clone();
        kem[0] = material.kem.public.clone();
        ValidatorSetKeys::new(dsa, kem).write(&vset_file).unwrap();

        let mode = KeyMode::File {
            require_existing: true,
            key_file,
            validator_set: vset_file,
            genesis: None,
        };
        match bootstrap_engine(0, &data_dir, &mode, &NetworkOptions::default(), false) {
            Err(err) => assert!(err.contains("--genesis"), "unexpected error: {err}"),
            Ok(_) => panic!("a real node must not invent its own genesis"),
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    // A vote signed before a crash must be on disk, and a restarted node must
    // load it, otherwise it could sign a different vote for the same round.
    #[test]
    fn restart_reloads_the_votes_signed_before_it() {
        let dir = tmp_dir("journal");
        let data_dir = dir.join("data");

        // Validator 1 proposes height 1, so starting the height makes it sign.
        let first = bootstrap_engine(
            1,
            &data_dir,
            &KeyMode::dev(),
            &NetworkOptions::default(),
            false,
        )
        .unwrap();
        let mut engine = first.engine;
        engine.start_height(1);
        let saved = first.store.load_vote_records(1).unwrap();
        assert!(!saved.is_empty(), "the vote was signed but never saved");
        drop(engine);
        drop(first.store);

        let second = bootstrap_engine(
            1,
            &data_dir,
            &KeyMode::dev(),
            &NetworkOptions::default(),
            false,
        )
        .unwrap();
        assert_eq!(second.store.load_vote_records(1).unwrap(), saved);
        let _ = std::fs::remove_dir_all(dir);
    }

    // A real network built from fresh keys must start with nobody funded: the dev
    // accounts' secret keys are public, so funding them would hand out the money.
    #[test]
    fn a_fresh_key_network_does_not_fund_the_dev_accounts() {
        use qubit_core::{dev_keypair, Address, DEV_ACCOUNT_COUNT};
        let dir = tmp_dir("fresh-keys");
        let materials: Vec<_> = (0..qubit_core::VALIDATOR_COUNT)
            .map(|_| ValidatorKeyMaterial::generate())
            .collect();
        let set = ValidatorSetKeys::new(
            materials
                .iter()
                .map(|m| m.dsa.public.clone())
                .collect::<Vec<_>>(),
            materials
                .iter()
                .map(|m| m.kem.public.clone())
                .collect::<Vec<_>>(),
        );
        let key_file = dir.join("validator.key");
        let set_file = dir.join("validator-set");
        materials[0].write(&key_file).unwrap();
        set.write(&set_file).unwrap();

        // A real network starts from a genesis file: the validators' own keys
        // plus five owner addresses (none of them a dev account).
        let genesis_file = dir.join("genesis");
        let mut text = String::from("network fresh-key-test\n");
        for (i, name) in ["liquidity", "treasury", "founder", "awards", "reserve"]
            .iter()
            .enumerate()
        {
            text.push_str(&format!(
                "owner {name} {}\n",
                format!("{:02x}", i + 1).repeat(32)
            ));
        }
        for line in std::fs::read_to_string(&set_file).unwrap().lines() {
            if !line.trim().is_empty() && !line.trim_start().starts_with('#') {
                text.push_str(&format!("validator {line}\n"));
            }
        }
        std::fs::write(&genesis_file, text).unwrap();

        let mode = KeyMode::File {
            require_existing: true,
            key_file,
            validator_set: set_file,
            genesis: Some(genesis_file),
        };
        let booted = bootstrap_engine(
            0,
            &dir.join("data"),
            &mode,
            &NetworkOptions::default(),
            false,
        )
        .unwrap();
        for i in 0..DEV_ACCOUNT_COUNT as u8 {
            let addr = Address::from_public_key(&dev_keypair(i).public.0);
            let funded = booted
                .engine
                .state()
                .account(&addr)
                .map(|a| a.balance)
                .unwrap_or(0);
            assert_eq!(funded, 0, "dev account {i} must not be funded");
        }
        assert_ne!(
            booted.engine.state().chain_id(),
            &qubit_core::dev_chain_id(),
            "a fresh-key network must not share the dev chain id"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reconcile_refuses_on_drift() {
        // Two different sets: dev vs a set built from fresh random material.
        let a = ValidatorSetKeys::dev_derived();
        let b = {
            let mut dsa = Vec::new();
            let mut kem = Vec::new();
            for _ in 0..qubit_core::VALIDATOR_COUNT {
                let m = ValidatorKeyMaterial::generate();
                dsa.push(m.dsa.public);
                kem.push(m.kem.public);
            }
            ValidatorSetKeys::new(dsa, kem)
        };
        let err = reconcile_validator_set(Some(a), Some(b)).unwrap_err();
        assert!(err.contains("drift"), "unexpected error: {err}");
    }

    #[test]
    fn reconcile_uses_persisted_when_file_absent() {
        let set = ValidatorSetKeys::dev_derived();
        let chosen = reconcile_validator_set(Some(set.clone()), None).unwrap();
        assert_eq!(chosen, set);
    }

    #[test]
    fn restart_carries_verified_late_vote_into_child() {
        for before_write in [false, true] {
            check_restart(before_write, false);
        }
    }

    #[test]
    fn restart_rejects_invalid_late_signature() {
        check_restart(false, true);
    }

    fn check_restart(before_write: bool, corrupt: bool) {
        use qubit_consensus::{engine::ConsensusEvent, message::ConsensusMessage};
        use qubit_core::{
            consensus_signing::vote_signing_bytes, validator_keys::dev_validator_keypair,
            SignedVote, Vote, VoteType,
        };
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            bootstrap_engine(
                2,
                dir.path(),
                &KeyMode::dev(),
                &NetworkOptions::default(),
                false,
            )
            .unwrap()
        };
        let proposal = |events: Vec<ConsensusEvent>| {
            events
                .into_iter()
                .find_map(|event| match event {
                    ConsensusEvent::Broadcast(ConsensusMessage::Proposal(p)) => Some(p.block),
                    _ => None,
                })
                .expect("expected proposal")
        };
        let (state, genesis) = qubit_core::dev_genesis();
        let mut proposer = ConsensusEngine::with_dev_genesis(1, state, &genesis);
        let mut block = proposal(proposer.start_height(1));
        let hash = block.hash();
        let sign = |validator| {
            let vote = Vote {
                validator,
                height: 1,
                round: 0,
                vote_type: VoteType::Precommit,
                block_hash: hash,
            };
            let signature = dev_validator_keypair(validator)
                .sign(&vote_signing_bytes(proposer.state().chain_id(), &vote))
                .0;
            SignedVote { vote, signature }
        };
        block.commit_participants = qubit_core::ValidatorBitmap::empty(4);
        for seat in [0, 1, 3] {
            block.commit_participants.set(seat as usize);
            block.commit_precommits.push(sign(seat));
        }
        let mut node = open();
        node.engine.set_min_block_ticks(3);
        node.engine.start_height(1);
        let events = node.engine.apply_external_finalized_block(block);
        assert_eq!(node.engine.finalized_height(), 1);
        let persist =
            || qubit_node::persistence::persist_finalized_events(&node.store, &events).unwrap();
        if !before_write {
            persist();
        }
        let late = sign(2);
        node.engine
            .handle_message(ConsensusMessage::Vote(late.clone()));
        node.engine
            .handle_message(ConsensusMessage::Vote(late.clone()));
        assert_eq!(node.engine.participation().late_votes_accepted, 1);
        if before_write {
            persist();
        }
        assert_eq!(
            node.store.load_late_precommits(1).unwrap(),
            vec![late.clone()]
        );
        if corrupt {
            let mut bad = late.clone();
            bad.signature[0] ^= 1;
            node.store.record_late_precommit(&bad).unwrap();
        }
        drop(node);
        let mut restarted = open();
        let child = proposal(restarted.engine.start_height(2));
        if corrupt {
            assert_eq!(child.last_commit_precommits.len(), 3);
            return;
        }
        assert_eq!(child.last_commit_precommits.len(), 4);
        assert_eq!(child.last_commit_precommits[2], late);
        assert_eq!(restarted.engine.participation().late_votes_accepted, 0);
        // A second restart must reproduce the journaled proposal exactly.
        drop(restarted);
        let mut again = open();
        assert_eq!(proposal(again.engine.start_height(2)).hash(), child.hash());
        let mut next = child;
        next.commit_participants = qubit_core::ValidatorBitmap::empty(4);
        for validator in 0..3 {
            let vote = Vote {
                validator,
                height: 2,
                round: 0,
                vote_type: VoteType::Precommit,
                block_hash: next.hash(),
            };
            let signature = dev_validator_keypair(validator)
                .sign(&vote_signing_bytes(proposer.state().chain_id(), &vote))
                .0;
            next.commit_participants.set(validator as usize);
            next.commit_precommits.push(SignedVote { vote, signature });
        }
        let events = again.engine.apply_external_finalized_block(next);
        assert_eq!(again.engine.finalized_height(), 2);
        qubit_node::persistence::persist_finalized_events(&again.store, &events).unwrap();
        assert!(again.store.load_late_precommits(1).unwrap().is_empty());
    }
}
