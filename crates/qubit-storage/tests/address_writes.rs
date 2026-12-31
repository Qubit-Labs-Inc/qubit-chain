//! Disposable storage trials and signed development replay. No production paths.
#[path = "address/replay.rs"]
mod replay;
#[path = "address/store.rs"]
mod store;
#[path = "../examples/support/mod.rs"]
mod support;
use qubit_core::{
    dev_genesis, Account, Address, ChainSnapshot, Encode, StateMachine, ValidatorSetKeys,
};
use qubit_crypto::hash256;
use redb::Database;
use std::{env, fs};
use store::{persist, read, Layout};

fn marker(h: u64) -> [u8; 32] {
    hash256(&h.to_be_bytes())
}
fn addr(seed: u64, i: usize) -> Address {
    Address(hash256(
        &((u128::from(seed) << 64) | i as u128).to_be_bytes(),
    ))
}
fn fixture(rows: usize, seed: u64) -> ChainSnapshot {
    let mut s = dev_genesis().0.export_snapshot();
    s.accounts = (0..rows)
        .map(|i| (addr(seed, i), Account::new(1000000)))
        .collect();
    s.accounts.sort_unstable_by_key(|r| r.0);
    ChainSnapshot::new(0, marker(0), s, vec![], vec![])
}

const CASES: [&str; 5] = ["idle", "hot", "dispersed", "insert", "delete"];
fn edit(s: &mut ChainSnapshot, seed: u64, case: &str, round: usize) -> Vec<Address> {
    let mut dirty = mutations(s, seed, case, round);
    dirty.sort_unstable();
    dirty.dedup();
    dirty
}

fn mutations(s: &mut ChainSnapshot, seed: u64, case: &str, round: usize) -> Vec<Address> {
    s.finalized_height += 1;
    s.last_finalized_hash = marker(s.finalized_height);
    let rows = &mut s.state.accounts;
    let count = rows.len();
    let mut dirty = Vec::new();
    let mut change = |a: Address, credit: bool| {
        let i = rows.binary_search_by_key(&a, |r| r.0).unwrap();
        let acc = &mut rows[i].1;
        if credit {
            acc.balance += 1;
        } else {
            acc.balance -= 1;
            acc.nonce += 1;
        }
        dirty.push(a);
    };
    match case {
        "idle" => {}
        "hot" | "dispersed" => {
            // Same transfer count. A coprime stride for the measured sizes keeps the
            // dispersed set distinct within each block. Hashing scatters the keys.
            for j in 0..64 {
                let index = if case == "hot" {
                    j % 2
                } else {
                    ((round * 64 + j) * 97) % count
                };
                change(addr(seed, index), j % 2 == 1);
            }
        }
        "insert" => {
            let a = addr(seed, count + round);
            change(addr(seed, 0), false);
            let pos = rows.binary_search_by_key(&a, |r| r.0).unwrap_err();
            rows.insert(pos, (a, Account::new(1)));
            dirty.push(a);
        }
        "delete" => {
            // Delete only the synthetic just-created recipient, never a nonce-bearing account.
            let a = addr(seed, count - 1 + round);
            change(addr(seed, 0), true);
            let pos = rows.binary_search_by_key(&a, |r| r.0).unwrap();
            assert_eq!(rows.remove(pos).1, Account::new(1));
            dirty.push(a);
        }
        _ => unreachable!(),
    }
    dirty
}

fn check(db: &Database, layout: Layout, s: &ChainSnapshot) -> ChainSnapshot {
    let actual = read(db, layout);
    let mut bytes = Vec::new();
    s.encode(&mut bytes);
    assert!(bytes == actual, "canonical bytes differ");
    let saved = ChainSnapshot::decode(&actual).unwrap();
    assert_eq!(saved.finalized_height, s.finalized_height);
    assert_eq!(saved.last_finalized_hash, s.last_finalized_hash);
    saved
}

fn io() -> [u64; 2] {
    let data = fs::read_to_string("/proc/self/io").unwrap();
    ["read_bytes: ", "write_bytes: "].map(|key| {
        data.lines()
            .find_map(|l| l.strip_prefix(key))
            .unwrap()
            .parse()
            .unwrap()
    })
}

fn run(layout: Layout, rows: usize, seed: u64, rounds: usize, measure: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.redb");
    let open = || {
        Database::builder()
            .set_cache_size(32 * 1024 * 1024)
            .create(&path)
            .unwrap()
    };
    let db = open();
    let mut snap = fixture(rows, seed);
    persist(&db, layout, &snap, &[], false);
    check(&db, layout, &snap);
    for round in 0..=rounds {
        for case in CASES {
            let dirty = edit(&mut snap, seed, case, round);
            let before = if measure { io() } else { [0; 2] };
            let st = persist(&db, layout, &snap, &dirty, false);
            if measure && round > 0 {
                let after = io();
                println!(
                    "sample,{rows},{seed},{round},{case},{layout:?},{},{},{},{},{},{},{},{}",
                    dirty.len(),
                    st.inserted,
                    st.removed,
                    st.total,
                    st.rebuild,
                    st.decode,
                    after[0] - before[0],
                    after[1] - before[1]
                );
            }
            if !measure || round == 0 {
                check(&db, layout, &snap);
            }
        }
    }
    if measure {
        let status = fs::read_to_string("/proc/self/status").unwrap();
        println!(
            "{}",
            status.lines().find(|l| l.starts_with("VmHWM:")).unwrap()
        );
    }
    let mut next = snap.clone();
    let dirty = edit(&mut next, seed, "insert", rounds + 1);
    persist(&db, layout, &next, &dirty, true);
    drop(db);
    let db = open();
    check(&db, layout, &snap);
    let restored = ChainSnapshot::decode(&read(&db, layout)).unwrap();
    let root = |s| {
        StateMachine::from_snapshot(ValidatorSetKeys::dev_derived(), s)
            .unwrap()
            .state_root()
    };
    assert_eq!(root(restored.state), root(snap.state));
    persist(&db, layout, &next, &dirty, false);
    check(&db, layout, &next);
}

#[test]
fn abort_reopen_and_reapply() {
    for layout in [Layout::Full, Layout::Chunk, Layout::Key] {
        run(layout, 1163, 7, 2, false);
    }
}

#[test]
#[ignore = "Linux release benchmark, use scripts/address-writes.py"]
fn bench() {
    let mode = match env::var("LAYOUT").unwrap().as_str() {
        "Full" => Layout::Full,
        "Chunk" => Layout::Chunk,
        "Key" => Layout::Key,
        _ => unreachable!(),
    };
    run(
        mode,
        env::var("ROWS").unwrap().parse().unwrap(),
        env::var("SEED").unwrap().parse().unwrap(),
        env::var("ROUNDS").unwrap().parse().unwrap(),
        true,
    )
}

#[test]
fn wrong_head_aborts_without_replacing_data() {
    for layout in [Layout::Full, Layout::Chunk, Layout::Key] {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::create(dir.path().join("test.redb")).unwrap();
        let mut snap = fixture(1000, 8);
        persist(&db, layout, &snap, &[], false);
        snap.finalized_height = 2;
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| persist(
                &db,
                layout,
                &snap,
                &[],
                false
            )))
            .is_err()
        );
        snap.finalized_height = 0;
        check(&db, layout, &snap);
    }
}

#[test]
#[ignore = "Linux release benchmark, use scripts/address-writes.py --heads"]
fn heads() {
    use std::time::Instant;
    let mode = env::var("LAYOUT").unwrap();
    assert!(matches!(mode.as_str(), "Decode" | "Cached" | "Delta"));
    let rows = env::var("ROWS").unwrap().parse().unwrap();
    let seed = env::var("SEED").unwrap().parse().unwrap();
    let rounds = env::var("ROUNDS").unwrap().parse().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trial.redb");
    let open = || {
        store::Trial::new(
            Database::builder()
                .set_cache_size(32 * 1024 * 1024)
                .create(&path)
                .unwrap(),
            mode != "Decode",
        )
    };
    let mut snap = fixture(rows, seed);
    open().replace(&snap);
    let t = Instant::now();
    let mut trial = open();
    trial.validate(&snap);
    let reopen = t.elapsed().as_nanos();
    for round in 0..=rounds {
        for case in CASES {
            let parent = snap.last_finalized_hash;
            let changes = mutations(&mut snap, seed, case, round);
            let t = Instant::now();
            let mut dirty = changes.clone();
            dirty.sort_unstable();
            dirty.dedup();
            let collect = t.elapsed().as_nanos();
            let before = io();
            let st = if mode == "Delta" {
                trial.delta(&mut snap, &dirty, parent, store::commit)
            } else {
                trial.append(&snap, &dirty, parent, store::commit)
            }
            .unwrap()
            .unwrap();
            let after = io();
            if round == 0 {
                trial.verify(&snap);
            } else {
                println!("sample,{rows},{seed},{round},{case},{mode},{},{},{},{},{},{},{},{},{},{reopen},{collect},{}",dirty.len(),st.inserted,st.removed,st.total,st.rebuild,st.decode,after[0]-before[0],after[1]-before[1],st.encode,st.encoded);
            }
        }
    }
    let status = fs::read_to_string("/proc/self/status").unwrap();
    println!(
        "{}",
        status.lines().find(|l| l.starts_with("VmHWM:")).unwrap()
    );
    drop(trial);
    open().validate(&snap);
}

#[test]
fn delta_matches_canonical_after_each_edit_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("delta.redb");
    let open = || store::Trial::new(Database::create(&path).unwrap(), true);
    let mut trial = open();
    let mut snap = fixture(1163, 7);
    trial.replace(&snap);
    for round in 0..3 {
        for case in CASES {
            let parent = snap.last_finalized_hash;
            let dirty = edit(&mut snap, 7, case, round);
            // Exercise metadata outside the accounts vector too.
            snap.state.base_fee += 1;
            let expected = snap.clone();
            let st = trial
                .delta(&mut snap, &dirty, parent, store::commit)
                .unwrap()
                .unwrap();
            assert!(st.encoded < 8192);
            trial.validate(&expected);
            assert!(trial
                .delta(&mut snap, &dirty, parent, store::commit)
                .unwrap()
                .is_none());
        }
    }
    let parent = snap.last_finalized_hash;
    let mut next = snap.clone();
    let dirty = edit(&mut next, 7, "insert", 4);
    assert!(matches!(
        trial.delta(&mut next, &[], parent, store::commit),
        Err("dirty count")
    ));
    let duplicate = [dirty[0], dirty[0]];
    assert!(matches!(
        trial.delta(&mut next, &duplicate, parent, store::commit),
        Err("delta precondition")
    ));
    assert!(matches!(
        trial.delta(&mut next, &dirty, parent, |tx| {
            tx.abort().unwrap();
            Err("aborted")
        }),
        Err("aborted")
    ));
    drop(trial);
    let mut trial = open();
    trial.validate(&snap);
    trial
        .delta(&mut next, &dirty, parent, store::commit)
        .unwrap();
    drop(trial);
    open().validate(&next);
}

#[test]
fn full_audit_detects_missing_dirty_balance_even_when_count_matches() {
    let dir = tempfile::tempdir().unwrap();
    let mut trial = store::Trial::new(
        Database::create(dir.path().join("audit.redb")).unwrap(),
        true,
    );
    let mut s = fixture(1000, 8);
    trial.replace(&s);
    let dirty = edit(&mut s, 8, "hot", 0);
    // Deliberate omission documents the need for trusted mutation tracking.
    trial
        .delta(&mut s, &dirty[..1], marker(0), store::commit)
        .unwrap();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| trial.validate(&s))).is_err());
}
