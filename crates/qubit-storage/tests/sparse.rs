//! Isolated persistence experiment. No live node paths, operator keys or production tables.
#[path = "../examples/support/proposal.rs"]
mod proposal;
#[path = "../examples/support/mod.rs"]
mod support;
use qubit_core::{
    dev_accounts, dev_keypair, genesis_with_accounts, Account, Address, Block, ChainSnapshot,
    Decode, Encode, SignedTransaction, StateMachine, Transaction, ValidatorSetKeys,
};
use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use std::{path::Path, time::Instant};

const HEAD: TableDefinition<&str, &[u8]> = TableDefinition::new("trial_head");
const ROWS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("trial_rows");
const BLOCKS: TableDefinition<u64, &[u8]> = TableDefinition::new("trial_blocks");

fn open(path: &Path) -> Database {
    Database::builder()
        .set_cache_size(qubit_storage::DEFAULT_DB_CACHE_BYTES)
        .create(path)
        .unwrap()
}

// Both layouts check the same parent and persist the same signed block.
// None is the full control. The sparse layout seeds every row at genesis.
fn write(
    db: &Database,
    state: &StateMachine,
    block: &Block,
    changes: Option<&[Address]>,
    abort: bool,
) -> usize {
    let h = block.header.height;
    let mut tx = db.begin_write().unwrap();
    tx.set_two_phase_commit(true);
    let mut bytes = Vec::new();
    {
        let mut blocks = tx.open_table(BLOCKS).unwrap();
        let mut meta = tx.open_table(HEAD).unwrap();
        if h == 0 {
            assert!(blocks.is_empty().unwrap());
        } else {
            assert_eq!(blocks.last().unwrap().unwrap().0.value(), h - 1);
            assert_eq!(
                meta.get("hash").unwrap().unwrap().value(),
                block.header.prev_hash
            );
            assert_eq!(
                meta.get("chain").unwrap().unwrap().value(),
                state.chain_id()
            );
        }
        let mut encoded = Vec::new();
        block.encode(&mut encoded);
        blocks.insert(h, encoded.as_slice()).unwrap();
        meta.insert("hash", block.hash().as_slice()).unwrap();
        meta.insert("chain", state.chain_id().as_slice()).unwrap();
        meta.insert(
            "count",
            (state.accounts().len() as u64).to_le_bytes().as_slice(),
        )
        .unwrap();
        let snapshot = if let Some(keys) = changes {
            let mut rows = tx.open_table(ROWS).unwrap();
            assert!(keys.windows(2).all(|w| w[0] < w[1]));
            for key in keys {
                if let Some(account) = state.account(key) {
                    let mut row = [0; 24];
                    row[..16].copy_from_slice(&account.balance.to_le_bytes());
                    row[16..].copy_from_slice(&account.nonce.to_le_bytes());
                    rows.insert(key.as_bytes().as_slice(), row.as_slice())
                        .unwrap();
                } else {
                    assert!(rows.remove(key.as_bytes().as_slice()).unwrap().is_some());
                }
            }
            assert_eq!(rows.len().unwrap(), state.accounts().len() as u64);
            ChainSnapshot::new(
                h,
                block.hash(),
                state.export_metadata_for_replay(),
                vec![],
                vec![],
            )
        } else {
            support::snapshot(state, block)
        };
        snapshot.encode(&mut bytes);
        meta.insert("snapshot", bytes.as_slice()).unwrap();
    }
    if abort {
        tx.abort().unwrap()
    } else {
        tx.commit().unwrap()
    }
    bytes.len()
}

fn recover(db: &Database, sparse: bool, tip: &Block) -> ChainSnapshot {
    let tx = db.begin_read().unwrap();
    let head = tx.open_table(HEAD).unwrap();
    let blocks = tx.open_table(BLOCKS).unwrap();
    let (height, raw) = blocks.last().unwrap().unwrap();
    let (block, n) = Block::decode(raw.value()).unwrap();
    assert_eq!(n, raw.value().len());
    assert_eq!(block.hash(), tip.hash());
    assert_eq!(height.value(), tip.header.height);
    assert_eq!(head.get("hash").unwrap().unwrap().value(), tip.hash());
    let mut saved = ChainSnapshot::decode(head.get("snapshot").unwrap().unwrap().value()).unwrap();
    assert_eq!(saved.finalized_height, height.value());
    assert_eq!(saved.last_finalized_hash, block.hash());
    assert_eq!(
        head.get("chain").unwrap().unwrap().value(),
        saved.state.chain_id
    );
    if sparse {
        assert!(saved.state.accounts.is_empty());
        let rows = tx.open_table(ROWS).unwrap();
        saved
            .state
            .accounts
            .reserve_exact(rows.len().unwrap() as usize);
        for item in rows.iter().unwrap() {
            let (k, v) = item.unwrap();
            let b = v.value();
            let balance = u128::from_le_bytes(b[..16].try_into().unwrap());
            let nonce = u64::from_le_bytes(b[16..].try_into().unwrap());
            saved.state.accounts.push((
                Address(k.value().try_into().unwrap()),
                Account { balance, nonce },
            ));
        }
    }
    assert_eq!(
        head.get("count").unwrap().unwrap().value(),
        (saved.state.accounts.len() as u64).to_le_bytes()
    );
    saved
}

fn trial(size: usize, transfers: u64) {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("full");
    let b = dir.path().join("sparse");
    let full = open(&a);
    let sparse = open(&b);
    let keys = ValidatorSetKeys::dev_derived();
    let mut accounts = dev_accounts();
    for i in accounts.len()..size {
        let mut id = [0; 32];
        id[..8].copy_from_slice(&(i as u64).to_be_bytes());
        accounts.push((Address(id), 1));
    }
    let (mut state, mut parent) = genesis_with_accounts(&keys, &accounts);
    drop(accounts);
    write(&full, &state, &parent, None, false);
    write(
        &sparse,
        &state,
        &parent,
        Some(&state.accounts().keys().copied().collect::<Vec<_>>()),
        false,
    );
    let sender = dev_keypair(0);
    for height in 1..=6 {
        let mut block = proposal::proposal(&state, &parent, &sender, Address([77; 32]), 0);
        for offset in 0..transfers {
            // Distinct recipients, including first writes on the first block.
            let recipient = Address([offset as u8 + 77; 32]);
            let tx = Transaction::transfer(
                sender.public.0,
                recipient,
                1,
                (height - 1) * transfers + offset,
            );
            let signature = sender.sign(&tx.signing_bytes(state.chain_id())).0;
            block.transactions.push(SignedTransaction { tx, signature });
        }
        block.header.state_root = state.preview_proposal(&block).unwrap();
        support::certify(&mut block, state.chain_id());
        let changed = state.apply_block_tracked(&block).unwrap();
        assert!(changed.len() >= transfers as usize);
        if height == 1 {
            write(&sparse, &state, &block, Some(&changed), true);
            assert!(recover(&sparse, true, &parent) == recover(&full, false, &parent));
        }
        let measure = |db, delta| {
            let start = Instant::now();
            let len = write(db, &state, &block, delta, false);
            (start.elapsed().as_micros(), len)
        };
        let (control, candidate) = if height % 2 == 1 {
            (measure(&full, None), measure(&sparse, Some(&changed)))
        } else {
            let first = measure(&sparse, Some(&changed));
            (measure(&full, None), first)
        };
        assert!(candidate.1 < control.1);
        println!(
            "sample,{size},{transfers},{height},{},{},{},{},{}",
            changed.len(),
            control.0,
            candidate.0,
            control.1,
            candidate.1
        );
        parent = block;
    }
    drop((full, sparse, state));
    let saved = recover(&open(&b), true, &parent);
    assert!(saved == recover(&open(&a), false, &parent));
    let restored = StateMachine::from_snapshot(keys, saved.state).unwrap();
    assert_eq!(restored.state_root(), parent.header.state_root);
}

#[test]
fn roundtrip() {
    for tx in [0, 1, 100] {
        trial(1000, tx);
    }
}

#[test]
#[ignore = "million-account paired persistence trial"]
fn million() {
    for tx in [0, 1, 100] {
        trial(1_000_000, tx);
    }
}
