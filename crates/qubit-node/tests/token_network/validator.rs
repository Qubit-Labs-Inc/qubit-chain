use qubit_consensus::engine::{ConsensusEngine, ConsensusEvent};
use qubit_core::{dev_validator_keypair, ValidatorSetKeys};
use qubit_node::observe::registry::HealthRegistry;
use qubit_node::persistence::{persist_finalized_events, StoreJournal};
use qubit_node::rpc::{self, OutboundMsg};
use qubit_storage::ChainStore;
use std::net::{SocketAddr, TcpListener};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

// One real engine and durable journal per process. The parent only controls
// pacing. Proposals, votes and transactions travel over the node's TCP RPC.
pub fn run(id: u8, addresses: &[SocketAddr]) {
    let store = Arc::new(ChainStore::open(format!("{id}.redb")).unwrap());
    let snapshot = store.load_snapshot().unwrap().unwrap();
    let height = snapshot.finalized_height;
    let tip = store.load_block(height).unwrap().unwrap();
    let keys = ValidatorSetKeys::dev_derived();
    let key = dev_validator_keypair(id);
    let mut engine = ConsensusEngine::from_snapshot(id, snapshot, key, keys).unwrap();
    assert_eq!(engine.state().state_root(), tip.header.state_root);
    engine.set_last_commit(tip.commit_precommits);
    engine.restore_vote_records(store.load_vote_records(height + 1).unwrap());
    engine.restore_proposal_records(store.load_proposal_records(height + 1).unwrap());
    engine.set_vote_journal(Box::new(StoreJournal(store.clone())));
    engine.set_min_block_ticks(1);
    engine.start_height(height + 1);
    assert!(engine.is_member());
    let node = Arc::new(Mutex::new(engine));
    let addr = addresses[id as usize];
    let peers: Vec<_> = addresses[..4]
        .iter()
        .copied()
        .filter(|a| *a != addr)
        .collect();
    let (tx, rx) = mpsc::sync_channel(256);
    let api = TcpListener::bind(addresses[4 + id as usize]).unwrap();
    qubit_node::api::serve(api, node.clone(), store.clone());
    rpc::spawn_rpc_server(
        addr,
        node.clone(),
        store.clone(),
        peers.clone(),
        Arc::new(HealthRegistry::new()),
        tx,
    );

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut proposed = false;
    let mut repeat = Instant::now();
    while Instant::now() < deadline {
        if std::path::Path::new("stop").exists() {
            assert_eq!(store.durable_height().unwrap(), Some(height + 1));
            return;
        }
        let incoming = rx.recv_timeout(Duration::from_millis(10));
        let mut engine = node.lock().unwrap();
        if engine.finalized_height() > height {
            continue;
        }
        let mut events = match incoming {
            Ok(OutboundMsg::Consensus(msg)) => engine.handle_message(*msg),
            Ok(OutboundMsg::LocalSubmit((_, events)) | OutboundMsg::IngestEvents(events)) => events,
            Err(mpsc::RecvTimeoutError::Timeout) => vec![],
            Err(e) => panic!("{e}"),
        };
        if !proposed && engine.finalized_height() == height && !engine.mempool().is_empty() {
            proposed = true;
            events.extend(engine.periodic_tick());
        }
        if repeat.elapsed() >= Duration::from_millis(250) {
            events.extend(engine.rebroadcast_pending());
            repeat = Instant::now();
        }
        persist_finalized_events(&store, &events).unwrap();
        drop(engine);
        for event in events {
            if let ConsensusEvent::Broadcast(msg) = event {
                rpc::relay_consensus_to_peers(&peers, &msg);
            }
        }
    }
    panic!("validator {id} timed out at height {height}");
}
