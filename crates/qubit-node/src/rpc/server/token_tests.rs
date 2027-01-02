//! Real loopback RPC and separate ChainStores. No external peers or keys.
use super::*;
use crate::rpc::{sync_from_peers, SyncPeers};
use qubit_core::state::token_rehearsal::{history, RECIPIENT};
use qubit_core::{dev_validator_keypair, Block, ChainSnapshot, Checkpoint, ValidatorSetKeys};
use std::path::Path;
use std::sync::mpsc::sync_channel;

type Node = Arc<Mutex<ConsensusEngine>>;

fn resume(store: &ChainStore, keys: &ValidatorSetKeys, id: u8) -> Node {
    let snapshot = store.load_snapshot().unwrap().unwrap();
    let tip = store
        .load_block(snapshot.finalized_height)
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.last_finalized_hash, tip.hash());
    let key = dev_validator_keypair(id);
    let engine = ConsensusEngine::from_snapshot(id, snapshot, key, keys.clone()).unwrap();
    assert_eq!(engine.state().state_root(), tip.header.state_root);
    Arc::new(Mutex::new(engine))
}

fn append(node: &Node, store: &ChainStore, block: &Block) {
    let snapshot = node.lock().unwrap().apply_catch_up_block(block).unwrap();
    store.commit_block(block, &snapshot).unwrap();
}

fn sync(
    source: &Node,
    history: &Arc<ChainStore>,
    follower: &Node,
    local: &ChainStore,
    checkpoint: Option<Checkpoint>,
) {
    sync_with(source, history, follower, local, checkpoint, false);
}

fn sync_with(
    source: &Node,
    history: &Arc<ChainStore>,
    follower: &Node,
    local: &ChainStore,
    checkpoint: Option<Checkpoint>,
    periodic: bool,
) {
    // Bind before the client starts. Dropping the sender also stops the
    // server during unwinding, so no thread keeps a database locked.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    thread::scope(|scope| {
        let (stop, done) = std::sync::mpsc::channel::<()>();
        scope.spawn(move || {
            let (tx, _rx) = sync_channel(1);
            let registry = Arc::new(HealthRegistry::new());
            let limit = ConcurrencyLimit::new(1);
            while done.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty) {
                match listener.accept() {
                    Ok((stream, _)) => handle_client(
                        stream,
                        source.clone(),
                        history.clone(),
                        vec![],
                        registry.clone(),
                        tx.clone(),
                        limit.clone(),
                    )
                    .unwrap(),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => panic!("loopback accept failed: {e}"),
                }
            }
        });
        let peers = SyncPeers {
            listed: &[addr],
            discovered: &[],
            ask_everyone: false,
            checkpoint,
        };
        if periodic {
            crate::rpc::sync_periodic(follower, peers, local, true);
        } else {
            sync_from_peers(follower, peers, local);
        }
        drop(stop);
    });
}

fn assert_synced(source: &Node, follower: &Node, local: &ChainStore) {
    let expected = source.lock().unwrap().chain_snapshot();
    let synced = follower.lock().unwrap().chain_snapshot();
    assert_eq!(synced.state, expected.state);
    assert_eq!(synced.last_finalized_hash, expected.last_finalized_hash);
    let actual = local.load_snapshot().unwrap().unwrap();
    assert_eq!(expected.finalized_height, actual.finalized_height);
    assert_eq!(expected.last_finalized_hash, actual.last_finalized_hash);
    assert_eq!(expected.state, actual.state);
}

fn check_reopened(path: &Path, keys: &ValidatorSetKeys, id: u8, paid: &Block) {
    let store = ChainStore::open(path).unwrap();
    let node = resume(&store, keys, id);
    let engine = node.lock().unwrap();
    let state = engine.state();
    assert_eq!(state.state_root(), paid.header.state_root);
    assert_eq!(state.asset_balance(2, RECIPIENT), Some(75));
    assert_eq!(state.asset_supply(2), Some(500));
    let ctx = state.tx_context(paid.header.height + 1);
    assert!(state
        .validate_transaction(&paid.transactions[0], ctx)
        .is_err());
}

#[test]
fn issued_tokens_sync_across_restart_and_pruned_checkpoint() {
    let (state, parent, created, paid) = history();
    let keys = state.validator_set();
    let start = ChainSnapshot::new(160, parent.hash(), state.export_snapshot(), vec![], vec![]);
    let dir = tempfile::tempdir().unwrap();
    let history = Arc::new(ChainStore::open(dir.path().join("source.redb")).unwrap());
    history.install_checkpoint(&parent, &start).unwrap();
    let source = resume(&history, keys, 0);
    append(&source, &history, &created);

    let path = dir.path().join("replay.redb");
    {
        let local = ChainStore::open(&path).unwrap();
        local.install_checkpoint(&parent, &start).unwrap();
        let follower = resume(&local, keys, 1);
        sync(&source, &history, &follower, &local, None);
        assert_synced(&source, &follower, &local);
        let stored = local.load_block(161).unwrap().unwrap();
        assert_eq!(stored.transactions, created.transactions);
    }
    append(&source, &history, &paid);
    {
        let local = ChainStore::open(&path).unwrap();
        let follower = resume(&local, keys, 1);
        assert_eq!(follower.lock().unwrap().finalized_height(), 161);
        sync(&source, &history, &follower, &local, None);
        assert_synced(&source, &follower, &local);
    }
    check_reopened(&path, keys, 1, &paid);

    // A different follower cannot replay 161. Pin the independently
    // computed tip so a single source cannot choose the trusted hash.
    let tip = history.load_snapshot().unwrap().unwrap();
    history.install_checkpoint(&paid, &tip).unwrap();
    assert!(history.load_block(161).unwrap().is_none());
    let path = dir.path().join("checkpoint.redb");
    {
        let local = ChainStore::open(&path).unwrap();
        local.install_checkpoint(&parent, &start).unwrap();
        let follower = resume(&local, keys, 2);
        let pin = Checkpoint {
            height: 162,
            block_hash: paid.hash(),
        };
        let wrong = Checkpoint {
            height: 162,
            block_hash: [0; 32],
        };
        sync(&source, &history, &follower, &local, Some(wrong));
        assert_eq!(follower.lock().unwrap().finalized_height(), 160);
        assert_eq!(local.load_snapshot().unwrap().unwrap(), start);
        assert!(local.load_block(162).unwrap().is_none());
        sync(&source, &history, &follower, &local, Some(pin));
        assert_synced(&source, &follower, &local);
        assert!(local.load_block(161).unwrap().is_none());
    }
    check_reopened(&path, keys, 2, &paid);
}

#[test]
fn one_periodic_deferral_then_verified_rpc_recovery() {
    let (state, parent, created, paid) = history();
    let keys = state.validator_set();
    let start = ChainSnapshot::new(160, parent.hash(), state.export_snapshot(), vec![], vec![]);
    let dir = tempfile::tempdir().unwrap();
    let history = Arc::new(ChainStore::open(dir.path().join("source.redb")).unwrap());
    history.install_checkpoint(&parent, &start).unwrap();
    let source = resume(&history, keys, 0);
    append(&source, &history, &created);
    let local = ChainStore::open(dir.path().join("local.redb")).unwrap();
    local.install_checkpoint(&parent, &start).unwrap();
    let validator = resume(&local, keys, 1);
    validator.lock().unwrap().start_height(161);
    let poll = || sync_with(&source, &history, &validator, &local, None, true);
    poll();
    assert!(local.load_block(161).unwrap().is_none());
    assert_eq!(
        validator.lock().unwrap().participation().catch_up_deferred,
        1
    );
    poll();
    assert_synced(&source, &validator, &local);
    assert_eq!(validator.lock().unwrap().participation().catch_up_blocks, 1);
    append(&source, &history, &paid);
    // Stalled recovery uses the immediate path even on an active seat.
    sync(&source, &history, &validator, &local, None);
    assert_synced(&source, &validator, &local);
    let p = validator.lock().unwrap().participation();
    assert_eq!(p.catch_up_blocks, 2);
    assert_eq!(p.catch_up_deferred, 1);
    assert_eq!(p.catch_up_included + p.catch_up_omitted, 1);
}
