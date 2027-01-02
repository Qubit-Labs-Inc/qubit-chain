#![cfg(feature = "shadow-accounts")]
#[path = "../examples/support/proposal.rs"]
mod proposal;
#[path = "../examples/support/mod.rs"]
mod support;
use qubit_core::{dev_accounts, dev_genesis, dev_keypair, Address, StateMachine, ValidatorSetKeys};
use qubit_storage::{ChainStore, HistoryPolicy};
use support::{certify, snapshot};

#[test]
fn tracked_matches_sorted_diff_after_pruning_and_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tracked");
    let control = ChainStore::open(dir.path().join("diff")).unwrap();
    let (mut state, mut parent) = dev_genesis();
    let keys = ValidatorSetKeys::dev_derived();
    let initial = snapshot(&state, &parent);
    for store in [&control, &ChainStore::open(&path).unwrap()] {
        store.commit_genesis(&parent, &initial, &keys).unwrap();
    }
    let policy = HistoryPolicy {
        keep_blocks: Some(HistoryPolicy::min_keep_blocks(2)),
        state_every: 2,
    };
    control.set_history(policy);
    let sender = dev_keypair(0);
    for height in 1..=14 {
        let db = ChainStore::open(&path).unwrap();
        db.set_history(policy);
        let recipient = if height == 1 {
            Address([77; 32])
        } else {
            dev_accounts()[1].0
        };
        let mut block = proposal::proposal(&state, &parent, &sender, recipient, 1);
        block.header.state_root = state.preview_proposal(&block).unwrap();
        certify(&mut block, state.chain_id());
        let changed = state.apply_block_tracked(&block).unwrap();
        let next = snapshot(&state, &block);
        if height == 1 {
            assert!(changed.len() >= 2);
            for bad in [
                vec![],
                vec![changed[0], changed[0]],
                changed.iter().copied().rev().collect(),
            ] {
                assert!(db.commit_tracked(&block, &next, &bad).is_err());
                assert_eq!(db.durable_height().unwrap(), Some(0));
                db.verify_shadow_snapshot().unwrap();
            }
        }
        db.commit_tracked(&block, &next, &changed).unwrap();
        control.commit_block(&block, &next).unwrap();
        drop(db);
        let db = ChainStore::open(&path).unwrap();
        for store in [&db, &control] {
            store.verify_shadow_snapshot().unwrap();
            assert_eq!(store.load_snapshot().unwrap().as_ref(), Some(&next));
        }
        assert_eq!(db.history_info().unwrap(), control.history_info().unwrap());
        if height == 14 {
            assert!(db.load_block(6).unwrap().is_none());
            assert_eq!(db.history_info().unwrap().oldest_block, 7);
            assert_eq!(
                db.history_info()
                    .unwrap()
                    .states
                    .iter()
                    .map(|s| s.height)
                    .collect::<Vec<_>>(),
                vec![10, 12, 14]
            );
            assert!(db.state_piece(8, 0).unwrap().is_none());
            assert!(db.state_piece(10, 0).unwrap().is_some());
        }
        state =
            StateMachine::from_snapshot(keys.clone(), db.load_snapshot().unwrap().unwrap().state)
                .unwrap();
        assert_eq!(state.state_root(), block.header.state_root);
        parent = db.load_block(height).unwrap().unwrap();
        assert_eq!(parent.hash(), block.hash());
    }
}

#[cfg(feature = "upgrade-rehearsal")]
#[test]
fn tracked_checkpoint_crosses_token_activation() {
    use qubit_core::state::token_rehearsal::{history, RECIPIENT};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("activation");
    let (state, parent, issue, transfer) = history();
    let keys = state.validator_set().clone();
    let db = ChainStore::open(&path).unwrap();
    let prior = snapshot(&state, &parent);
    assert_eq!(prior.schema_version, 18);
    db.install_checkpoint(&parent, &prior).unwrap();
    drop(db);
    for block in [issue, transfer] {
        let db = ChainStore::open(&path).unwrap();
        db.verify_shadow_snapshot().unwrap();
        let saved = db.load_snapshot().unwrap().unwrap();
        let mut restored = StateMachine::from_snapshot(keys.clone(), saved.state).unwrap();
        restored
            .validate_upgrade_history(saved.finalized_height)
            .unwrap();
        let changed = restored.apply_block_tracked(&block).unwrap();
        let next = snapshot(&restored, &block);
        assert_eq!(next.schema_version, 19);
        db.commit_tracked(&block, &next, &changed).unwrap();
        drop(db);
        let db = ChainStore::open(&path).unwrap();
        db.verify_shadow_snapshot().unwrap();
        let restored =
            StateMachine::from_snapshot(keys.clone(), db.load_snapshot().unwrap().unwrap().state)
                .unwrap();
        restored
            .validate_upgrade_history(block.header.height)
            .unwrap();
        assert_eq!(restored.state_root(), block.header.state_root);
        if block.header.height == 162 {
            assert_eq!(restored.asset_balance(2, RECIPIENT), Some(75));
        }
    }
}
