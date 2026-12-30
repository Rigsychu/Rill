"""Loopback Fusion tests. Build the debug driver and run python -B tests/fusion_transfer.py."""

import hashlib
import json
import time
import unittest

if __package__:
    from . import torrent_transfer
    from .fixture import fixture
    from .torrent_fixture import torrent_fixture
else:
    import torrent_transfer
    from fixture import fixture
    from torrent_fixture import torrent_fixture


BLOCK = 64 * 1024


def digest(data):
    return hashlib.sha256(data).hexdigest()


class FusionTransfers(unittest.TestCase):
    # Use the same isolated driver and DHT-off environment as the torrent suite.
    setUp = torrent_transfer.TorrentTransfers.setUp
    driver = torrent_transfer.TorrentTransfers.driver
    command = torrent_transfer.TorrentTransfers.command
    call = torrent_transfer.TorrentTransfers.call
    settings = torrent_transfer.TorrentTransfers.settings

    def wait(self, job_id, status, min_bytes=0):
        until = time.monotonic() + 20
        while True:
            job = self.call("target", id=job_id)
            if job["status"] == status and job["done"] >= min_bytes:
                return job
            if job["status"] in ("completed", "failed") or time.monotonic() >= until:
                self.fail(f"Expected {status}, got {job['status']} at {job['done']} bytes: {job['error']}")
            time.sleep(.025)

    def add(self, server, data, mirrors=False, paused=False, checksum=None, **plan):
        path = self.root / "trusted.rillmap"
        path.write_text(json.dumps({
            "version": 1, "block_size": BLOCK, "size": len(data),
            "sha256": checksum or digest(data), "blocks": [
                digest(data[i:i + BLOCK]) for i in range(0, len(data), BLOCK)
            ],
        }), encoding="utf-8")
        job, = self.call("add", input={
            "urls": server.base_url + "/file.bin",
            "paused": paused,
            "mirrors": [server.base_url + "/mirror.bin"] if mirrors else [],
            "fusion": {"map": str(path), **plan},
        })
        return job

    def source(self, server, data, delay=0, bad=False):
        seen = []

        def serve(handler):
            start, last = map(int, handler.headers["Range"].removeprefix("bytes=").split("-"))
            seen.append((handler.path, start, last))
            time.sleep(delay.get(start, 0) if isinstance(delay, dict) else delay)
            chunk = data[start:last + 1]
            if bad and handler.path == "/file.bin":
                chunk = bytes(b ^ 1 for b in chunk)
            try:
                handler._headers(206, {
                    "Content-Length": len(chunk),
                    "Content-Range": f"bytes {start}-{last}/{len(data)}",
                })
                handler.wfile.write(chunk)
            except OSError:
                pass  # A completed peer, pause or shutdown can cancel this range.
            return True

        server.before_request = serve
        return seen

    def test_repair_downloads_only_the_corrupt_block_and_preserves_original(self):
        data = hashlib.shake_256(b"fusion-test").digest(7 * BLOCK + 23)
        damaged = data[:BLOCK] + bytes(BLOCK) + data[2 * BLOCK:]
        with fixture() as server, self.driver():
            self.settings()
            old = self.folder / "file.bin"
            old.write_bytes(damaged)
            seen = self.source(server, data)
            job = self.wait(self.add(server, data, reuse=str(old)), "completed")
            self.assertEqual(seen, [("/file.bin", BLOCK, 2 * BLOCK - 1)])
            self.assertEqual(old.read_bytes(), damaged)
            self.assertEqual((self.folder / job["name"]).read_bytes(), data)
            self.assertEqual(job["sha256"], digest(data))
            self.assertEqual(job["fusion"]["reused"], len(data) - BLOCK)

    def test_corrupt_ranges_are_recovered_from_another_source(self):
        data = hashlib.shake_256(b"fusion-test").digest(17 * BLOCK + 9)
        with fixture() as server, self.driver():
            self.settings()
            seen = self.source(server, data, bad=True)
            job = self.wait(self.add(server, data, mirrors=True), "completed")
            self.assertEqual({name for name, *_ in seen}, {"/file.bin", "/mirror.bin"})
            self.assertEqual((self.folder / job["name"]).read_bytes(), data)
            self.assertEqual(job["matched_mirrors"], 1)

    def test_inconsistent_full_checksum_never_publishes(self):
        data = hashlib.shake_256(b"fusion-test").digest(3 * BLOCK)
        with fixture() as server, self.driver():
            self.settings()
            self.source(server, data)
            job = self.wait(self.add(server, data, checksum="0" * 64), "failed")
            self.assertFalse((self.folder / "file.bin").exists())
            self.assertEqual(job["sha256"], digest(data))

    def test_capped_transfers_do_not_contact_peers(self):
        with torrent_fixture(private=False, size=6 * BLOCK) as swarm, fixture() as server, self.driver():
            self.settings(limit=512 * 1024)
            torrent = swarm.write_torrent(self.root)
            self.source(server, swarm.data)
            job = self.wait(self.add(server, swarm.data, torrent=str(torrent)), "completed")
            self.assertEqual(swarm.announces, [])
            self.assertEqual(job["fusion"]["peers"], 0)
            self.assertEqual((self.folder / job["name"]).read_bytes(), swarm.data)

    def test_tracker_swap_between_queue_and_start_is_rejected(self):
        with torrent_fixture(private=False, size=6 * BLOCK) as swarm, fixture() as server, self.driver():
            self.settings()
            torrent = swarm.write_torrent(self.root)
            seen = self.source(server, swarm.data)
            job_id = self.add(server, swarm.data, torrent=str(torrent), paused=True)
            self.wait(job_id, "paused")
            torrent.write_bytes(torrent.read_bytes().replace(b"/announce", b"/otherurl"))
            self.call("action", action="resume", ids=[job_id])
            job = self.wait(job_id, "failed")
            self.assertIn("torrent changed", job["error"])
            self.assertEqual(seen, [])
            self.assertEqual(swarm.announces, [])

    def test_pause_restart_and_repair_modified_partial(self):
        data = hashlib.shake_256(b"fusion-test").digest(48 * BLOCK)
        with fixture() as server:
            self.source(server, data, delay=.05)
            with self.driver():
                self.settings()
                job_id = self.add(server, data)
                self.wait(job_id, "downloading", 2 * BLOCK)
                self.call("action", action="pause", ids=[job_id])
                saved = self.wait(job_id, "paused")
                self.assertGreaterEqual(saved["done"], 2 * BLOCK)
            partial = self.folder / (".rill-" + job_id.replace("-", "")) / "fusion.part"
            saved_bytes = partial.read_bytes()
            intact = {i for i in range(0, len(saved_bytes), BLOCK)
                      if saved_bytes[i:i + BLOCK] == data[i:i + BLOCK]}
            first = min(intact)
            intact.remove(first)
            with partial.open("r+b") as f:
                f.seek(first)
                f.write(bytes(BLOCK))
            seen = self.source(server, data)
            with self.driver():
                self.call("action", action="resume", ids=[job_id])
                job = self.wait(job_id, "completed")
                self.assertEqual((self.folder / job["name"]).read_bytes(), data)
                starts = {start for _, start, _ in seen}
                self.assertIn(first, starts)
                self.assertTrue(intact.isdisjoint(starts))

    def test_http_and_peer_blocks_combine_without_uploading(self):
        with torrent_fixture(private=False, delay=.002, size=18 * BLOCK, request_upload=True) as swarm, \
                fixture() as server, self.driver():
            self.settings()
            torrent = swarm.write_torrent(self.root)
            delays = {i * BLOCK: 5. for i in range(1, 18)}
            seen = self.source(server, swarm.data, delay=delays)
            job = self.wait(self.add(server, swarm.data, torrent=str(torrent)), "completed")
            self.assertTrue(seen)
            self.assertGreater(swarm.sent, 0)
            self.assertGreater(job["fusion"]["peers"], 0)
            self.assertLess(job["fusion"]["peers"], swarm.size)
            self.assertEqual(swarm.uploaded, 0)
            self.assertEqual((self.folder / job["name"]).read_bytes(), swarm.data)


if __name__ == "__main__":
    unittest.main(verbosity=2)
