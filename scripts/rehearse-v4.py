"""Rehearse governed transitions on four disposable loopback validators."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess as sp
import tempfile
import time
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[1]
BASE = "ab78be10a339a6bf4a26cf452cc599e6af606fe2"
IDS = range(4)


def replace(path, old, new):
    source = path.read_text()
    if source.count(old) != 1:
        raise RuntimeError(f"Review the dev fixture for {path}")
    path.write_text(source.replace(old, new))


def build(directory, revision, *, fund_pool=False, epoch=250):
    directory.mkdir()
    archive = sp.check_output(["git", "archive", revision], cwd=ROOT)
    sp.run(["tar", "-x", "-C", directory], input=archive, check=True)
    # Both releases need identical launch parameters. Patch disposable copies
    # so neither binary nor any activation override enters the release build.
    crates = directory / "crates"
    marker = "fn live_activation(&self) -> Option<u64> {"
    replace(crates / "qubit-core/src/state/migration.rs", marker,
            marker + f"\n        if self.staking.epoch_blocks == {epoch} {{return Some({epoch + 1});}}")
    replace(crates / "qubit-node/src/bootstrap.rs",
            "if let Some(height) = network.staking_from {\n"
            "        let schedule = ProtocolSchedule::new(vec![(0, 1), (height, 2)])",
            "if network.staking_from.is_some() {\n"
            "        let schedule = ProtocolSchedule::new(vec![(0, 2)])")
    if fund_pool:
        # Only disposable builds get a nonzero secondary balance. Use the
        # same v6 fixture on both sides of the transition under test.
        replace(crates / "qubit-core/src/state/migration.rs",
                "self.assets = Default::default();",
                """self.assets = Default::default();
                    let account = crate::Address::from_public_key(&crate::dev_keypair(3).public.0);
                    self.assets.mint(account, 1_000_000).unwrap();""")
    target = directory / "target"
    sp.run(["cargo", "build", "--locked", "--release", "-p", "qubit-node",
            "--target-dir", target], cwd=directory, check=True)
    return target / "release/qubit-node"


def api(i=0, path="upgrades"):
    with urlopen(f"http://127.0.0.1:{36000+i}/v1/{path}", timeout=3) as response:
        return json.load(response)


def rehearse(work, old, new, digest, v5_digest=None, v6_digest=None, pool_release=None, lag_v6=False, retry_manifests=None):
    nodes = {}

    def start(i, binary):
        peers = ",".join(f"127.0.0.1:{33000+j}" for j in IDS if j != i)
        with (work / f"node{i}.log").open("ab") as log:
            nodes[i] = sp.Popen([
                binary, "--id", str(i), "--dev-keys", "--data-dir", f"data{i}",
                "--listen", f"127.0.0.1:{33000+i}", "--peers", peers,
                "--staking-from", "1", "--epoch-blocks", "150" if retry_manifests else "250", "--min-block-seconds", "0",
            ], cwd=work, stdout=log, stderr=log)

    def wallet(*args):
        return sp.check_output([new, "wallet", *args, "--rpc", "127.0.0.1:34000"],
                               cwd=work, text=True, timeout=15).strip()

    def until(condition, timeout=120):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            assert all(n.poll() is None for n in nodes.values()), "validator exited"
            try:
                status = api()
                if condition(status):
                    return status
            except OSError:
                pass  # The local API may be starting.
            time.sleep(0.08)
        raise TimeoutError(api())

    def roll(i):
        height = api(i)["height"]
        nodes[i].terminate()
        nodes[i].wait(timeout=10)
        start(i, new)
        until(lambda s: api(i)["height"] >= max(height + 3, s["height"] - 2))
        # Catch-up alone can reflect blocks finalized during the restart.
        # Require a fresh proposal from this validator finalized by a peer.
        peer = (i + 1) % len(IDS)
        checked = max(api(i)["height"], api(peer)["height"])

        def participated(_):
            nonlocal checked
            common = min(api(i)["height"], api(peer)["height"])
            while checked < common:
                path = f"blocks/{checked + 1}"
                block = api(peer, path)
                if block["proposer"] == addresses[i]:
                    assert api(i, path)["hash"] == block["hash"]
                    return True
                checked += 1
            return False

        until(participated)
        print("Restarted", i, "from", height, "and proposed at", checked + 1, flush=True)

    try:
        for i in IDS:
            start(i, old)
        until(lambda s: s["height"] > 3)
        chain = api(0, "status")["chain_id"]
        addresses = [wallet("address", "--dev-validator", str(i)) for i in IDS]
        for i, addr in enumerate(addresses):
            wallet("send", "--seed", str(i), "--to", addr, "--value", "10000")
        idle = "accounts/" + wallet("address", "--seed", "3")
        if retry_manifests:
            retry_rehearsal(chain, addresses, retry_manifests, wallet, until, None if old == new else roll)
            return
        status = until(lambda s: s["height"] >= 251)
        assert status["next_version"] == 3 and status["proposal_target"] == 751
        before = api(0, idle)
        assert int(before["balance"]) > 0
        for i in range(3):
            roll(i)
        proposal = wallet("propose-upgrade", "--dev-validator", "0", "--version", "4",
                          "--first", "751", "--release", digest).split("=")[-1]
        until(lambda s: s["proposals"] and s["proposals"][0]["id"] == proposal)
        for i in range(3):
            wallet("ready", "--dev-validator", str(i), "--proposal", proposal)
        status = until(lambda s: s["height"] >= 500)
        assert status["scheduled"] == proposal
        assert int(status["proposals"][0]["ready_power"]) == 300000
        status = until(lambda s: s["height"] >= 758)
        assert api(3)["height"] == 750 and api(3)["upgrade_required"]
        assert api(3, "blocks/750")["hash"] == api(0, "blocks/750")["hash"]
        # The last v3 block includes the epoch payout. Compare after it.
        for addr in addresses:
            assert api(3, "accounts/" + addr) == api(0, "accounts/" + addr)
        assert api(0, idle) == before
        approval = dict(proposal=proposal, release=digest, first=751)
        assert status["v4_approval"] == approval and not status["proposals"]
        assert status["scheduled"] is None
        print("v3 stopped at 750, v4 continued to", status["height"], flush=True)
        roll(3)
        roll(1)
        until(lambda s: all(api(i)["height"] >= 780 for i in IDS))
        for i in IDS:
            assert api(i, "status")["chain_id"] == chain
            assert api(i)["next_version"] == 4 and api(i)["v4_approval"] == approval
        previous = api(0, "blocks/747")["hash"]
        for height in range(748, 781):
            path = f"blocks/{height}"
            block = api(0, path)
            assert block["parent_hash"] == previous
            previous = block["hash"]
            for i in range(1, 4):
                peer = api(i, path)
                assert peer["hash"] == previous and peer["state_root"] == block["state_root"]
        print("PASS through 780", previous)
        if v5_digest is not None:
            def name(i, address):
                entries = api(i, "validators")["validators"]
                return next(v["name"] for v in entries if v["address"] == address)

            target = api()["proposal_target"]
            proposal = wallet("propose-upgrade", "--dev-validator", "0", "--version", "5",
                              "--first", str(target), "--release", v5_digest).split("=")[-1]
            until(lambda s: s["proposals"] and s["proposals"][0]["id"] == proposal)
            for i in range(3):
                wallet("ready", "--dev-validator", str(i), "--proposal", proposal)
            status = until(lambda s: s["height"] >= target + 2)
            assert status["v5_approval"] == dict(first=target, release=v5_digest, proposal=proposal)
            assert status["v4_approval"] == approval
            assert api(0, f"blocks/{target-1}")["timestamp"] is None
            assert name(0, addresses[0]) is None
            for i in (0, 1):
                wallet("set-name", "--dev-validator", str(i), "--name", "North_1")
            until(lambda s: all(name(0, a) == "North_1" for a in addresses[:2]))
            wallet("set-name", "--dev-validator", "0", "--name", "North-2.test")
            until(lambda s: name(0, addresses[0]) == "North-2.test")
            roll(0)
            until(lambda s: all(api(i)["height"] >= target + 15 for i in IDS))
            for i in IDS:
                assert name(i, addresses[0]) == "North-2.test"
                assert name(i, addresses[1]) == "North_1"
                assert name(i, addresses[2]) is None
            previous = 0
            for h in range(target, target + 16):
                blocks = [api(i, f"blocks/{h}") for i in IDS]
                assert len({(b["hash"], b["timestamp"], b["state_root"]) for b in blocks}) == 1
                stamp = blocks[0]["timestamp"]
                assert previous < stamp and abs(time.time()*1000 - stamp) < 120_000
                previous = stamp
            assert api(0, "blocks?limit=1")["blocks"][0]["timestamp"] >= previous
            print("PASS v5 at", target, "names, rename, restart and timestamps", previous)

        if v6_digest is not None:
            v5_approval = status["v5_approval"]
            target = api()["proposal_target"]
            proposal = wallet("propose-upgrade", "--dev-validator", "0", "--version", "6",
                              "--first", str(target), "--release", v6_digest).split("=")[-1]
            until(lambda s: s["proposals"] and s["proposals"][0]["id"] == proposal)
            for i in range(3):
                wallet("ready", "--dev-validator", str(i), "--proposal", proposal)
            until(lambda s: s["height"] >= target + 3)
            roll(2)
            until(lambda s: all(api(i)["height"] >= target + 15 for i in IDS))
            for i in IDS:
                status = api(i)
                assert status["v4_approval"] == approval and status["v5_approval"] == v5_approval
                assert status["v6_approval"] == dict(first=target, release=v6_digest, proposal=proposal)
                assert status["next_version"] == 6 and api(i, "status")["chain_id"] == chain
                assert name(i, addresses[0]) == "North-2.test"
                seed = "1000000" if pool_release else "0"
                assert api(i, idle) == dict(before, asset_balances={"1": seed})
            previous = api(0, f"blocks/{target-1}")
            for h in range(target, target + 16):
                blocks = [api(i, f"blocks/{h}") for i in IDS]
                assert len({(b["hash"], b["timestamp"], b["state_root"]) for b in blocks}) == 1
                assert blocks[0]["parent_hash"] == previous["hash"]
                assert blocks[0]["timestamp"] > previous["timestamp"]
                previous = blocks[0]
            print("PASS v6 at", target, "restart, receipts and identical roots")

        if pool_release:
            new, v7_digest = pool_release
            for i in (range(3) if lag_v6 else IDS):
                roll(i)
            target = api()["proposal_target"]
            proposal = wallet("propose-upgrade", "--dev-validator", "0", "--version", "7",
                              "--first", str(target), "--release", v7_digest).split("=")[-1]
            until(lambda s: s["proposals"] and s["proposals"][0]["id"] == proposal)
            for i in range(3):
                wallet("ready", "--dev-validator", str(i), "--proposal", proposal)
            # A lagging validator may be drawn several times in a row.
            until(lambda s: s["height"] >= target + 4, timeout=300 if lag_v6 else 120)
            if lag_v6:
                until(lambda s: api(3)["height"] == target - 1 and api(3)["upgrade_required"])
                assert api(3, f"blocks/{target-1}")["hash"] == api(0, f"blocks/{target-1}")["hash"]
                print("v6 stopped before", target, "and the other three continued", flush=True)
                roll(3)
            until(lambda s: all(api(i)["height"] >= target + 4 for i in IDS))
            expected = dict(first=target, release=v7_digest, proposal=proposal)
            for i in IDS:
                assert api(i)["v7_approval"] == expected
                assert api(i, "status")["chain_id"] == chain
                assert api(i, idle) == dict(before, asset_balances={"1": "1000000"}, pool_shares="0")
                assert api(i, "pool") == dict(native="0", secondary="0", total_shares="0")

            def execute(command, *flags):
                prior = api(0, idle)["nonce"]
                result = wallet(command, "--seed", "3", *flags).split("=")[-1]
                until(lambda s: all(api(i, idle)["nonce"] == prior + 1 for i in IDS))
                return result

            hashes = [execute("add-liquidity", "--max-native", "100000", "--max-secondary",
                              "100000", "--min-shares", "99000")]
            assert api(0, idle)["pool_shares"] == "99000"
            assert api(0, "pool") == dict(native="100000", secondary="100000", total_shares="100000")
            for side, amount, minimum in [("native", "10000", "9090"), ("secondary", "9090", "9999")]:
                hashes.append(execute("swap", "--input", side, "--amount", amount,
                                      "--min-out", minimum, "--deadline", str(api()["height"] + 100)))
            roll(1)
            hashes.append(execute("remove-liquidity", "--shares", "99000", "--min-native",
                                  "99000", "--min-secondary", "99000"))
            roll(0)
            last = min(api(i)["height"] for i in IDS)
            prior = api(0, f"blocks/{target-1}")["hash"]
            found = []
            for h in range(target, last + 1):
                blocks = [api(i, f"blocks/{h}") for i in IDS]
                assert len({(b["hash"], b["state_root"]) for b in blocks}) == 1
                assert blocks[0]["parent_hash"] == prior
                prior = blocks[0]["hash"]
                found.extend(t["hash"] for t in blocks[0]["transactions"] if t["pool"])
            assert found == hashes
            for i in IDS:
                after, pool = api(i, idle), api(i, "pool")
                assert pool == dict(native="1001", secondary="1000", total_shares="1000")
                assert after["pool_shares"] == "0"
                # Four operations pay the dev base fee of ten each.
                assert int(after["balance"]) + int(pool["native"]) + 40 == int(before["balance"])
                assert int(after["asset_balances"]["1"]) + int(pool["secondary"]) == 1_000_000
                assert after == api(0, idle)
            print("PASS v7 at", target, "through", last, "signed deposit, both swaps, withdrawal and restarts")

    finally:
        for node in nodes.values():
            node.terminate()
        for node in nodes.values():
            try:
                node.wait(timeout=10)
            except sp.TimeoutExpired:
                node.kill()
                node.wait()


def retry_rehearsal(chain, addresses, manifests, wallet, until, roll):
    # Align activation with the observed block 2252 and the original dev
    # validator set. The last process remains on v7 until after the retry.
    for version in range(4, 9):
        if version == 8 and roll:
            for i in range(3):
                roll(i)
            until(lambda s: s["height"] >= 1951, timeout=240)
        else:
            until(lambda s: s["next_version"] == version - 1 and s["height"] >= 151)
        target = api()["proposal_target"]
        if version == 8 and roll:
            assert target == 2251
        digest = hashlib.sha3_256((manifests / f"v{version}.manifest").read_bytes()).hexdigest()
        proposal = wallet("propose-upgrade", "--dev-validator", "0", "--version", str(version),
                          "--first", str(target), "--release", digest).split("=")[-1]
        until(lambda s: s["proposals"] and s["proposals"][0]["id"] == proposal)
        for i in range(3):
            wallet("ready", "--dev-validator", str(i), "--proposal", proposal)
        status = until(lambda s: s["height"] >= target + 1)
        assert status[f"v{version}_approval"] == dict(first=target, release=digest, proposal=proposal)
        print("Activated", version, "at", target, flush=True)

    if not roll:
        for i in IDS:
            assert api(i, "status")["chain_id"] == chain
            assert api(i, "status")["local_seat"] in IDS
            for v in range(4, 9):
                receipt = status[f"v{v}_approval"]
                assert api(i)[f"v{v}_approval"] == receipt
                h = receipt["first"]
                block = api(i, f"blocks/{h}")
                assert block["hash"] == api(0, f"blocks/{h}")["hash"]
                assert block["state_root"] == api(0, f"blocks/{h}")["state_root"]
                assert len(set(block["signer_seats"])) >= 3
        print("PASS one binary through v4-v8, matching receipts, hashes and roots")
        return
    until(lambda s: api(3)["height"] == 2250 and api(3)["upgrade_required"])
    # At 2252 the first three legacy draws all select seat 2. A different
    # first backup is guaranteed by the unit vectors, independent of clocks.
    parent = api(0, "blocks/2251")
    child = api(0, "blocks/2252")
    assert child["proposer_seat"] == 1 and child["proposer"] != addresses[3]
    gap = child["timestamp"] - parent["timestamp"]
    print("2252 gap (ms)", gap, "backup seat", child["proposer_seat"], flush=True)
    roll(3)
    roll(0)
    until(lambda s: all(api(i)["height"] >= 2266 for i in IDS))
    previous = api(0, "blocks/2250")["hash"]
    for h in range(2251, min(api(i)["height"] for i in IDS) + 1):
        blocks = [api(i, f"blocks/{h}") for i in IDS]
        assert len({(b["hash"], b["state_root"]) for b in blocks}) == 1
        assert blocks[0]["parent_hash"] == previous
        previous = blocks[0]["hash"]
    for i in IDS:
        assert api(i, "status")["chain_id"] == chain
        assert api(i)["v8_approval"] == status["v8_approval"]
    print("PASS v8 through", h, "rejoin, restart and matching roots", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O to enable assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("--v5", action="store_true", help="continue into v5 and test names and time")
    parser.add_argument("--v6", action="store_true", help="continue through v5 to the empty v6 ledger")
    parser.add_argument("--v7", action="store_true", help="continue to v7 with a synthetic balance")
    parser.add_argument("--lag-v6", action="store_true", help="keep one validator on v6 until v7 finalizes")
    parser.add_argument("--v8", action="store_true", help="replay the missing proposer at height 2252")
    parser.add_argument("--bundle", action="store_true", help="one build across five governance rounds")
    args = parser.parse_args()
    if args.bundle and sum(vars(args).values()) != 1:
        parser.error("--bundle runs alone")
    if args.v8 and (args.v5 or args.v6 or args.v7 or args.lag_v6):
        parser.error("--v8 runs its own v3 to v8 sequence")
    if args.lag_v6 and not args.v7:
        parser.error("--lag-v6 requires --v7")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        if args.bundle:
            new = build(work / "bundle", "HEAD", epoch=150)
            rehearse(work, new, new, None, retry_manifests=work / "bundle/crates/qubit-core/src/state")
            raise SystemExit(0)
        if args.v8:
            old = build(work / "v7", "03b50ddff1c4a94e43d5bbd315dcda7922da2eb0", epoch=150)
            new = build(work / "v8", "HEAD", epoch=150)
            rehearse(work, old, new, None, retry_manifests=work / "v8/crates/qubit-core/src/state")
            raise SystemExit(0)
        old = build(work / "old", BASE)
        # Pin the reviewed v6 code so one validator really lacks v7.
        prior = "3fde10eae8763f49bf2db16629c9ed8dd6a4b0b1" if args.v7 else "HEAD"
        new = build(work / "new", prior, fund_pool=args.v7)
        pool_release = None
        if args.v7:
            latest = build(work / "pool", "HEAD", fund_pool=True)
            v7 = work / "pool/crates/qubit-core/src/state/v7.manifest"
            pool_release = latest, hashlib.sha3_256(v7.read_bytes()).hexdigest()
        manifest = work / "new/crates/qubit-core/src/state/v4.manifest"
        v5 = manifest.with_name("v5.manifest")
        digest = hashlib.sha3_256(v5.read_bytes()).hexdigest() if args.v5 or args.v6 or args.v7 else None
        v6 = manifest.with_name("v6.manifest")
        assets = hashlib.sha3_256(v6.read_bytes()).hexdigest() if args.v6 or args.v7 else None
        rehearse(work, old, new, hashlib.sha3_256(manifest.read_bytes()).hexdigest(), digest, assets, pool_release, args.lag_v6)
