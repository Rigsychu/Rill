"""Exercise long-range connection tuning on loopback with an isolated driver."""
import hashlib
import threading
import time
import unittest

if __package__:
    from . import fixture, test_queue as queue
else:
    import fixture
    import test_queue as queue


MIB = 1024 * 1024
SIZE = 128 * MIB  # Four full waves at the four-connection setting.
URL = f"/range/tuning.bin?size={SIZE}"


class ConnectionTuning(queue.QueueTests):
    def wait_for_lanes(self, job, expected, timeout=5):
        deadline = time.monotonic() + timeout
        while True:
            current = self.call("target", id=job)
            if current["connections"] == expected:
                return current
            if time.monotonic() >= deadline or current["status"] in ("failed", "completed"):
                self.fail(f"Expected {expected} active ranges, got {current}")
            time.sleep(0.05)

    def test_slow_trial_drains_then_finishes_each_unwritten_suffix(self):
        # Keep the first two requests alive while two trial requests start,
        # underperform and finish. No request is interrupted to lower the count.
        self.watchdog.cancel()
        self.watchdog = threading.Timer(60, self.proc.kill)
        self.watchdog.start()
        expanded = threading.Event()
        finish_trial = threading.Event()
        finish_all = threading.Event()
        for event in (expanded, finish_trial, finish_all):
            self.addCleanup(event.set)

        def serve(handler):
            if not handler.headers.get("If-Range"):
                return False
            start, stop = fixture._parse_range(handler.headers["Range"], SIZE)
            trial = start >= 16 * MIB
            if trial:
                expanded.set()
            handler._headers(206, {
                "Content-Type": "application/octet-stream",
                "Content-Range": f"bytes {start}-{stop - 1}/{SIZE}",
                "Content-Length": stop - start,
                "Accept-Ranges": "bytes",
                "ETag": f'"rill-1-{SIZE}"',
            })
            for chunk in fixture._chunks(start, stop, 1):
                # Start at ~0.5 MiB/s per connection. Once more requests are
                # admitted, all four receive only occasional small bursts.
                if not finish_all.is_set() and expanded.wait(0.03):
                    (finish_trial if trial else finish_all).wait(0.65)
                handler.wfile.write(chunk)
            return True

        self.origin.before_request = serve
        job, = self.add(URL)
        self.wait_for_lanes(job, 2)
        self.assertTrue(expanded.wait(8), self.origin.requests)
        self.wait_for_lanes(job, 4)
        # Wait out a full comparison window. Healthy in-flight requests
        # must still own their ranges until the origin finishes them.
        self.assertFalse(finish_trial.wait(15))
        self.assertEqual(self.call("target", id=job)["connections"], 4)
        finish_trial.set()
        self.wait_for_lanes(job, 2)
        _, *parts = self.origin.requests
        self.assertEqual(len(parts), 4)
        trial_ends = []
        for request in parts[2:]:
            start, end = fixture._parse_range(request["range"], SIZE)
            self.assertLess(end - start, 8 * MIB)
            trial_ends.append(end)
        finish_all.set()
        result = self.wait_job(job, "completed")
        self.assertEqual(result["done"], SIZE)
        starts = {fixture._parse_range(r["range"], SIZE)[0] for r in self.origin.requests[1:]}
        self.assertTrue(set(trial_ends) <= starts)
        expected = hashlib.sha256()
        for chunk in fixture._chunks(0, SIZE, 1):
            expected.update(chunk)
        actual = hashlib.sha256()
        with (self.folder / result["name"]).open("rb") as output:
            for chunk in iter(lambda: output.read(MIB), b""):
                actual.update(chunk)
        self.assertEqual(actual.digest(), expected.digest())

    def test_live_choice_overrides_the_initial_baseline_without_restart(self):
        with self.origin.hold_responses(3, segments=True) as ready:
            job, = self.add(URL)
            self.wait_for_lanes(job, 2)
            self.configure(connections=3)
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.wait_for_lanes(job, 3)
            self.action("pause", job)
            self.wait_job(job, "paused")
        self.assertEqual(len(self.origin.requests), 4)  # One probe, three ranges.

    def test_capped_download_skips_throughput_trials(self):
        with self.origin.hold_responses(4, segments=True) as ready:
            job, = self.add(URL, speed_limit=MIB)
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.wait_for_lanes(job, 4)
            self.action("pause", job)
            self.wait_job(job, "paused")

    def test_a_live_cap_releases_the_baseline_even_without_progress(self):
        with self.origin.hold_responses(4, segments=True) as ready:
            job, = self.add(URL)
            self.wait_for_lanes(job, 2)
            self.call("file_limit", ids=[job], limit=MIB)
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.call("file_limit", ids=[job], limit=0)
            self.wait_for_lanes(job, 4)
            self.action("pause", job)
            self.wait_job(job, "paused")

    def test_a_peer_leaving_returns_capacity_without_waiting_for_completed_ranges(self):
        second = URL.replace("tuning.bin", "peer.bin")
        with self.origin.hold_responses(6, segments=True) as ready:
            first, peer = self.add(URL, second)
            self.wait_for_lanes(first, 2)
            self.wait_for_lanes(peer, 2)
            # Allow one complete two-second scheduling tick under contention.
            self.assertFalse(ready.wait(2.5))
            self.action("pause", peer)
            self.wait_job(peer, "paused")
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.wait_for_lanes(first, 4)
            self.action("pause", first)
            self.wait_job(first, "paused")


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(
        ConnectionTuning(name)
        for name in loader.getTestCaseNames(ConnectionTuning)
        if name in vars(ConnectionTuning)
    )


if __name__ == "__main__":
    unittest.main(verbosity=2)
