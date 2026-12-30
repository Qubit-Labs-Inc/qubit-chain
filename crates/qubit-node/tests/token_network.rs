//! Four independent processes, two finalized blocks and a full restart.
#[path = "token_network/binary.rs"]
mod binary;
#[path = "token_network/validator.rs"]
mod validator;

use qubit_core::state::token_rehearsal::history;
use qubit_core::ChainSnapshot;
use qubit_node::rpc::rpc_get_status;
use qubit_storage::ChainStore;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

#[test]
fn validator_worker() {
    let Ok(id) = std::env::var("QUBIT_REHEARSAL_ID") else {
        return;
    };
    let ports = std::env::var("QUBIT_REHEARSAL_ADDRS").unwrap();
    let addresses: Vec<SocketAddr> = ports.split(',').map(|s| s.parse().unwrap()).collect();
    assert!(addresses.iter().all(|addr| addr.ip().is_loopback()));
    validator::run(id.parse().unwrap(), &addresses);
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

fn request(addr: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn get(addr: SocketAddr, path: &str, status: &str) -> String {
    let response = request(addr, path);
    assert!(response.starts_with(status), "{response}");
    response.split_once("\r\n\r\n").unwrap().1.into()
}

fn round(dir: &Path, height: u64, args: &[&str]) {
    let reserved: Vec<_> = (0..8)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let addrs: Vec<_> = reserved.iter().map(|l| l.local_addr().unwrap()).collect();
    let ports = addrs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut group = Group(vec![]);
    drop(reserved);
    for id in 0..4 {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "validator_worker", "--nocapture"])
            .env("QUBIT_REHEARSAL_ID", id.to_string())
            .env("QUBIT_REHEARSAL_ADDRS", &ports)
            .current_dir(dir)
            .spawn()
            .unwrap();
        group.0.push(child);
    }
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut wait = |target| loop {
        let statuses = addrs[..4]
            .iter()
            .map(|a| rpc_get_status(*a))
            .collect::<Vec<_>>();
        if let Ok((h, root)) = statuses[0] {
            if h == target && statuses.iter().all(|s| s == &Ok((h, root))) {
                break;
            }
        }
        for child in &mut group.0 {
            assert!(child.try_wait().unwrap().is_none(), "early validator exit");
        }
        assert!(Instant::now() < deadline, "{statuses:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    wait(height - 1);
    let result = Command::new(env!("CARGO_BIN_EXE_qubit-node"))
        .arg("wallet")
        .args(args)
        .args(["--dev-validator", "0", "--rpc", &addrs[0].to_string()])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("submitted tx hash="));
    wait(height);
    let path = format!("/v1/assets/3/balances/{}", "07".repeat(32));
    for api in &addrs[4..] {
        let token = get(*api, "/v1/assets/3", "HTTP/1.1 200");
        assert!(token.contains("\"symbol\":\"MOON\""), "{token}");
        assert!(token.contains("\"supply\":\"1000000\""));
        let page = get(*api, "/v1/assets?after=2&limit=1", "HTTP/1.1 200");
        assert_eq!(page, format!("{{\"assets\":[{token}]}}"));
        let balance = get(*api, &path, "HTTP/1.1 200");
        let value = if height == 162 { 0 } else { 75 };
        assert!(
            balance.contains(&format!("\"balance\":\"{value}\"")),
            "{balance}"
        );
        get(*api, "/v1/assets/4", "HTTP/1.1 404");
        get(*api, "/v1/assets?limit=999", "HTTP/1.1 400");
    }
    let stop = dir.join("stop");
    std::fs::write(&stop, []).unwrap();
    for child in &mut group.0 {
        assert!(child.wait().unwrap().success());
    }
    std::fs::remove_file(stop).unwrap();
}

#[test]
fn create_restart_and_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, _, created, _) = history();
    state.apply_block(&created).unwrap();
    let initial = ChainSnapshot::new(161, created.hash(), state.export_snapshot(), vec![], vec![]);
    for id in 0..4 {
        let store = ChainStore::open(dir.path().join(format!("{id}.redb"))).unwrap();
        store.install_checkpoint(&created, &initial).unwrap();
    }
    round(
        dir.path(),
        162,
        &[
            "create-asset",
            "--name",
            "Moon Token",
            "--symbol",
            "MOON",
            "--decimals",
            "2",
            "--supply",
            "1000000",
        ],
    );
    round(
        dir.path(),
        163,
        &[
            "send-asset",
            "--asset-id",
            "3",
            "--to",
            &"07".repeat(32),
            "--value",
            "75",
        ],
    );
}
