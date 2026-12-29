"""Create a channel entry offline. No network or validator credentials."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import time

from updater import CHAIN, LIMIT, TARGET, digest


def publish(tool, seed, prior, binary, sequence, expires, out):
    old, data = digest(prior.read_bytes()), binary.read_bytes()
    if not 0 < len(data) <= LIMIT or digest(data) == old or sequence < 1 or expires <= time.time():
        raise ValueError("bad release parameters")
    manifest = dict(format="qubit-update/1", chain=CHAIN, target=TARGET,
                    sequence=sequence, expires=expires, sha256=digest(data), size=len(data))
    manifest["from"] = old
    raw = json.dumps(manifest, sort_keys=True).encode()
    with tempfile.TemporaryDirectory() as tmp:
        sig = Path(tmp) / "signature"
        subprocess.run([tool, "sign", seed, sig], input=raw, check=True)
        out.mkdir(exist_ok=True)
        (out / digest(data)).write_bytes(data)
        with (out / (old + ".signed")).open("xb") as f:
            f.write(sig.read_bytes() + raw)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("tool", "seed", "prior", "binary", "out"):
        parser.add_argument("--" + field, type=Path, required=True)
    for field in ("sequence", "expires"):
        parser.add_argument("--" + field, type=int, required=True)
    publish(**vars(parser.parse_args()))
