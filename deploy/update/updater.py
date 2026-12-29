"""Opt-in Linux testnet updates. Invoke via the supplied systemd timer."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

ROOT = Path("/opt/qubit")
BIN = ROOT / "bin"
NODE = BIN / "qubit-node"
CONFIG = Path("/etc/qubit-update")
CHAIN = "af0b09beebb1567bc33bc6880b0dbb0f8a5950c063e7303d51e68ddda08d2fdc"
TARGET = "linux-x86_64-gnu"
LIMIT = 64 * 1024 * 1024
SIG = 3309


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def get(conn, path, limit, optional=False):
    try:
        conn.request("GET", path, headers={"Accept-Encoding": "identity"})
        response = conn.getresponse()
        if optional and response.status == 404:
            return None
        require(response.status == 200, f"HTTP {response.status}")
        body = response.read(limit + 1)
        require(0 < len(body) <= limit, "bad response size")
        return body
    finally:
        conn.close()


def fetch(name, limit, optional=False, *, channel=None):
    url = urlsplit(channel if channel is not None else (CONFIG / "channel").read_text().strip())
    require(url.scheme == "https" and url.hostname and not
            (url.username or url.password or url.query or url.fragment), "invalid HTTPS channel")
    conn = http.client.HTTPSConnection(url.hostname, url.port, timeout=15)
    return get(conn, url.path.rstrip("/") + "/" + name, limit, optional)


def verify(envelope, old, sequence, *, tool=None, public=None):
    require(SIG < len(envelope) <= SIG + 8192, "invalid envelope")
    raw = envelope[SIG:]
    with tempfile.TemporaryDirectory() as tmp:
        sig = Path(tmp) / "signature"
        sig.write_bytes(envelope[:SIG])
        subprocess.run([tool or ROOT / "qubit-release", "verify", public or CONFIG / "release.pub", sig],
                       input=raw, check=True, timeout=10)
    m = json.loads(raw)
    require(m["format"] == "qubit-update/1" and m["target"] == TARGET
            and m["chain"] == CHAIN and m["from"] == old, "wrong release")
    require(type(m["sequence"]) is int and m["sequence"] > sequence, "replay")
    require(re.fullmatch("[0-9a-f]{64}", m["sha256"]) and m["sha256"] != old,
            "invalid artifact")
    require(type(m["size"]) is int and 0 < m["size"] <= LIMIT, "invalid size")
    require(type(m["expires"]) is int and time.time() < m["expires"], "expired")
    return m


def api(path):
    return json.loads(get(http.client.HTTPConnection("127.0.0.1", 12400, timeout=5),
                          "/v1/" + path, 4 * 1024 * 1024))


def healthy():
    health = get(http.client.HTTPConnection("127.0.0.1", 11400, timeout=5), "/healthz", 128)
    require(health.strip() == b"ok HEALTHY", "node unhealthy")
    status = api("status")
    require(status["chain_id"] == CHAIN, "wrong chain")
    return status


def window(status, count):
    # Absolute slots keep rotating even with more seats than slots in an epoch.
    height, seat = status["height"], status["local_seat"]
    if seat is None:
        return True
    phase = height % status["epoch_blocks"]
    return (12 <= phase < status["epoch_blocks"] - 40 and
            (height // 32) % count == seat and height % 32 < 12)


def eligible(status):
    upgrades = api("upgrades")
    if upgrades["upgrade_required"] is not False or upgrades["scheduled"] is not None:
        return False
    seat, height = status["local_seat"], status["height"]
    if seat is None:
        return True
    powers = {v["seat"]: int(v["voting_power"]) for v in api("validators")["validators"]
              if v["seat"] is not None}
    if seat not in powers or not window(status, len(powers)):
        return False
    if (sum(powers.values()) != int(upgrades["total_power"]) or
            sum(powers.values()) - powers[seat] < int(upgrades["required_power"])):
        return False
    # A certificate can omit late votes. Require evidence for every seat
    # over several recent blocks before taking another validator offline.
    seen = set()
    for h in range(height, height - 8, -1):
        seen.update(api(f"blocks/{h}")["signer_seats"])
        if seen == powers.keys():
            return True
    return False


def atomic(path, data, mode=0o644):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        try:
            f.write(data)
            os.fchmod(f.fileno(), mode)
            f.flush()
            os.fsync(f.fileno())
            os.replace(f.name, path)
            fd = os.open(path.parent, os.O_DIRECTORY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        finally:
            Path(f.name).unlink(missing_ok=True)


def running(unit):
    pid = int(subprocess.check_output(["systemctl", "show", "-p", "MainPID", "--value", unit],
                                      timeout=5))
    return pid > 1 and NODE.samefile(f"/proc/{pid}/exe")


def restart(unit):
    subprocess.run(["systemctl", "restart", unit], check=True, timeout=60)


def recovered(unit, before):
    for _ in range(30):
        time.sleep(3)
        try:
            status = healthy()
            if (status["height"] >= before["height"] + 3 and running(unit)
                    and status["local_seat"] == before["local_seat"]):
                if before["local_seat"] is None:
                    return True
                for h in range(status["height"], max(before["height"] + 1, status["height"] - 5), -1):
                    if before["local_seat"] in api(f"blocks/{h}")["signer_seats"]:
                        return True
        except (OSError, RuntimeError, http.client.HTTPException):
            continue
    return False


def update(unit):
    require(unit in ("qubit.service", "qubit-node.service"), "unknown service")
    state = BIN / "installed.json"
    pending = BIN / "pending.json"
    require(not pending.exists(), "unfinished update, operator review required")
    current = json.loads(state.read_bytes())
    old = digest(NODE.read_bytes())
    require(old == current["sha256"] and running(unit), "unexpected active executable")
    envelope = fetch(old + ".signed", SIG + 8192, optional=True)
    if envelope is None:
        return
    m = verify(envelope, old, current["sequence"])
    first = healthy()
    if not eligible(first):
        print("Deferred until a healthy restart slot")
        return
    data = fetch(m["sha256"], m["size"])
    require(len(data) == m["size"] and digest(data) == m["sha256"], "corrupt binary")
    # A stale healthy response must not authorize a restart.
    time.sleep(8)
    last = healthy()
    if not (first["height"] < last["height"] and first["local_seat"] == last["local_seat"]
            and first["height"] // 32 == last["height"] // 32 and eligible(last)):
        print("Deferred, rechecking on the next poll")
        return
    require((CONFIG / "enabled").is_file() and time.time() < m["expires"] and running(unit) and digest(NODE.read_bytes()) == old,
            "preflight changed")
    receipt = json.dumps(m).encode()
    atomic(BIN / "previous", NODE.read_bytes(), 0o600)
    # Never automatically downgrade after a possible migration or roll back
    # a signing journal. Any interruption past here latches off retries.
    atomic(pending, receipt)
    atomic(NODE, data, 0o755)
    restart(unit)
    require(recovered(unit, last), "check service, journal and chain before recovery")
    atomic(state, receipt)
    pending.unlink()
    print("Installed and verified", m["sha256"])


if __name__ == "__main__":
    import fcntl  # Only the Linux service takes a lock. Offline publishing is portable.
    require(platform.machine() == "x86_64", "unsupported architecture")
    with (BIN / "update.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        update((CONFIG / "service").read_text().strip())
