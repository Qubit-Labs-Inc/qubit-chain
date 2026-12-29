"""Integration tests use disposable release keys, a fake channel and service."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch

import updater as u
from publish import publish


class UpdateTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.root = root
        (root / "enabled").touch()
        tool = root / "qubit-release"
        shutil.copy(os.environ.get("QUBIT_RELEASE", "target/release/qubit-release"), tool)
        seed = root / "private"
        subprocess.run([tool, "keygen", seed, root / "release.pub"], check=True)
        node = root / "qubit-node"
        node.write_bytes(b"old")
        (root / "installed.json").write_text(json.dumps(dict(sha256=u.digest(b"old"), sequence=1)))
        new = root / "candidate"
        new.write_bytes(b"new")
        self.out = root / "feed"
        publish(tool, seed, node, new, 2, int(time.time()) + 3600, self.out)
        self.env = self.out / (u.digest(b"old") + ".signed")
        self.restart = self.enter(patch.object(u, "restart"))
        self.enter(patch.multiple(u, ROOT=root, CONFIG=root, BIN=root, NODE=node,
                                  running=lambda _: True, api=self.api,
                                  fetch=lambda name, *_args, **_kwargs: (self.out / name).read_bytes()))
        self.enter(patch.object(u.time, "sleep"))
        self.status = dict(height=160, local_seat=0, epoch_blocks=1000)
        self.enter(patch.object(u, "healthy", side_effect=[
            self.status, dict(self.status, height=162), dict(self.status, height=167)]))
        self.signers = [0, 1, 2, 3, 4]
        self.power = [250, 250, 250, 250, 100]
        self.scheduled = None

    def enter(self, mock):
        self.addCleanup(mock.stop)
        return mock.start()

    def api(self, path):
        if path == "validators":
            return {"validators": [dict(seat=i, voting_power=str(p)) for i, p in enumerate(self.power)]}
        if path == "upgrades":
            return dict(upgrade_required=False, scheduled=self.scheduled,
                        total_power=str(sum(self.power)), required_power=str(sum(self.power)*2//3+1))
        return dict(signer_seats=self.signers)

    def test_install(self):
        u.update("qubit.service")
        self.restart.assert_called_once_with("qubit.service")
        self.assertEqual(u.NODE.read_bytes(), b"new")
        self.assertEqual((self.root / "previous").read_bytes(), b"old")
        self.assertFalse((self.root / "pending.json").exists())
        self.assertEqual(json.loads((self.root / "installed.json").read_bytes())["sequence"], 2)

    def test_bad_signature(self):
        self.env.write_bytes(self.env.read_bytes()[:-1] + b"!")
        with self.assertRaises(subprocess.CalledProcessError):
            u.update("qubit.service")
        self.restart.assert_not_called()

    def test_corruption(self):
        (self.out / u.digest(b"new")).write_bytes(b"bad")
        with self.assertRaisesRegex(RuntimeError, "corrupt"):
            u.update("qubit.service")
        self.assertEqual(u.NODE.read_bytes(), b"old")
        self.restart.assert_not_called()

    def test_wrong_base_replay_expiry(self):
        env = self.env.read_bytes()
        with self.assertRaisesRegex(RuntimeError, "wrong release"):
            u.verify(env, u.digest(b"another"), 1)
        with self.assertRaisesRegex(RuntimeError, "replay"):
            u.verify(env, u.digest(b"old"), 2)
        with patch.object(u.time, "time", return_value=time.time()+7200):
            with self.assertRaisesRegex(RuntimeError, "expired"):
                u.verify(env, u.digest(b"old"), 1)

    def test_slots(self):
        for height in range(1000):
            self.assertLessEqual(sum(u.window(dict(self.status, height=height, local_seat=i), 5)
                                     for i in range(5)), 1)
        self.assertFalse(u.eligible(dict(self.status, local_seat=2)))
        self.assertFalse(u.eligible(dict(self.status, height=999)))
        self.scheduled = "pending"
        self.assertFalse(u.eligible(self.status))

    def test_missing_seat_and_insufficient_remaining_power(self):
        self.signers.pop()
        self.assertFalse(u.eligible(self.status))
        self.power = [1, 1, 1]
        self.signers = [0, 1, 2]
        self.assertFalse(u.eligible(self.status))

    def test_pause_or_stalled_height_blocks_replacement(self):
        (self.root / "enabled").unlink()
        with self.assertRaisesRegex(RuntimeError, "preflight"):
            u.update("qubit.service")
        (self.root / "enabled").touch()
        with patch.object(u, "healthy", return_value=self.status):
            u.update("qubit.service")
        self.restart.assert_not_called()
        self.assertEqual(u.NODE.read_bytes(), b"old")

    def test_progress_without_local_signature_is_not_recovery(self):
        self.signers.remove(0)
        with patch.object(u, "healthy", return_value=dict(self.status, height=172)):
            self.assertFalse(u.recovered("qubit.service", self.status))

    def test_failed_recovery_latches(self):
        with patch.object(u, "recovered", return_value=False):
            with self.assertRaisesRegex(RuntimeError, "check service"):
                u.update("qubit.service")
        with self.assertRaisesRegex(RuntimeError, "unfinished"):
            u.update("qubit.service")
        self.restart.assert_called_once()


if __name__ == "__main__":
    unittest.main()
