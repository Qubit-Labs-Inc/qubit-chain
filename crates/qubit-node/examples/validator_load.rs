//! Isolated release binary rehearsal. Requires the CI cgroup launcher.
use qubit_core::{
    genesis_with_accounts, Address, ChainSnapshot, Encode, SignedTransaction, Transaction,
    ValidatorSetKeys,
};
use qubit_crypto::DsaKeypair;
use qubit_node::rpc::{rpc_get_block, rpc_get_status, rpc_submit_tx};
use qubit_storage::ChainStore;
use std::collections::HashSet;
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

// Separate funded accounts allow one current nonce each, including at 1,000.
fn sender(i: u32) -> DsaKeypair {
    let mut seed = [0xab; 32];
    seed[..4].copy_from_slice(&i.to_le_bytes());
    DsaKeypair::from_seed(seed)
}

fn seed(dir: &Path, senders: &[DsaKeypair], rows: usize) -> [u8; 32] {
    let keys = ValidatorSetKeys::dev_derived();
    let mut accounts: Vec<_> = senders
        .iter()
        .map(|key| (Address::from_public_key(&key.public.0), 1_000_000))
        .collect();
    for i in accounts.len()..rows {
        let mut address = [0; 32];
        address[..8].copy_from_slice(&(i as u64).to_be_bytes());
        accounts.push((Address(address), 1));
    }
    let (state, genesis) = genesis_with_accounts(&keys, &accounts);
    assert_eq!(state.accounts().len(), rows);
    let snapshot = ChainSnapshot::new(0, genesis.hash(), state.export_snapshot(), vec![], vec![]);
    for id in 0..4 {
        let data = dir.join(id.to_string());
        std::fs::create_dir(&data).unwrap();
        let store = ChainStore::open(data.join(format!("validator-{id}.redb"))).unwrap();
        store.commit_genesis(&genesis, &snapshot, &keys).unwrap();
    }
    *state.chain_id()
}

struct Group(Vec<Child>);

impl Drop for Group {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn addr(port: u16) -> SocketAddr {
    ([127, 0, 0, 1], port).into()
}

// The node derives peer RPC addresses from a common gossip-to-RPC offset.
fn ports() -> u16 {
    (16000..30000)
        .step_by(16)
        .find(|&base| {
            (base..base + 16)
                .map(|p| TcpListener::bind(addr(p)))
                .collect::<Result<Vec<_>, _>>()
                .is_ok()
        })
        .unwrap()
}

fn start(dir: &Path, base: u16, interval: &str) -> Group {
    let mut nodes = Group(vec![]);
    for id in 0..4 {
        let peers = (0..4)
            .filter(|&other| other != id)
            .map(|other| format!("{other}@{}", addr(base + other)))
            .collect::<Vec<_>>()
            .join(",");
        let port = base + id;
        let exe = std::env::var("BENCH_NODE").unwrap();
        let mut cmd = if id == 0 {
            let mut capped = Command::new(std::env::var("BENCH_LAUNCHER").unwrap());
            capped.arg(exe);
            capped
        } else {
            Command::new(exe)
        };
        let child = cmd
            .args(["--id", &id.to_string(), "--dev-keys"])
            .args(["--listen", &addr(port).to_string()])
            .args(["--rpc", &addr(port + 4).to_string()])
            .args(["--api-addr", &addr(port + 8).to_string()])
            .args(["--metrics-addr", &addr(port + 12).to_string()])
            .args(["--bootstrap-peers", &peers, "--min-block-seconds", interval])
            .arg("--data-dir")
            .arg(dir.join(id.to_string()))
            .stdout(std::fs::File::create(dir.join(format!("{id}.log"))).unwrap())
            .spawn()
            .unwrap();
        nodes.0.push(child);
    }
    nodes
}

// Wait for a common finalized height and hash, not just mempool admission.
fn agree(nodes: &mut Group, base: u16, after: u64) -> u64 {
    let start = Instant::now();
    loop {
        for (id, child) in nodes.0.iter_mut().enumerate() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("seat {id} exited at height {after}: {status}");
            }
        }
        if let Ok(tip) = rpc_get_status(addr(base + 4)) {
            if tip.0 > after && (5..8).all(|n| rpc_get_status(addr(base + n)) == Ok(tip)) {
                return tip.0;
            }
        }
        assert!(start.elapsed().as_secs() < 120, "stalled after {after}");
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn main() -> std::process::ExitCode {
    let count: u32 = std::env::var("BATCH").unwrap().parse().unwrap();
    assert!(matches!(count, 8 | 100 | 1000));
    let limit = qubit_core::block::MAX_TRANSACTIONS_PER_BLOCK;
    assert!(count as usize <= limit);
    let rows: usize = std::env::var("ROWS").unwrap().parse().unwrap();
    assert!((1_000_000..=5_000_000).contains(&rows));
    let interval = std::env::var("INTERVAL").unwrap();
    let sweep = std::env::var_os("SWEEP").is_some();
    let (seconds, rounds) = if sweep { (30, 4) } else { (120, 12) };
    println!("rows={rows} target={count} limit={limit} min_seconds={interval}");
    let keys: Vec<_> = (0..count).map(sender).collect();
    let dir = tempfile::tempdir().unwrap();
    let chain = seed(dir.path(), &keys, rows);
    println!("fixture complete; starting validators");
    let base = ports();
    let mut nodes = start(dir.path(), base, &interval);
    let mut height = agree(&mut nodes, base, 0);
    println!("warmup height={height}");
    let rpc = addr(base + 4);
    let mut batches = 0;
    let mut proposed = 0;
    let started = Instant::now();
    while started.elapsed().as_secs() < seconds || batches < rounds {
        let mut pending = HashSet::new();
        let batch = Instant::now();
        for (i, key) in keys.iter().enumerate() {
            let next = &keys[(i + 1) % keys.len()];
            let to = Address::from_public_key(&next.public.0);
            let tx = Transaction::transfer(key.public.0, to, 1, batches);
            let signature = key.sign(&tx.signing_bytes(&chain)).0;
            let signed = SignedTransaction { tx, signature };
            rpc_submit_tx(rpc, &signed).unwrap_or_else(|e| panic!("submit {i}: {e}"));
            assert!(pending.insert(signed.hash()));
        }
        println!("submitted={count} ms={}", batch.elapsed().as_millis());
        // A batch spread across smaller blocks is not a successful trial.
        let mut loaded = 0;
        while !pending.is_empty() {
            let end = agree(&mut nodes, base, height);
            for h in height + 1..=end {
                let block = rpc_get_block(rpc, h).unwrap().unwrap();
                let n = block.transactions.len();
                let mut bytes = Vec::new();
                block.encode(&mut bytes);
                let size = bytes.len();
                let proposer = block.header.proposer;
                println!("block={h} proposer={proposer} transfers={n} bytes={size}");
                if n == 0 {
                    continue;
                }
                if n != count as usize {
                    eprintln!("split batch at height={h} actual={n} expected={count}");
                    return std::process::ExitCode::from(42);
                }
                loaded += 1;
                if proposer == 0 {
                    proposed += 1;
                }
                for signed in block.transactions {
                    assert!(pending.remove(&signed.hash()), "unexpected transfer at {h}");
                }
            }
            height = end;
            assert!(batch.elapsed().as_secs() < 90, "pending at {height}");
        }
        assert_eq!(loaded, 1);
        batches += 1;
        let elapsed = started.elapsed().as_secs_f64();
        let finalized = batches * u64::from(count);
        let tps = finalized as f64 / elapsed;
        println!("height={height} finalized={finalized} seconds={elapsed:.2} tps={tps:.3} proposed={proposed}");
    }
    assert!(proposed > 0, "no full block proposed by seat zero");
    std::process::ExitCode::SUCCESS
}
