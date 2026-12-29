"""Run python -B tests/torrent_transfer.py after building the debug queue driver.

Each test uses its own driver copy, queue, download folder and loopback peers.
No desktop app, public swarm, browser integration or system settings are used.
"""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time
import unittest

if __package__:
    from .test_queue import DRIVER
    from .torrent_fixture import BLOCK, torrent_fixture
else:
    from test_queue import DRIVER
    from torrent_fixture import BLOCK, torrent_fixture


class TorrentTransfers(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="rill-torrent-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.state = self.root / "state"
        self.folder = self.root / "downloads"
        self.folder.mkdir()
        # Leave Cargo free to replace the executable, even during a relaunch.
        self.exe = shutil.copyfile(DRIVER, self.root / "driver.exe")

    @contextmanager
    def driver(self):
        env = {**os.environ, "RILL_DATA_DIR": str(self.state), "RILL_TORRENT_NO_DHT": "1",
               "NO_PROXY": "*", "APPDATA": str(self.root), "LOCALAPPDATA": str(self.root),
               "TEMP": str(self.root), "TMP": str(self.root)}
        with subprocess.Popen([self.exe, self.state], cwd=self.root, env=env, encoding="utf-8",
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              creationflags=subprocess.CREATE_NO_WINDOW) as proc:
            self.proc = proc
            # Bound a stalled JSON read, targeting only the child this test created.
            watchdog = threading.Timer(60, proc.kill)
            watchdog.start()
            try:
                yield
            finally:
                try:
                    if proc.poll() is None:
                        self.call("shutdown")
                    self.assertEqual(proc.wait(timeout=8), 0)
                finally:
                    watchdog.cancel()
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)

    def command(self, cmd, **args):
        print(json.dumps({"cmd": cmd, **args}), file=self.proc.stdin, flush=True)
        line = self.proc.stdout.readline()
        self.assertTrue(line, f"Driver exited or stalled during {cmd}")
        return json.loads(line)

    def call(self, cmd, **args):
        reply = self.command(cmd, **args)
        self.assertTrue(reply["ok"], f"{cmd} failed: {reply.get('error')}")
        return reply["value"]

    def settings(self, **options):
        snapshot = self.call("snapshot")
        self.assertIsNone(snapshot["warning"])
        settings = {**snapshot["settings"], "folder": str(self.folder), "retries": 0, **options}
        self.call("settings", settings=settings)
        self.assertEqual(self.call("snapshot")["settings"], settings)
        return settings

    def add(self, swarm):
        job_id, = self.call("add", input={"urls": swarm.magnet, "folder": str(self.folder)})
        return job_id

    def wait(self, job_id, status, condition=lambda job: True):
        deadline = time.monotonic() + 20
        while True:
            job = self.call("target", id=job_id)
            if job["status"] == status and condition(job):
                return job
            if job["status"] in ("completed", "failed") or time.monotonic() >= deadline:
                self.fail(f"Expected {status}, got {job['status']} with {job['done']} bytes, "
                          f"{job['torrent']} and error {job['error']!r}")
            time.sleep(0.04)

    def check_queue(self, swarm):
        for name in ("queue.json", "queue.json.bak"):
            raw = (self.state / name).read_text(encoding="utf-8")
            self.assertIsInstance(json.loads(raw)["jobs"], str)
            for text in ("magnet:", swarm.info_hash, swarm.tracker, swarm.name):
                self.assertNotIn(text, raw)

    def completed(self, job_id, swarm):
        job = self.wait(job_id, "completed")
        self.assertIsNone(job["error"])
        self.assertEqual((job["done"], job["total"]), (swarm.size, swarm.size))
        self.assertEqual(Path(job["folder"]), self.folder)
        info = job["torrent"]
        self.assertEqual(info["hash"], swarm.info_hash)
        self.assertEqual(info["files"], len(swarm.files))
        self.assertEqual(info["multi"], len(swarm.files) > 1)
        self.assertTrue(info["private"])
        self.assertFalse(info["from_file"])
        self.assertEqual(info["up_speed"], 0)
        self.assertTrue(swarm.announces)
        self.assertGreater(swarm.metadata_requests, 0)
        self.assertFalse(swarm.errors, swarm.errors)
        self.assertFalse((self.folder / (".rill-" + job_id.replace("-", ""))).exists())
        return job

    def test_default_refuses_upload_and_preserves_existing_file(self):
        with torrent_fixture(size=2 * 1024 * 1024 + 13, request_upload=True) as swarm:
            original = self.folder / swarm.name
            original.write_bytes(b"existing download")
            with self.driver():
                defaults = self.settings()
                self.assertFalse(defaults["torrent_upload"])
                self.assertEqual(defaults["torrent_limit"], 256 * 1024)
                job = self.completed(self.add(swarm), swarm)
                self.assertNotEqual(job["name"], swarm.name)
                self.assertEqual(original.read_bytes(), b"existing download")
                self.assertEqual((self.folder / job["name"]).read_bytes(), swarm.data)
                self.assertGreater(swarm.upload_requests, 0, "No peer tried to request a block")
                self.assertEqual((swarm.uploaded, job["torrent"]["uploaded"]), (0, 0))
            self.check_queue(swarm)

    def test_bundle_pause_relaunch_and_resume(self):
        with torrent_fixture(multi=True, delay=0.015) as swarm:
            with self.driver():
                self.settings()
                job_id = self.add(swarm)
                self.wait(job_id, "downloading", lambda job: job["done"] >= swarm.size // 4)
                self.assertEqual(self.call("action", action="pause", ids=[job_id]), 1)
                paused = self.wait(job_id, "paused")
                self.assertTrue(0 < paused["done"] < swarm.size)
                self.assertTrue(paused["resumable"])
                self.assertFalse((self.folder / swarm.name).exists())
            self.check_queue(swarm)
            before = len(swarm.requests)
            metadata = swarm.metadata_requests
            swarm.delay = 0.002
            with self.driver():
                restored, = self.call("snapshot")["jobs"]
                self.assertEqual((restored["id"], restored["status"], restored["done"]),
                                 (job_id, "paused", paused["done"]))
                self.assertEqual(restored["torrent"]["hash"], swarm.info_hash)
                duplicate = self.command("add", input={"urls": swarm.magnet})
                self.assertFalse(duplicate["ok"], "Duplicate magnet started a second job")
                self.assertEqual(self.call("action", action="resume", ids=[job_id]), 1)
                job = self.completed(job_id, swarm)
                self.assertEqual(job["name"], swarm.name)
                swarm.assert_files(self.folder)
                self.assertEqual(swarm.metadata_requests, metadata, "Cached metadata was discarded")
                # Count distinct requested pieces so a duplicate request cannot hide reuse.
                fetched = {index for index, _, _ in swarm.requests[before:]}
                self.assertTrue(fetched)
                reused = swarm.size - sum(len(swarm.piece(index)) for index in fetched)
                self.assertGreaterEqual(reused, paused["done"] - BLOCK, "Verified pieces were downloaded again")
            self.check_queue(swarm)

    def test_existing_bundle_is_never_merged_or_replaced(self):
        with torrent_fixture(multi=True, size=12 * BLOCK + 37, delay=0) as swarm:
            existing = self.folder / swarm.name
            existing.mkdir()
            original = existing / "first.bin"
            original.write_bytes(b"keep the original collection")
            with self.driver():
                self.settings()
                job = self.completed(self.add(swarm), swarm)
                output = self.folder / job["name"]
                self.assertNotEqual(output, existing)
                self.assertEqual(list(existing.iterdir()), [original])
                self.assertEqual(original.read_bytes(), b"keep the original collection")
                for name, data in swarm.files.items():
                    file = output / Path(name).relative_to(swarm.name)
                    self.assertEqual(file.read_bytes(), data)
            self.check_queue(swarm)

    def test_enable_upload_change_limit_then_disable_while_downloading(self):
        with torrent_fixture(request_upload=True, upload_blocks=8, delay=0.035) as swarm:
            with self.driver():
                settings = self.settings(torrent_upload=True, torrent_limit=BLOCK)
                bad = self.command("settings", settings={**settings, "torrent_limit": BLOCK - 1})
                self.assertFalse(bad["ok"])
                self.assertEqual(self.call("snapshot")["settings"], settings)
                job_id = self.add(swarm)
                # The bucket may send its first block immediately. The next two
                # blocks need two seconds at 16 KiB/s, with margin for clock jitter.
                self.wait(job_id, "downloading", lambda job: len(swarm.upload_times) >= 3)
                paced = swarm.upload_times[2] - swarm.upload_times[0]
                self.assertGreaterEqual(paced, 1.6, "The peer received data faster than the cap")
                self.settings(torrent_limit=0)
                shared = self.wait(job_id, "downloading", lambda job:
                                   swarm.uploaded >= 8 * BLOCK and job["torrent"]["uploaded"] >= 8 * BLOCK)
                # A fourth request may already be queued against the old bucket.
                # Four more blocks should now take much less than four seconds.
                uncapped = swarm.upload_times[7] - swarm.upload_times[3]
                self.assertLess(uncapped, 2.5, "Removing the upload cap did not take effect live")

                requests, uploaded = swarm.upload_requests, swarm.uploaded
                self.settings(torrent_upload=False)
                # Changing permission closes the original peers. The new connection
                # must receive a request and refuse it while downloading continues.
                self.wait(job_id, "downloading", lambda job: swarm.upload_requests > requests)
                swarm.delay = 0.002
                job = self.completed(job_id, swarm)
                self.assertEqual(swarm.uploaded, uploaded)
                self.assertGreaterEqual(job["torrent"]["uploaded"], shared["torrent"]["uploaded"])
                self.assertFalse(self.call("snapshot")["settings"]["torrent_upload"])
                swarm.assert_files(self.folder)
            self.check_queue(swarm)


if __name__ == "__main__":
    unittest.main(verbosity=2)
