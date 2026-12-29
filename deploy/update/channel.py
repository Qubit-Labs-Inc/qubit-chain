"""Build a public static directory from independently signed files, then probe HTTPS."""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile

import updater as u

ARCHIVE = "qubit-testnet-1-linux-x86_64.tar.gz"


def build(tool, public, archive, signature, sequence, feed, out):
    # No recursive uploads. The offline workspace may contain signing secrets.
    if out.exists() or sequence < 1 or archive.stat().st_size > u.LIMIT:
        raise ValueError("use a new destination and a valid bundle")
    with tempfile.TemporaryDirectory(dir=out.parent) as directory:
        stage = Path(directory)
        (stage / ARCHIVE).write_bytes(archive.read_bytes())
        (stage / "release.pub").write_bytes(public.read_bytes())
        (stage / "bootstrap.sig").write_bytes(signature.read_bytes())
        subprocess.run([tool, "verify-bundle", stage / "release.pub", stage / "bootstrap.sig",
                        stage / ARCHIVE, str(sequence)], check=True)
        (stage / "sequence.txt").write_text(f"{sequence}\n")
        if feed:
            for entry in feed.glob("*.signed"):
                if not re.fullmatch("[0-9a-f]{64}\\.signed", entry.name):
                    raise ValueError("invalid channel entry")
                envelope = entry.read_bytes()
                m = u.verify(envelope, entry.stem, 0, tool=tool, public=stage / "release.pub")
                if m["sequence"] > sequence:
                    raise ValueError("feed is newer than the bootstrap")
                binary = (feed / m["sha256"]).read_bytes()
                if len(binary) != m["size"] or u.digest(binary) != m["sha256"]:
                    raise ValueError("artifact mismatch")
                (stage / m["sha256"]).write_bytes(binary)
                (stage / entry.name).write_bytes(envelope)
        (stage / "404.html").write_text("No such release.\n")
        (stage / "_headers").write_text("/*\n  Cache-Control: no-store\n  X-Content-Type-Options: nosniff\n")
        stage.rename(out)


def probe(out, url):
    # Check what subscribers actually receive, including the no-update path.
    for path in sorted(out.iterdir()):
        if path.name in ("404.html", "_headers"):
            continue
        expected = path.read_bytes()
        if u.fetch(path.name, len(expected), channel=url) != expected:
            raise ValueError("download mismatch: " + path.name)
    if u.fetch("0" * 64 + ".signed", 8192, optional=True, channel=url) is not None:
        raise ValueError("missing entries must return HTTP 404")
    print("Verified HTTPS downloads and missing-entry response")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    pack = commands.add_parser("stage")
    for field in ("tool", "public", "archive", "signature", "out", "feed"):
        pack.add_argument("--" + field, type=Path, required=field != "feed")
    pack.add_argument("--sequence", type=int, required=True)
    check = commands.add_parser("probe")
    check.add_argument("--out", type=Path, required=True)
    check.add_argument("--url", required=True)
    args = vars(parser.parse_args())
    action = args.pop("command")
    (build if action == "stage" else probe)(**args)
