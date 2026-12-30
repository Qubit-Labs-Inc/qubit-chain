//! Linux only. One disposable database per invocation. See docs/STATE_RECOVERY.md.
#[path = "support/proposal.rs"]
mod proposal;
mod support;
use qubit_core::{
    dev_accounts, dev_keypair, genesis_with_accounts, Address, ChainSnapshot, StateMachine,
    ValidatorSetKeys,
};
use qubit_storage::ChainStore;
use std::path::Path;

fn measure(rows: usize, phase: &str, path: &Path) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let kib = |field: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(field))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    println!(
        "{},{rows},{phase},{},{},{}",
        cfg!(feature = "shadow-accounts"),
        kib("VmRSS:"),
        kib("VmHWM:"),
        path.metadata().unwrap().len()
    );
}

// Independently decode the on-disk address rows. Keep the full snapshot as
// an oracle and exclude this extra allocation from the memory measurements.
#[cfg(feature = "shadow-accounts")]
fn reconstruct(path: &Path, mut saved: ChainSnapshot) -> ChainSnapshot {
    use qubit_core::{Account, Encode};
    use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
    let db = Database::open(path).unwrap();
    let read = db.begin_read().unwrap();
    let meta = read
        .open_table(TableDefinition::<&str, &[u8]>::new("meta"))
        .unwrap();
    assert_eq!(
        meta.get("shadow_accounts_head_v1")
            .unwrap()
            .unwrap()
            .value(),
        saved.last_finalized_hash
    );
    let rows = read
        .open_table(TableDefinition::<&[u8], &[u8]>::new("shadow_accounts_v1"))
        .unwrap();
    let expected = std::mem::take(&mut saved.state.accounts);
    let mut compact = Vec::new();
    saved.encode(&mut compact);
    let mut rebuilt = ChainSnapshot::decode(&compact).unwrap();
    assert_eq!(rebuilt, saved);
    rebuilt.state.accounts.reserve_exact(expected.len());
    for entry in rows.iter().unwrap() {
        let (k, v) = entry.unwrap();
        let bytes = v.value();
        let balance = u128::from_le_bytes(bytes[..16].try_into().unwrap());
        let nonce = u64::from_le_bytes(bytes[16..].try_into().unwrap());
        rebuilt.state.accounts.push((
            Address(k.value().try_into().unwrap()),
            Account { balance, nonce },
        ));
    }
    assert_eq!(rebuilt.state.accounts.len(), expected.len());
    for (actual, want) in rebuilt.state.accounts.iter().zip(expected) {
        assert_eq!(*actual, want);
    }
    eprintln!(
        "verified keyed reconstruction, metadata bytes={}",
        compact.len()
    );
    rebuilt
}

fn main() {
    let rows = std::env::args().nth(1).unwrap().parse::<usize>().unwrap();
    assert!((1000..=1_000_000).contains(&rows));
    let keys = ValidatorSetKeys::dev_derived();
    let mut accounts = dev_accounts();
    let recipient = accounts[1].0;
    for i in accounts.len()..rows {
        let mut address = [0; 32];
        address[..8].copy_from_slice(&(i as u64).to_be_bytes());
        accounts.push((Address(address), 1));
    }
    let (mut state, mut parent) = genesis_with_accounts(&keys, &accounts);
    drop(accounts);
    assert_eq!(state.accounts().len(), rows);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chain.redb");
    let db = ChainStore::open(&path).unwrap();
    db.commit_genesis(&parent, &support::snapshot(&state, &parent), &keys)
        .unwrap();
    measure(rows, "genesis", &path);
    let mut spare = Vec::new();
    let sender = dev_keypair(0);
    for height in 1..=5 {
        let mut block = proposal::proposal(&state, &parent, &sender, recipient, 1);
        block.header.state_root = state.preview_proposal(&block).unwrap();
        support::certify(&mut block, state.chain_id());
        state.apply_block(&block).unwrap();
        let snapshot = ChainSnapshot::new(
            height,
            block.hash(),
            state.export_snapshot_reusing(spare),
            vec![],
            vec![],
        );
        db.commit_block(&block, &snapshot).unwrap();
        spare = snapshot.state.accounts;
        spare.clear();
        parent = block;
    }
    measure(rows, "idle", &path);
    drop((spare, state, db));
    let db = ChainStore::open(&path).unwrap();
    let saved = db.load_snapshot().unwrap().unwrap();
    assert_eq!(saved.finalized_height, 5);
    assert_eq!(saved.last_finalized_hash, parent.hash());
    let restored = StateMachine::from_snapshot(keys.clone(), saved.state).unwrap();
    assert_eq!(restored.state_root(), parent.header.state_root);
    measure(rows, "reopen", &path);
    drop(restored);
    #[cfg(feature = "shadow-accounts")]
    {
        let saved = db.load_snapshot().unwrap().unwrap();
        drop(db);
        let rebuilt = reconstruct(&path, saved);
        assert_eq!(
            StateMachine::from_snapshot(keys, rebuilt.state)
                .unwrap()
                .state_root(),
            parent.header.state_root
        );
    }
}
