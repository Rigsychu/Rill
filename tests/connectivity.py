"""Exercise the real queue with a simulated Windows connectivity hint and a loopback proxy."""

import os
import time
import unittest
from urllib.parse import parse_qs, urlsplit

if __package__:
    from . import test_queue as queue
    from .torrent_fixture import torrent_fixture
else:
    import test_queue as queue
    from torrent_fixture import torrent_fixture


class Connectivity(queue.QueueTests):
    def start(self, trackers=""):
        self.network = self.state.parent / "network"
        if not self.network.exists():
            self.set_network("offline")
        # Public-looking HTTP names exercise the production scheduler. All of
        # them are reserved names served by the test's own local HTTP fixture.
        super().start(
            RILL_TEST_NETWORK_FILE=str(self.network),
            RILL_TORRENT_NO_DHT="1",
            RILL_TEST_MAGNET_TIMEOUT_MS="1650",
            RILL_TEST_PUBLIC_TRACKERS=trackers,
            RILL_TEST_TRACKER_GRACE_MS="200",
            HTTP_PROXY=self.origin.base_url,
            NO_PROXY="localhost,127.0.0.1",
        )

    def set_network(self, state):
        new = self.network.with_suffix(".tmp")
        new.write_bytes(state.encode("ascii"))
        os.replace(new, self.network)

    def test_offline_magnet_yields_to_a_local_tracker_that_recovers(self):
        self.configure(concurrent=1, retries=1)
        link = "magnet:?xt=urn:btih:" + "1" * 40 + "&tr=https://tracker.example.invalid/announce"
        remote, = self.call("add", input={"urls": link})
        waiting = self.call("target", id=remote)
        self.assertEqual((waiting["status"], waiting["note"]), ("queued", "Waiting for network"))
        self.action("prioritize", remote)
        with torrent_fixture(size=196713, delay=0.002) as swarm:
            # First announce has no peers. Only a fresh session can obtain
            # the metadata once the tracker starts returning the test seed.
            peers, swarm.peers = swarm.peers, b""
            local, = self.call("add", input={"urls": swarm.magnet})
            self.wait_job(local, "connecting")
            self.assertEqual(self.wait_job(local, "queued")["note"], "Waiting to retry")
            self.assertTrue(swarm.announces)
            swarm.peers = peers
            self.assertEqual(self.call("notifications"), [])
            self.wait_job(local, "completed")
            swarm.assert_files(self.folder)
            self.assertGreaterEqual(len(swarm.announces), 2)
        self.assertEqual(self.call("snapshot")["focus"], remote)
        self.action("pause", remote)
        self.assertIsNone(self.call("snapshot")["focus"])
        self.assertFalse(self.origin.requests)

    def test_public_magnet_finds_a_seed_on_a_backup_tracker(self):
        self.stop()
        with torrent_fixture(size=12345, private=False) as empty, torrent_fixture(size=12345, private=False) as seed:
            empty.peers = b""
            self.start(f"{empty.tracker},{seed.tracker}")
            self.configure(retries=0)
            job, = self.call("add", input={"urls": empty.magnet})
            self.wait_job(job, "connecting")
            self.assertFalse(seed.announces)
            result = self.wait_job(job, "completed")
            self.assertTrue(empty.announces and seed.announces)
            self.assertEqual(parse_qs(urlsplit(result["url"]).query)["tr"], [empty.tracker])
            seed.assert_files(self.folder)

    def test_unknown_tracker_needs_approval_for_public_search(self):
        self.stop()
        with torrent_fixture(size=12345, private=False) as empty, torrent_fixture(size=12345, private=False) as seed:
            empty.peers = b""
            self.start(seed.tracker)
            self.configure(retries=0)
            job, = self.call("add", input={"urls": empty.magnet})
            self.wait_job(job, "failed")
            self.assertTrue(empty.announces)
            self.assertFalse(seed.announces)
            self.assertEqual(self.action("retry_public", job), 1)
            self.wait_job(job, "completed")
            seed.assert_files(self.folder)
            self.assertEqual(self.action("retry_public", job), 0)

    def test_private_metadata_from_backup_never_starts_a_transfer(self):
        self.stop()
        with torrent_fixture(size=12345) as empty, torrent_fixture(size=12345) as seed:
            empty.peers = b""
            self.start(f"{empty.tracker},{seed.tracker}")
            self.configure(retries=0)
            job, = self.call("add", input={"urls": empty.magnet})
            result = self.wait_job(job, "failed")
            self.assertIn("private", result["error"])
            self.assertTrue(result["torrent"]["private"])
            self.assertEqual(self.action("retry_public", job), 0)
            self.assertTrue(seed.metadata_requests)
            self.assertEqual(seed.sent, 0)

    def test_magnet_retries_are_bounded_and_release_the_queue_slot(self):
        self.configure(concurrent=1, retries=1)
        with torrent_fixture(size=12345) as swarm:
            swarm.peers = b""
            job, = self.call("add", input={"urls": swarm.magnet})
            self.wait_job(job, "connecting")
            other, = self.add("/range/lan.bin?size=123")
            self.completed(other, 123)
            self.assertEqual(self.call("target", id=job)["note"], "Waiting to retry")
            failed = self.wait_job(job, "failed")
            self.assertNotIn(swarm.tracker, failed["error"])
            self.assertEqual(failed["done"], 0)
            self.assertEqual(self.call("notifications"), [
                {"completed": 1, "failed": 0}, {"completed": 0, "failed": 1}
            ])

    def test_queue_returns_in_order_with_zero_retries_and_no_external_probe(self):
        self.configure(concurrent=1, retries=0)
        urls = [f"http://files.example.invalid/no-range/file-{i}.bin?size={2400+i}" for i in range(10)]
        ids = self.call("add", input={"urls": "\n".join(urls)})
        self.assertEqual(len(ids), 10)
        waiting = self.jobs()
        self.assertEqual([j["id"] for j in waiting], ids)
        self.assertTrue(all(j["status"] == "queued" and j["note"] == "Waiting for network" for j in waiting))
        self.assertFalse(self.origin.requests)
        self.assertEqual(self.call("notifications"), [])

        # Even a prioritized offline file cannot monopolize the only slot.
        self.action("prioritize", ids[0])
        local, = self.add("/no-range/lan.bin?size=109")
        self.completed(local, 109)
        self.assertEqual(self.call("notifications"), [{"completed": 1, "failed": 0}])
        self.assertEqual(len(self.origin.requests), 1)
        self.set_network("online")
        for i, job in enumerate(ids):
            self.completed(job, 2400 + i)
        self.assertEqual([r["path"] for r in self.origin.requests[1:]], urls)
        self.assertEqual(self.call("notifications"), [{"completed": 10, "failed": 0}])
        self.assertEqual(self.call("notifications"), [])

    def test_offline_queue_respects_pause_removal_and_restart(self):
        urls = [f"http://dl.example.invalid/no-range/restore-{i}.bin?size=670" for i in range(3)]
        paused, removed, next_job = self.call("add", input={"urls": "\n".join(urls)})
        self.action("pause", paused)
        self.action("remove", removed)
        self.stop()
        self.start()
        self.assertEqual(self.wait_job(next_job, "queued")["note"], "Waiting for network")
        self.assertFalse(self.origin.requests)
        self.set_network("online")
        self.completed(next_job, 670)
        self.wait_job(paused, "paused")
        self.assertEqual(self.call("notifications"), [])
        self.action("resume", paused)
        self.completed(paused, 670)
        self.assertEqual([r["path"] for r in self.origin.requests], [urls[2], urls[0]])
        self.assertEqual(self.call("notifications"), [{"completed": 2, "failed": 0}])

    def test_drop_during_transfer_waits_without_spending_a_retry(self):
        # Hold the first request until Windows has observed the transition.
        import threading
        first = threading.Event()
        release = threading.Event()

        def interrupt(handler):
            if not first.is_set():
                first.set()
                release.wait(6)
                handler._empty(503)
                return True
            return False

        self.set_network("online")
        self.stop()
        self.start()
        self.configure(concurrent=1, retries=0)
        self.origin.before_request = interrupt
        url = "http://downloads.example.invalid/no-range/interrupted.bin?size=717"
        job, = self.call("add", input={"urls": url})
        try:
            self.assertTrue(first.wait(4))
            self.set_network("offline")
            # This second queued job serves as the monitor's acknowledgment.
            other, = self.call("add", input={"urls": url.replace("interrupted", "next")})
            deadline = time.monotonic() + 5
            while self.call("target", id=other).get("note") != "Waiting for network":
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.04)
        finally:
            release.set()
        self.assertEqual(self.wait_job(job, "queued")["note"], "Waiting for network")
        self.assertEqual(self.call("notifications"), [])
        self.set_network("online")
        self.completed(job, 717)
        self.completed(other, 717)
        self.assertEqual([r["status"] for r in self.origin.requests], [503, 200, 200])

    def test_mixed_result_and_disabled_notifications(self):
        self.configure(concurrent=1, retries=0)
        paths = ["/no-range/first.bin?size=170", "/missing/error.bin", "/no-range/last.bin?size=239"]
        first, bad, last = self.add(*paths, paused=True)
        self.action("resume", first, bad)
        self.completed(first, 170)
        self.wait_job(bad, "failed")
        self.assertEqual(self.call("notifications"), [])
        self.action("resume", last)
        self.completed(last, 239)
        self.assertEqual(self.call("notifications"), [{"completed": 2, "failed": 1}])
        self.configure(notifications=False)
        self.stop()
        self.start()
        self.assertFalse(self.call("snapshot")["settings"]["notifications"])
        for job in self.add("/no-range/quiet1?size=160", "/no-range/quiet2?size=160"):
            self.completed(job, 160)
        self.assertEqual(self.call("notifications"), [])


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(
        Connectivity(name) for name in loader.getTestCaseNames(Connectivity) if name in vars(Connectivity)
    )


if __name__ == "__main__":
    unittest.main(verbosity=2)
