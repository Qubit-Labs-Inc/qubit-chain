//! qubit-chain node — wires crypto, core state, BFT consensus, and TCP gossip.
//!
//! This is a thin entry point; the work lives in focused modules:
//! - [`config`]    — CLI parsing, defaults, help text.
//! - [`wallet`]    — wallet subcommands (address / balance / send).
//! - [`bootstrap`] — durable load-or-genesis engine construction.

mod bootstrap;
mod config;
mod keys;
mod wallet;

use std::env;
use std::net::SocketAddr;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use qubit_network::{GossipIdentity, GossipNode, NodeIdentity};
use qubit_node::api;
use qubit_node::observe::{self, registry::HealthRegistry};
use qubit_node::peer_bindings::PeerBindings;
use qubit_node::peer_file::PeerFile;
use qubit_node::rpc;
use qubit_node::runtime::{CatchUp, NodeRuntime};

/// The queue now carries whole proposals (up to a 4 MiB wire frame).
/// Limit queued frames to 64 MiB of wire data on small validators.
const OUTBOUND_QUEUE_CAPACITY: usize = 16;

use bootstrap::{bootstrap_engine, Bootstrapped};
use config::{parse_node_config, print_node_help, resolve_seeds};

fn run_node() {
    // Structured logging must be installed before anything logs (including
    // config parsing warnings).
    observe::logging::init();

    let config = match parse_node_config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            print_node_help();
            std::process::exit(1);
        }
    };

    tracing::info!(
        validator = config.validator_id,
        listen = %config.listen,
        rpc = %config.rpc,
        metrics = %config.metrics,
        bootstrap = config.bootstrap.len(),
        max_peers = config.max_peers,
        "qubit-node starting"
    );

    let bindings = PeerBindings::load(config.peer_bindings.as_deref()).unwrap_or_else(|reason| {
        tracing::error!(reason, "invalid peer bindings");
        std::process::exit(1);
    });
    let load_role = |path: &std::path::Path| {
        qubit_core::ValidatorKeyMaterial::load(path).unwrap_or_else(|_| {
            tracing::error!(path=%path.display(),"cannot load key, check file and permissions");
            std::process::exit(1);
        })
    };
    let peer = config.peer_key_file.as_deref().map(load_role);
    let signer = config.consensus_key_file.as_deref().map(load_role);
    let Bootstrapped {
        mut engine,
        store,
        material,
        offline_authority,
        validator_set,
    } = match bootstrap_engine(
        config.validator_id,
        &config.data_dir,
        &config.key_mode,
        &config.network,
        config.join,
    ) {
        Ok(b) => b,
        Err(e) => {
            tracing::error!(error = %e, "failed to initialize node (keys/storage)");
            std::process::exit(1);
        }
    };

    let transport = bindings
        .local(
            offline_authority.as_ref().unwrap_or(&material.dsa.public),
            peer.as_ref(),
            if offline_authority.is_some() {
                Some(&material.dsa.public)
            } else {
                signer.as_ref().map(|s| &s.dsa.public)
            },
        )
        .unwrap_or_else(|reason| {
            tracing::error!(reason, "invalid key roles");
            std::process::exit(1);
        })
        .unwrap_or_else(|| {
            if offline_authority.is_some() {
                tracing::error!("delegated restart requires independent transport");
                std::process::exit(1);
            }
            NodeIdentity::from_seed(material.dsa.seed())
        });
    if let Some(signer) = signer {
        if let Err(reason) = engine.stage_consensus_signer(signer.dsa) {
            tracing::error!(reason, "invalid staged signer");
            std::process::exit(1);
        }
    }
    store.set_history(config.history);

    // Engine ticks are about two seconds, so round up: 6 seconds is 3 ticks, and
    // the real gap lands between 4 and 6 seconds.
    engine.set_min_block_ticks(config.min_block_seconds.div_ceil(2) as u32);

    // The RPC catch-up/liveness plane targets the explicitly-configured peers.
    // Gossip discovery (below) is a separate plane and does not mutate this set.
    let peer_rpc_offset = config.rpc.port().saturating_sub(config.listen.port());
    let peer_rpcs: Vec<SocketAddr> = config
        .bootstrap
        .iter()
        .map(|p| {
            SocketAddr::new(
                p.addr().ip(),
                p.addr().port().saturating_add(peer_rpc_offset),
            )
        })
        .collect();

    let peer_file = PeerFile::in_dir(&config.data_dir);
    let mut seeds = match resolve_seeds(&config.bootstrap, &validator_set, &bindings) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "invalid --bootstrap-peers");
            std::process::exit(1);
        }
    };
    // Peers met before join the seeds. A seed's address wins: the operator may
    // have just corrected it.
    for peer in peer_file.load() {
        if !seeds.iter().any(|s| s.id == peer.id) {
            seeds.push(peer);
        }
    }
    // Who may steer consensus at startup. The runtime keeps this current as
    // the registry changes.
    let participants = engine.consensus_participants();
    let validator_nodes = bindings.senders(&participants);
    if validator_nodes.len() != participants.len() {
        tracing::error!("multiple validator authorities resolve to the same peer");
        std::process::exit(1);
    }
    let identity = GossipIdentity::new(transport);
    let node_id = identity.node_id();
    let gossip = match GossipNode::bind_with_consensus_senders(
        identity,
        config.listen,
        seeds,
        config.max_peers,
        // Anyone may connect and relay, but only validators steer consensus.
        Some(validator_nodes.into_iter().collect()),
    ) {
        Ok(g) => g,
        Err(e) => {
            tracing::error!(error = ?e, "failed to bind network");
            std::process::exit(1);
        }
    };
    tracing::info!(
        node_id = %node_id,
        "others can use this node as a peer: <node_id>@<public ip>:<gossip port>"
    );
    // Bounded: if the runtime falls behind, RPC threads wait here instead of
    // queueing messages without limit. RPC threads are themselves capped.
    let (outbound_tx, outbound_rx) = mpsc::sync_channel(OUTBOUND_QUEUE_CAPACITY);

    let registry = Arc::new(HealthRegistry::new());

    let consensus = Arc::new(Mutex::new(engine));

    rpc::spawn_rpc_server(
        config.rpc,
        Arc::clone(&consensus),
        Arc::clone(&store),
        peer_rpcs.clone(),
        Arc::clone(&registry),
        outbound_tx,
    );
    api::spawn(config.api, Arc::clone(&consensus), Arc::clone(&store));
    observe::http::spawn(
        config.metrics,
        Arc::clone(&consensus),
        Arc::clone(&registry),
    );

    if !gossip.wait_for_peers(1, Duration::from_secs(8)) {
        tracing::warn!(
            connected = gossip.connected_peer_count(),
            "no gossip peers connected yet"
        );
    }
    thread::sleep(Duration::from_millis(500));

    let runtime = NodeRuntime::new(
        gossip,
        bindings,
        consensus,
        CatchUp {
            listed: peer_rpcs,
            rpc_offset: peer_rpc_offset,
            checkpoint: config.checkpoint,
            peer_file,
        },
        store,
        registry,
        outbound_rx,
    );
    runtime.run();
}

/// Print the newest checkpoint every given node agrees on, for `--checkpoint`.
fn print_checkpoint(args: &[String]) -> Result<(), String> {
    let [raw] = args else {
        return Err("usage: qubit-node checkpoint <rpc host:port,...>".into());
    };
    let nodes = raw
        .split(',')
        .map(|a| a.trim().parse().map_err(|e| format!("{a}: {e}")))
        .collect::<Result<Vec<SocketAddr>, String>>()?;
    rpc::wait_as_a_command();
    let answers = rpc::ask_history(&nodes);
    if answers.len() < nodes.len() {
        eprintln!("only {} of {} nodes answered", answers.len(), nodes.len());
    }
    println!("{}", rpc::agreed_checkpoint(&answers)?);
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() == 2 && matches!(args[1].as_str(), "--version" | "-V") {
        println!("qubit-node {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.get(1).is_some_and(|arg| arg == "rotation") {
        if let Err(e) = wallet::rotation::run(&args[2..]) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() >= 2 && args[1] == "key" {
        if let Err(e) = keys::run_key_subcommand() {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() >= 2 && args[1] == "genesis" {
        if let Err(e) = keys::run_genesis_subcommand() {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() >= 2 && args[1] == "checkpoint" {
        if let Err(e) = print_checkpoint(&args[2..]) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() >= 2 && args[1] == "wallet" {
        if let Err(e) = wallet::run_wallet() {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    // Run the node on a worker thread with a generous stack. Startup moves large
    // fixed-size ML-DSA/ML-KEM key material and state arrays by value; Windows'
    // 1 MiB default main-thread stack is too small for those debug-build frames
    // (Linux's 8 MiB main stack is fine, but this keeps behavior consistent).
    let handle = thread::Builder::new()
        .name("qubit-node".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(run_node)
        .expect("spawn node worker thread");
    if handle.join().is_err() {
        std::process::exit(1);
    }
}
