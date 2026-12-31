//! Isolate snapshot persistence from block execution and the validator database.
use qubit_core::{dev_genesis, Account, Address, ChainSnapshot, Encode, StateMachine};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use std::time::Instant;

const PARTS: TableDefinition<u64, &[u8]> = TableDefinition::new("experiment");
const CHUNK: usize = 64 * 1024;

fn read_parts(table: &impl ReadableTable<u64, &'static [u8]>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (index, entry) in table.iter().unwrap().enumerate() {
        let (key, value) = entry.unwrap();
        assert_eq!(key.value(), index as u64);
        bytes.extend_from_slice(value.value());
    }
    bytes
}

fn read(db: &Database) -> Vec<u8> {
    let tx = db.begin_read().unwrap();
    let table = tx.open_table(PARTS).unwrap();
    read_parts(&table)
}

fn persist(db: &Database, bytes: &[u8], chunked: bool, abort: bool) -> usize {
    let mut tx = db.begin_write().unwrap();
    tx.set_two_phase_commit(true);
    let mut payload = 0;
    {
        let mut table = tx.open_table(PARTS).unwrap();
        let old = read_parts(&table);
        // Keep validation identical so the comparison isolates write volume.
        if !old.is_empty() {
            ChainSnapshot::decode(&old).unwrap();
        }
        let width = if chunked { CHUNK } else { usize::MAX };
        for (index, part) in bytes.chunks(width).enumerate() {
            let start = index * width;
            if chunked && old.get(start..start + part.len()) == Some(part) {
                // A shorter tail can match the prefix of the previous tail.
                if part.len() == width || start + part.len() == old.len() {
                    continue;
                }
            }
            table.insert(index as u64, part).unwrap();
            payload += part.len();
        }
        for index in bytes.len().div_ceil(width)..old.len().div_ceil(width) {
            table.remove(index as u64).unwrap();
        }
    }
    if abort {
        tx.abort().unwrap();
    } else {
        tx.commit().unwrap();
    }
    payload
}

fn address(i: usize) -> Address {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&(i as u64).to_be_bytes());
    Address(bytes)
}

fn fixture(rows: usize) -> StateMachine {
    let (mut state, _) = dev_genesis();
    let extra = rows - state.accounts().len();
    for i in 1..=extra {
        state.insert_account(address(2 * i), Account::new(i as u128 + 100));
    }
    assert_eq!(state.accounts().len(), rows);
    state
}

fn encode(state: &StateMachine, height: u64) -> Vec<u8> {
    // Synthetic head marker, never presented as a certified block.
    let mut marker = [0; 32];
    marker[..8].copy_from_slice(&height.to_be_bytes());
    let snap = ChainSnapshot::new(height, marker, state.export_snapshot(), vec![], vec![]);
    let mut bytes = Vec::new();
    snap.encode(&mut bytes);
    bytes
}

fn check(db: &Database, expected: &[u8]) {
    let actual = read(db);
    assert_eq!(actual.len(), expected.len());
    assert!(actual == expected, "snapshot bytes differ");
    ChainSnapshot::decode(&actual).unwrap();
}

fn run(rows: usize, rounds: usize) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = [tmp.path().join("full"), tmp.path().join("chunked")];
    let open = |path: &std::path::PathBuf| {
        Database::builder()
            .set_cache_size(32 * 1024 * 1024)
            .create(path)
            .unwrap()
    };
    let stores = paths.each_ref().map(open);
    let mut state = fixture(rows);
    let initial = encode(&state, 0);
    for (id, db) in stores.iter().enumerate() {
        persist(db, &initial, id == 1, false);
    }
    let mut height = 0;
    let mut last = Vec::new();
    for round in 0..rounds + 1 {
        for scenario in ["idle", "existing", "insert"] {
            height += 1;
            if scenario != "idle" {
                let sender = address(2);
                let dest = if scenario == "existing" {
                    address(2 * (rows - 10))
                } else {
                    address(3 + 2 * round)
                };
                let mut from = state.account(&sender).unwrap().clone();
                let mut to = state.account(&dest).cloned().unwrap_or_default();
                from.balance -= 1;
                from.nonce += 1;
                to.balance += 1;
                state.insert_account(sender, from);
                state.insert_account(dest, to);
            }
            let bytes = encode(&state, height);
            for id in [round % 2, 1 - round % 2] {
                let start = Instant::now();
                let payload = persist(&stores[id], &bytes, id == 1, false);
                let ns = start.elapsed().as_nanos();
                if round > 0 {
                    println!(
                        "sample,{rows},{round},{scenario},{id},{},{payload},{ns}",
                        bytes.len()
                    );
                }
                if round == 0 {
                    check(&stores[id], &bytes);
                }
            }
            last = bytes;
        }
    }
    for (id, db) in stores.iter().enumerate() {
        persist(db, &initial, id == 1, true);
    }
    drop(stores);
    for (id, path) in paths.iter().enumerate() {
        let db = open(path);
        check(&db, &last);
        persist(&db, &initial, id == 1, false);
        check(&db, &initial);
    }
}

#[test]
fn snapshot_roundtrip() {
    // Cross a chunk boundary and shrink back on the final reset.
    run(1163, 4);
}

#[test]
#[ignore = "release-mode storage experiment"]
fn compare_writes() {
    for rows in [1000, 100_000, 1_000_000] {
        run(rows, 8);
    }
}
