"""Run four disposable validators. No testnet data or operator keys."""
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess as sp
import tempfile
import time
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[1]
EPOCH = 30
IDS = range(4)


def patch(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise RuntimeError(f"Review fixture edits for {path}: {old}")
    path.write_text(text.replace(old, new))


def build(work):
    # Never put a fixture binary or an activation override in the source tree.
    src = work / "source"
    src.mkdir()
    archive = sp.check_output(["git", "archive", "HEAD"], cwd=ROOT)
    sp.run(["tar", "-x", "-C", src], input=archive, check=True)
    core = src / "crates/qubit-core/src"
    node = src / "crates/qubit-node/src"
    migration = core / "state/migration.rs"
    marker = "fn live_activation(&self) -> Option<u64> {"
    patch(migration, marker, marker + f"\n if self.staking.epoch_blocks=={EPOCH} {{return Some({EPOCH+1});}}")
    patch(node / "bootstrap.rs",
          "if let Some(height) = network.staking_from {\n        let schedule = ProtocolSchedule::new(vec![(0, 1), (height, 2)])",
          "if network.staking_from.is_some() {\n        let schedule = ProtocolSchedule::new(vec![(0, 2)])")
    def compile_node(name):
        target = work / "target"
        sp.run(["cargo", "build", "--release", "--locked", "--target-dir", target,
                "-p", "qubit-node"], cwd=src, check=True)
        return shutil.copy2(target / "release/qubit-node", work / name)

    old = compile_node("before")
    patch(migration, "cfg!(test) && *id == [0xad; 32]", "*id != TESTNET_ID")
    patch(core / "snapshot.rs", "cfg!(test) && schema_version == ROTATION_SCHEMA",
          "schema_version == ROTATION_SCHEMA")
    # Only the disposable binary can materialize a dev key or relay the
    # verified file. The offline commands run unchanged in both builds.
    patch(node / "wallet.rs", '        "address" => wallet_address(&flags),', '''
        "fixture-key" => ValidatorKeyMaterial::dev_derived(0)
            .write(std::path::Path::new("authority.key")).map_err(|_|"fixture key".into()),
        "fixture-relay" => {
            use qubit_core::Decode;
            let bytes=std::fs::read("rotation.tx").map_err(|_|"fixture transaction")?;
            let (tx,n)=SignedTransaction::decode(&bytes).map_err(|_|"fixture decode")?;
            if n!=bytes.len() || !matches!(tx.tx.body,TxBody::RotateSigner{..}) {
                return Err("expected rotation".into());
            }
            rpc::rpc_submit_tx(flags.rpc()?, &tx)?;
            println!("{}",hex_encode(&tx.hash()));
            Ok(())
        }
        "address" => wallet_address(&flags),''')
    new = compile_node("after")
    return old, new, core / "state"


def api(i=0, path="upgrades"):
    with urlopen(f"http://127.0.0.1:{36000+i}/v1/{path}", timeout=3) as r:
        return json.load(r)


def rehearse(work, old, new, manifests):
    nodes = {}

    def start(i, binary, staged=False, offline=None):
        peers = ",".join(f"127.0.0.1:{33000+j}" for j in IDS if j != i)
        args = [binary, "--id", str(i), "--data-dir", f"data{i}",
                "--listen", f"127.0.0.1:{33000+i}", "--peers", peers, "--min-block-seconds", "0"]
        env = dict(os.environ, QBT_LOG="info", QUBIT_KEY_FILE=str(work / "absent.key"),
                   QUBIT_VALIDATOR_SET=str(work / "absent.set"))
        if offline:
            args.extend(["--peer-bindings", "pins"])
        if offline and i == 0:
            args.extend(["--offline-authority", offline, "--peer-key-file", "peer.key",
                         "--consensus-key-file", "incoming.key"])
            wrong = sp.run([*args[:-1], "peer.key"], cwd=work, capture_output=True,
                           env=env, timeout=15)
            assert wrong.returncode and b"does not match finalized delegation" in wrong.stdout + wrong.stderr
        else:
            args.extend(["--dev-keys", "--staking-from", "1", "--epoch-blocks", str(EPOCH)])
            if staged:
                args.extend(["--consensus-key-file", "incoming.key"])
        with (work / f"node{i}.log").open("ab") as log:
            nodes[i] = sp.Popen(args, cwd=work, env=env, stdout=log, stderr=log)

    def stop(i):
        proc = nodes.pop(i)
        proc.terminate()
        proc.wait(timeout=10)

    def wallet(*args):
        return sp.check_output([new, "wallet", *args, "--rpc", "127.0.0.1:34000"],
                               cwd=work, text=True, timeout=15).strip()

    def until(condition, timeout=120):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if any(p.poll() is not None for p in nodes.values()):
                raise RuntimeError("validator exited")
            try:
                s = api()
                if condition(s):
                    return s
            except OSError:
                pass
            time.sleep(.05)
        raise TimeoutError(api())

    def verify_proposal(mode):
        until(lambda s: api(0, "status")["local_seat"] == seat)
        checked = max(api(i)["height"] for i in IDS)
        until(lambda s: s["height"] > checked and api(0, "status")["local_seat"] == seat)
        checked = max(api(i)["height"] for i in IDS)
        for h in range(checked+1, checked+101):
            until(lambda s: s["height"] >= h+1)
            block = api(1, f"blocks/{h}")
            if block["proposer"] == addrs[0] and seat in block["signer_seats"]:
                agree(h)
                print("PASS", mode, "signer proposed at", h, "four matching roots and hashes", flush=True)
                return
        raise RuntimeError("no post-restart proposal")

    def agree(height):
        until(lambda s: all(api(i)["height"] >= height for i in IDS))
        copies = [api(i, f"blocks/{height}") for i in IDS]
        assert len({(b["hash"], b["state_root"]) for b in copies}) == 1
        return copies[0]

    def offline(*args):
        return sp.check_output([new, "rotation", *args], cwd=work, text=True).strip()

    wallet("fixture-key")
    sp.run([new, "key", "generate", "--key-file", "backup.key"], cwd=work, check=True)
    for role, source in [("authority", "authority.key"), ("incoming", "backup.key")]:
        public = sp.check_output([new, "key", "export-pubkey", "--key-file", source], cwd=work)
        (work / f"{role}.pub").write_bytes(public)
    offline("restore", "--key-file", "backup.key", "--public-file", "incoming.pub",
            "--out", "incoming.key")
    (work / "backup.key").unlink()
    try:
        for i in IDS:
            start(i, old if i == 3 else new, i == 0)
        until(lambda s: s["height"] > 2)
        addrs = [wallet("address", "--dev-validator", str(i)) for i in IDS]
        for i, addr in enumerate(addrs):
            wallet("send", "--seed", str(i), "--to", addr, "--value", "10000")
        for version in range(4, 10):
            s = until(lambda s: s["height"] >= EPOCH+1 and s["next_version"] == version-1
                      and s["proposal_target"] and s["height"] % EPOCH < EPOCH//2)
            target = s["proposal_target"]
            manifest = (manifests / f"v{version}.manifest").read_bytes() if version < 9 else b"qubit/rotation/fixture/v9"
            digest = hashlib.sha3_256(manifest).hexdigest()
            proposal = wallet("propose-upgrade", "--dev-validator", "0", "--version", str(version),
                              "--first", str(target), "--release", digest).split("=")[-1]
            until(lambda s: s["proposals"] and s["proposals"][0]["id"] == proposal)
            for i in range(3):
                wallet("ready", "--dev-validator", str(i), "--proposal", proposal)
            until(lambda s: s["height"] >= target + 1)
            print("Activated", version, target, flush=True)
        until(lambda s: api(3)["height"] == target-1 and api(3)["upgrade_required"])
        stop(3)
        start(3, new)
        agree(target)
        s = until(lambda s: 1 <= s["height"] % EPOCH <= EPOCH//2)
        first = ((s["height"]-1)//EPOCH+1)*EPOCH+1
        status = api(0, "status")
        nonce = api(0, f"accounts/{addrs[0]}")["nonce"]
        context = ["--authority-pub", "authority.pub", "--current-pub", "authority.pub",
                   "--incoming-pub", "incoming.pub", "--chain-id", status["chain_id"],
                   "--generation", "0", "--first", str(first)]
        cost = ["--nonce", str(nonce), "--fee-cap", str(2 * int(status["base_fee"])), "--tip", "0"]
        offline("prove", *context, "--key-file", "incoming.key", "--out", "possession")
        signed = offline("sign", *context, *cost, "--proof", "possession",
                         "--key-file", "authority.key", "--out", "rotation.tx")
        (work / "authority.key").unlink()
        verified = offline("verify", *context, *cost, "--tx", "rotation.tx")
        assert signed == verified
        submitted = wallet("fixture-relay")
        assert submitted == verified.split("=")[-1]
        print("Rotating at", first, verified, flush=True)
        agree(first-1)
        agree(first)
        seat = api(0, "status")["local_seat"]
        assert seat in IDS
        stop(0)
        start(0, new)
        baseline = api(1)["height"]
        until(lambda s: s["height"] >= baseline+2 and api(0, "status")["local_seat"] is None)
        print("Missing signer followed without voting", flush=True)
        stop(0)
        start(0, new, True)
        verify_proposal("staged")
        # Switch the authenticated peer on every replica. The restarting
        # validator must resolve its authority from public state alone.
        for i in IDS:
            stop(i)
        authority = re.search(r"node_id[^\n]*?([a-f0-9]{64})", (work / "node0.log").read_text())[1]
        sp.run([new, "key", "generate", "--key-file", "peer.key"], cwd=work, check=True)
        peer = sp.check_output([new, "key", "inspect", "--key-file", "peer.key"],
                               cwd=work, text=True).strip()
        (work / "pins").write_text(f"{authority} {peer}\n")
        for i in IDS:
            start(i, new, offline=authority)
        verify_proposal("offline-authority")
        assert not (work / "absent.key").exists()
        assert peer in (work / "node0.log").read_text()
    except Exception:
        for log in work.glob("node*.log"):
            print(log.name, log.read_text()[-800:])
        raise
    finally:
        for i in list(nodes):
            stop(i)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("run with assertions enabled")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        rehearse(work, *build(work))
