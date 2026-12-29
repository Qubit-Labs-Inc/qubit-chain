"""Use disposable file keys and loopback ports 33000-33003 (+1000/2000/3000)."""
import json
from pathlib import Path
import subprocess as sp
import tempfile
import time
from urllib.request import urlopen

NODE = Path(__file__).resolve().parents[1] / "target/release/qubit-node"
IDS = range(4)


def api(i, path):
    with urlopen(f"http://127.0.0.1:{36000+i}/v1/{path}", timeout=2) as response:
        return json.load(response)


def rehearse(work):
    def key(action, name, *extra):
        return sp.check_output([NODE, "key", action, "--key-file", name, *extra],
                               cwd=work, text=True).strip()

    genesis = ["network peer-key-rehearsal"]
    for i, name in enumerate(["liquidity", "treasury", "founder", "awards", "reserve"], 1):
        genesis.append(f"owner {name} " + f"{i:02x}" * 32)
    for i in IDS:
        key("generate", f"auth{i}")
        genesis.append("validator " + key("export-pubkey", f"auth{i}", "--id", str(i)))
    (work / "genesis").write_text("\n".join(genesis) + "\n")
    authority = key("inspect", "auth0")
    seat = None
    height = 0
    for peer in ["first", "replacement"]:
        key("generate", peer)
        target = key("inspect", peer)
        (work / "pins").write_text(f"{authority} {target}\n")
        nodes = []
        try:
            for i in IDS:
                seeds = ",".join(f"{j}@127.0.0.1:{33000+j}" for j in IDS if i != j)
                args = [NODE, "--id", str(i), "--data-dir", f"data{i}", "--genesis", "genesis",
                        "--key-file", f"auth{i}", "--peer-bindings", "pins",
                        "--listen", f"127.0.0.1:{33000+i}", "--bootstrap-peers", seeds,
                        "--min-block-seconds", "0"]
                if i == 0:
                    args.extend(["--peer-key-file", peer])
                    wrong = sp.run([*args[:-1], "auth1"], cwd=work, capture_output=True, timeout=10)
                    assert wrong.returncode and b"invalid key roles" in wrong.stdout + wrong.stderr
                with (work / f"log{i}").open("wb") as log:
                    nodes.append(sp.Popen(args, cwd=work, stdout=log, stderr=log))
            deadline = time.monotonic() + 90
            while time.monotonic() < deadline:
                if any(node.poll() is not None for node in nodes):
                    raise RuntimeError("node exited")
                try:
                    tip = min(api(i, "upgrades")["height"] for i in IDS)
                    if tip >= height + 3:
                        current = api(0, "status")["local_seat"]
                        assert current in IDS and (seat is None or current == seat)
                        seat = current
                        blocks = [api(i, f"blocks/{tip}") for i in IDS]
                        assert len({(b["hash"], b["state_root"]) for b in blocks}) == 1
                        if seat in blocks[0]["signer_seats"]:
                            assert target in (work / "log0").read_text()
                            print(f"PASS {peer} peer, seat {seat}, four matching roots at {tip}")
                            height = max(api(i, "upgrades")["height"] for i in IDS)
                            break
                except OSError:
                    pass
                time.sleep(.2)
            else:
                raise TimeoutError("no agreed signed block")
        except Exception:
            for log in work.glob("log*"):
                print(log.read_text()[-1000:])
            raise
        finally:
            for node in nodes:
                node.terminate()
            for node in nodes:
                node.wait(timeout=10)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        rehearse(Path(directory))
