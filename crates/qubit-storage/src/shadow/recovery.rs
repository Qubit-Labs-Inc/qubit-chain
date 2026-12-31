//! Exercise the real transaction with a child that never runs destructors.
use super::*;
use crate::ChainStore;
use qubit_core::{dev_genesis, ProposalRecord, ValidatorSetKeys, VoteRecord, VoteSlot, VoteType};
use redb::ReadableDatabase;
use std::{
    cell::Cell,
    os::unix::process::ExitStatusExt,
    process::Command,
    thread,
    time::{Duration, Instant},
};

thread_local! { static ARMED: Cell<bool> = const { Cell::new(false) }; }

pub(super) fn after_row() {
    if ARMED.get() {
        stop_here();
    }
}

fn stop_here() -> ! {
    std::fs::File::create_new("ready").unwrap();
    thread::sleep(Duration::from_secs(60));
    panic!("parent did not terminate child");
}

#[test]
fn interrupted_writes() {
    let (state, genesis) = dev_genesis();
    let old = ChainSnapshot::new(0, genesis.hash(), state.export_snapshot(), vec![], vec![]);
    let mut block = genesis.clone();
    block.header.prev_hash = genesis.hash();
    block.header.height = 1;
    let mut new = old.clone();
    new.finalized_height = 1;
    new.last_finalized_hash = block.hash();
    // Synthetic storage fixture. Force more than one row change.
    new.state.accounts[0].1.nonce += 1;
    new.state.accounts[1].1.nonce += 1;
    let vote = VoteRecord {
        slot: VoteSlot {
            height: 2,
            round: 1,
            vote_type: VoteType::Precommit,
        },
        block_hash: [7; 32],
    };
    let proposal = ProposalRecord {
        height: 2,
        round: 1,
        block_hash: [8; 32],
    };
    let apply = |store: &ChainStore, mode: &str| {
        if mode == "checkpoint" {
            store.install_checkpoint(&block, &new).unwrap();
        } else if mode == "tracked" {
            let keys = [new.state.accounts[0].0, new.state.accounts[1].0];
            store.commit_tracked(&block, &new, &keys).unwrap();
        } else {
            store.commit_block(&block, &new).unwrap();
        }
    };
    if let Ok(mode) = std::env::var("QUBIT_TEST_CHILD_MODE") {
        // Never open a pre-existing database in the child.
        std::fs::create_dir("fixture").unwrap();
        let store = ChainStore::open("fixture/db").unwrap();
        store
            .commit_genesis(&genesis, &old, &ValidatorSetKeys::dev_derived())
            .unwrap();
        if mode == "enable" {
            let tx = store.db.begin_write().unwrap();
            tx.open_table(META_TABLE)
                .unwrap()
                .remove(compact::KEY)
                .unwrap();
            tx.delete_table(ROWS).unwrap();
            tx.open_table(META_TABLE).unwrap().remove(HEAD).unwrap();
            tx.commit().unwrap();
        }
        if mode == "stale" {
            // Simulate a different head with a leftover address.
            let tx = store.db.begin_write().unwrap();
            tx.open_table(META_TABLE)
                .unwrap()
                .insert(HEAD, &[42; 32][..])
                .unwrap();
            tx.open_table(ROWS)
                .unwrap()
                .insert(&[255; 32][..], &[0; 24][..])
                .unwrap();
            tx.commit().unwrap();
        }
        store.record_vote(&vote).unwrap();
        store.record_proposal(&proposal).unwrap();
        ARMED.set(std::env::var("QUBIT_TEST_PHASE").unwrap() == "during");
        apply(&store, &mode);
        assert!(!ARMED.get(), "missed row barrier");
        stop_here();
    }

    for mode in ["enable", "stale", "incremental", "tracked", "checkpoint"] {
        for phase in ["during", "after"] {
            let dir = tempfile::tempdir().unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "shadow::recovery::interrupted_writes",
                    "--nocapture",
                ])
                .current_dir(dir.path())
                .env("QUBIT_TEST_CHILD_MODE", mode)
                .env("QUBIT_TEST_PHASE", phase)
                .spawn()
                .unwrap();
            let start = Instant::now();
            while !dir.path().join("ready").exists() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "child exited early {mode} {phase}"
                );
                if start.elapsed() > Duration::from_secs(30) {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("barrier timeout {mode} {phase}");
                }
                thread::sleep(Duration::from_millis(10));
            }
            child.kill().unwrap();
            assert_eq!(child.wait().unwrap().signal(), Some(9));
            let path = dir.path().join("fixture/db");
            let verify = |expected: &ChainSnapshot| {
                let store = ChainStore::open(&path).unwrap();
                assert_eq!(store.load_snapshot().unwrap().as_ref(), Some(expected));
                assert_eq!(
                    store.durable_height().unwrap(),
                    Some(expected.finalized_height)
                );
                assert_eq!(
                    store.load_block(1).unwrap().map(|b| b.hash()),
                    (expected.finalized_height == 1).then(|| block.hash())
                );
                assert_eq!(store.load_vote_records(0).unwrap(), vec![vote]);
                assert_eq!(store.load_proposal_records(0).unwrap(), vec![proposal]);
                assert_eq!(
                    store.state_piece(1, 0).unwrap().is_some(),
                    mode == "checkpoint" && expected.finalized_height == 1
                );
                let read = store.db.begin_read().unwrap();
                let meta = read.open_table(META_TABLE).unwrap();
                let head = meta.get(HEAD).unwrap();
                if expected.finalized_height == 0 && matches!(mode, "enable" | "stale") {
                    assert!(store.verify_shadow_snapshot().is_err());
                    if mode == "enable" {
                        assert!(meta.get(compact::KEY).unwrap().is_none());
                    }
                } else {
                    store.verify_shadow_snapshot().unwrap();
                }
                if mode == "enable" && expected.finalized_height == 0 {
                    assert!(head.is_none());
                    assert!(matches!(
                        read.open_table(ROWS),
                        Err(redb::TableError::TableDoesNotExist(_))
                    ));
                } else if mode == "stale" && expected.finalized_height == 0 {
                    assert_eq!(head.unwrap().value(), [42; 32]);
                    let mut stale = expected.state.accounts.clone();
                    stale.push((Address([255; 32]), Account::default()));
                    audit(&read.open_table(ROWS).unwrap(), &stale).unwrap();
                } else {
                    assert_eq!(head.unwrap().value(), expected.last_finalized_hash);
                    audit(&read.open_table(ROWS).unwrap(), &expected.state.accounts).unwrap();
                }
            };
            verify(if phase == "during" { &old } else { &new });
            apply(&ChainStore::open(&path).unwrap(), mode);
            verify(&new);
        }
    }
}
