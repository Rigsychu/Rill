"""Longer, opt-in loopback tests for combined Rill Labs settings.

Build the example driver and run python -B tests/labs_soak.py. No public
network, user profile, external peers or existing downloads are needed.
"""
import hashlib
import json
import threading
import time
import unittest

if __package__:
    from . import fixture, test_queue
else:
    import fixture
    import test_queue


MIB = 1024 * 1024
LABS = dict(memory=True, disk=True, shadow=True, predictive=True, endgame=True,
            gaming_ms=0, protocols=True)


class CombinedLabs(test_queue.QueueTests):
    def setUp(self):
        super().setUp()
        self.watchdog.cancel()
        self.watchdog = threading.Timer(90, self.proc.kill)
        self.watchdog.start()

    def paced(self, size, rate, server, extra_delay=None):
        def serve(handler):
            if not handler.headers.get("If-Range"):
                return False
            start, stop = fixture._parse_range(handler.headers["Range"], size)
            if extra_delay and extra_delay.is_set():
                time.sleep(0.24)
            handler._headers(206, {
                "Content-Type": "application/octet-stream",
                "Content-Range": f"bytes {start}-{stop-1}/{size}",
                "Content-Length": stop-start, "Accept-Ranges": "bytes",
                "ETag": f'"rill-1-{size}"',
            })
            epoch = time.monotonic()
            sent = 0
            for chunk in fixture._chunks(start, stop, 1):
                sent += len(chunk)
                delay = epoch + sent / rate - time.monotonic()
                if delay > 0 and server.stopping.wait(delay):
                    break
                handler.wfile.write(chunk)
            return True
        server.before_request = serve

    def observe(self, key, condition, seconds=45):
        end = time.monotonic() + seconds
        while True:
            snap = self.call("snapshot")
            job = next(j for j in snap["jobs"] if j["id"] == key)
            perf = snap["performance"]
            metrics = perf["jobs"].get(key, {})
            if condition(job, perf, metrics):
                return job, perf, metrics
            if job["status"] in ("failed", "completed") or time.monotonic() >= end:
                self.fail((job["status"], job["done"], job.get("error"), perf))
            time.sleep(0.08)

    def verify_output(self, key, size):
        job, _, _ = self.observe(key, lambda j, p, m: j["status"] == "completed")
        self.assertEqual((job["done"], job["total"]), (size, size))
        with (self.folder / job["name"]).open("rb") as data:
            for chunk in fixture._chunks(0, size, 1):
                self.assertEqual(data.read(len(chunk)), chunk)
            self.assertEqual(data.read(1), b"")
        self.assertFalse(self.staging(key).exists())

    def test_shadow_live_measurement_and_memory_after_restart(self):
        size = 160 * MIB
        self.configure(connections=4, auto_mirrors=False, labs=LABS)
        self.paced(size, 2 * MIB, self.origin)
        key, = self.add(f"/range/measured.bin?size={size}")
        _, perf, metrics = self.observe(key, lambda j, p, m: m.get("shadow_bps", 0) > 0)
        self.assertIn(metrics["shadow_lanes"], (2, 4))
        self.assertIn(metrics["write_kib"], (32, 64, 128, 256, 512, 1024))
        self.assertTrue(perf["transport"])
        print("Live trial:", metrics, perf["transport"], flush=True)
        self.verify_output(key, size)
        self.stop()
        cache = self.state / "connection-memory.json"
        entries = json.loads(cache.read_text("utf-8"))
        self.assertEqual(len(entries), 1)
        self.assertNotIn(self.origin.base_url, cache.read_text("utf-8"))
        self.start()
        again, = self.add(f"/range/another.bin?size={size}")
        _, _, warm = self.observe(again, lambda j, p, m: m.get("remembered", 0) > 0, 6)
        self.assertEqual(warm["remembered"], entries[0]["lanes"])
        self.configure(connections=4, labs={})
        self.assertFalse(cache.exists())
        self.action("pause", again)
        self.wait_job(again, "paused")

    def test_gaming_cap_under_sustained_header_delay_and_live_opt_out(self):
        size = 128 * MIB
        delayed = threading.Event()
        self.configure(connections=2, auto_mirrors=False, labs=dict(LABS, gaming_ms=50))
        self.paced(size, 5 * MIB, self.origin, delayed)
        key, = self.add(f"/range/gaming.bin?size={size}")
        self.wait_job(key, "downloading", min_done=MIB)
        delayed.set()
        _, perf, _ = self.observe(key, lambda j, p, m: p["gaming_limit"] > 0)
        print("Gaming delay / cap:", perf["delay"], perf["gaming_limit"], flush=True)
        self.assertGreater(perf["delay"], 50)
        delayed.clear()
        self.configure(connections=2, auto_mirrors=False, labs=LABS)
        self.assertEqual(self.call("snapshot")["performance"]["gaming_limit"], 0)
        self.verify_output(key, size)

    def test_mirror_split_pause_restart_and_change_limits(self):
        size = 96 * MIB
        expected = hashlib.sha256()
        for chunk in fixture._chunks(0, size, 1):
            expected.update(chunk)
        path = f"/range/combined.bin?size={size}"
        with fixture.fixture() as mirror:
            self.configure(connections=4, auto_mirrors=False, labs=LABS)
            self.paced(size, 2 * MIB, self.origin)
            self.paced(size, 7 * MIB, mirror)
            key, = self.add(path, mirrors=[mirror.base_url + path], sha256=expected.hexdigest())
            job, _, stats = self.observe(key, lambda j, p, m: m.get("splits", 0) > 0)
            self.assertEqual(job["matched_mirrors"], 1)
            print("Mixed-source split:", stats, flush=True)
            self.action("pause", key)
            self.wait_job(key, "paused")
            self.stop()
            self.start()
            self.call("deadline", job=key, deadline=int(time.time()*1000) + 600000)
            self.action("resume", key)
            self.wait_job(key, "downloading", min_done=1)
            self.configure(connections=4, limit=MIB, labs=LABS)
            self.call("deadline", job=key, deadline=None)
            self.assertEqual(self.call("snapshot")["effective_limit"], MIB)
            self.configure(connections=4, limit=0, labs=LABS)
            self.verify_output(key, size)


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(CombinedLabs(name) for name in loader.getTestCaseNames(CombinedLabs)
                              if name in vars(CombinedLabs))


if __name__ == "__main__":
    unittest.main(verbosity=2)
