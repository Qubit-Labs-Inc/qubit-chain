"""Run four disposable validators. No testnet data or operator keys."""
import hashlib
import json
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
    # The demo wallet co-signs using two temporary keys, only in this copy.
    wallet = node / "wallet.rs"
    patch(wallet, '"set-name" | "propose-upgrade"', '"rotate-fixture" | "set-name" | "propose-upgrade"')
    patch(wallet, 'let body = match command {', '''let body = match command {
        "rotate-fixture" => {
            use qubit_core::rotation::{Role, RotationContext, RotationProof};
            let from=flags.signer()?.dsa;
            let next=qubit_core::ValidatorKeyMaterial::load(std::path::Path::new("incoming.key"))
                .map_err(|_|"fixture key missing")?.dsa;
            let first=flags.need("first")?.parse().map_err(|_|"height")?;
            let ctx=RotationContext{chain_id:rpc::rpc_get_chain_info(flags.rpc()?)?.chain_id,
                authority:from.public.clone(),current:from.public.clone(),generation:0,effective_height:first};
            let proof=RotationProof{
                incoming:next.public.clone(),
                authorization:from.sign(&ctx.signing_bytes(&next.public,Role::Authority)),
                possession:next.sign(&ctx.signing_bytes(&next.public,Role::Incoming))};
            TxBody::RotateSigner{first,proof:Box::new(proof)}
        }''')
    new = compile_node("after")
    return old, new, core / "state"


def api(i=0, path="upgrades"):
    with urlopen(f"http://127.0.0.1:{36000+i}/v1/{path}", timeout=3) as r:
        return json.load(r)


def rehearse(work, old, new, manifests):
    nodes = {}

    def start(i, binary, staged=False):
        peers = ",".join(f"127.0.0.1:{33000+j}" for j in IDS if j != i)
        args = [binary, "--id", str(i), "--dev-keys", "--data-dir", f"data{i}",
                "--listen", f"127.0.0.1:{33000+i}", "--peers", peers,
                "--staking-from", "1", "--epoch-blocks", str(EPOCH), "--min-block-seconds", "0"]
        if staged:
            args.extend(["--consensus-key-file", "incoming.key"])
        with (work / f"node{i}.log").open("ab") as log:
            nodes[i] = sp.Popen(args, cwd=work, stdout=log, stderr=log)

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

    def agree(height):
        until(lambda s: all(api(i)["height"] >= height for i in IDS))
        copies = [api(i, f"blocks/{height}") for i in IDS]
        assert len({(b["hash"], b["state_root"]) for b in copies}) == 1
        return copies[0]

    sp.run([new, "key", "generate", "--key-file", "incoming.key"], cwd=work, check=True)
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
        print("Rotating at", first, wallet("rotate-fixture", "--dev-validator", "0", "--first", str(first)), flush=True)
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
        until(lambda s: api(0, "status")["local_seat"] == seat)
        checked = max(api(i)["height"] for i in IDS)
        until(lambda s: s["height"] > checked and api(0, "status")["local_seat"] == seat)
        checked = max(api(i)["height"] for i in IDS)
        for h in range(checked+1, checked+101):
            until(lambda s: s["height"] >= h+1)
            block = api(1, f"blocks/{h}")
            if block["proposer"] == addrs[0] and seat in block["signer_seats"]:
                agree(h)
                print("PASS restarted signer proposed at", h, "four matching roots and hashes", flush=True)
                return
        raise RuntimeError("no post-restart proposal")
    finally:
        for i in list(nodes):
            stop(i)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("run with assertions enabled")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        rehearse(work, *build(work))
