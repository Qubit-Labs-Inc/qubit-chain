//! Exercise the full release-profile executable with the test-only token feature.
use super::*;

const NODE: &str = env!("CARGO_BIN_EXE_qubit-node");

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

fn start(dir: &Path, base: u16) -> Group {
    let mut nodes = Group(vec![]);
    for id in 0..4 {
        let peers = (0..4)
            .filter(|&other| other != id)
            .map(|other| format!("{other}@{}", addr(base + other)))
            .collect::<Vec<_>>()
            .join(",");
        let port = base + id;
        let child = Command::new(NODE)
            .args(["--id", &id.to_string(), "--dev-keys"])
            .args(["--listen", &addr(port).to_string()])
            .args(["--rpc", &addr(port + 4).to_string()])
            .args(["--api-addr", &addr(port + 8).to_string()])
            .args(["--metrics-addr", &addr(port + 12).to_string()])
            .args(["--bootstrap-peers", &peers, "--min-block-seconds", "4"])
            .arg("--data-dir")
            .arg(dir.join(id.to_string()))
            .spawn()
            .unwrap();
        nodes.0.push(child);
    }
    nodes
}

fn agree(nodes: &mut Group, base: u16, min: u64, path: &str, expected: &str) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        for child in &mut nodes.0 {
            assert!(child.try_wait().unwrap().is_none(), "node exited");
        }
        let tips: Vec<_> = (4..8).map(|n| rpc_get_status(addr(base + n))).collect();
        if let Ok((height, root)) = tips[0] {
            if height >= min
                && tips.iter().all(|tip| tip == &Ok((height, root)))
                && (8..12).all(|n| request(addr(base + n), path).contains(expected))
            {
                return height;
            }
        }
        assert!(Instant::now() < deadline, "{path} {expected} {tips:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn submit(port: u16, args: &[&str]) {
    let output = Command::new(NODE)
        .arg("wallet")
        .args(args)
        .args(["--dev-validator", "0", "--rpc", &addr(port).to_string()])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn full_node_crash_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, _, created, _) = history();
    state.apply_block(&created).unwrap();
    let initial = ChainSnapshot::new(161, created.hash(), state.export_snapshot(), vec![], vec![]);
    for id in 0..4 {
        let data = dir.path().join(id.to_string());
        std::fs::create_dir(&data).unwrap();
        let store = ChainStore::open(data.join(format!("validator-{id}.redb"))).unwrap();
        store.install_checkpoint(&created, &initial).unwrap();
    }
    let base = ports();
    let mut nodes = start(dir.path(), base);
    agree(
        &mut nodes,
        base,
        162,
        "/v1/status",
        "\"protocol_version\":10",
    );
    submit(
        base + 4,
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
    let asset = "/v1/assets/3";
    let symbol = "\"symbol\":\"MOON\"";
    let issued = agree(&mut nodes, base, 163, asset, symbol);
    // Kill all processes without a clean shutdown and reuse the same data.
    drop(nodes);
    let mut nodes = start(dir.path(), base);
    agree(&mut nodes, base, issued + 1, asset, symbol);
    let to = "07".repeat(32);
    submit(
        base + 5,
        &[
            "send-asset",
            "--asset-id",
            "3",
            "--to",
            &to,
            "--value",
            "75",
        ],
    );
    let path = format!("{asset}/balances/{to}");
    agree(&mut nodes, base, issued + 2, &path, "\"balance\":\"75\"");
}

// Keep these wire vectors in sync with qubit-web/tests/tokens.test.mjs.
// A browser signature is only useful if the node decodes the same body.
#[test]
fn browser_token_vectors() {
    use qubit_core::{state::TokenMetadata, Address, Encode, TxBody};

    let issue = TxBody::CreateAsset {
        metadata: TokenMetadata::new("Moon Token", "MOON", 2).unwrap(),
        supply: 1_000_000,
    };
    let send = TxBody::AssetTransfer {
        asset_id: 3,
        recipient: Address([7; 32]),
        value: 75,
    };
    let prefix = "0a0a4d6f6f6e20546f6b656e044d4f4f4e0240420f";
    let create_hex = format!("{prefix}{}", "00".repeat(13));
    let send_hex = format!("0803000000{}4b{}", "07".repeat(32), "00".repeat(15));
    for (body, expected) in [(issue, create_hex), (send, send_hex)] {
        let mut bytes = Vec::new();
        body.encode(&mut bytes);
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, expected);
    }
}
