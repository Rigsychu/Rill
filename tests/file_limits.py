"""Loopback queue regressions. Run python -B tests/file_limits.py with the debug driver."""

import time
import unittest

if __package__:
    from . import test_queue as queue
    from .fixture import fixture
else:
    import test_queue as queue
    from fixture import fixture


KIB = 1024
MAX_RATE = 10 * 1024**3
RETRY_AFTER = 4


class FileLimits(queue.QueueTests):
    def test_live_rate_change_and_uncap_keep_the_same_get(self):
        size = 4 * 1024**2 + 7
        path = f"/no-range/live.bin?size={size}"
        job, = self.add(path, speed_limit=KIB)
        first = self.wait_job(job, "downloading", min_done=1)
        self.assertEqual(first["speed_limit"], KIB)
        # An unrelated, uncapped stream would need 32 seconds at this rate.
        peer, = self.add("/no-range/peer.bin?size=32771", speed_limit=0)
        self.completed(peer, 32771)
        self.assertEqual(self.call("snapshot")["effective_limit"], 0)

        # The old rate would take minutes to reach this mark. Removing
        # the cap entirely would finish the whole stream instead.
        rate = 256 * KIB
        start = time.monotonic()
        self.assertEqual(self.call("file_limit", ids=[job], limit=rate), 1)
        live = self.wait_job(job, "downloading", min_done=first["done"] + rate)
        self.assertGreaterEqual(time.monotonic() - start, 0.8)
        self.assertEqual(live["speed_limit"], rate)
        self.assertEqual(self.call("file_limit", ids=[job], limit=0), 1)
        self.assertEqual(self.completed(job, size).get("speed_limit", 0), 0)
        self.assertEqual([(r["method"], r["range"], r["status"]) for r in self.requests(path)],
                         [("GET", queue.PROBE, 200)])

    def test_paused_limit_survives_restart_and_resumes_saved_ranges(self):
        job, = self.add(f"/range/resume.bin?size={queue.MULTIPART}", speed_limit=256 * KIB)
        self.wait_job(job, "downloading", min_done=1)
        self.assertEqual(self.action("pause", job), 1)
        self.wait_job(job, "paused")
        saved, ranges = self.remaining(job)
        rate = 128 * KIB
        self.assertEqual(self.call("file_limit", ids=[job], limit=rate), 1)
        self.stop()
        before = len(self.origin.requests)
        self.start()
        restored, = self.jobs()
        self.assertEqual((restored["id"], restored["status"], restored["done"], restored["speed_limit"]),
                         (job, "paused", saved, rate))
        self.assertEqual(self.action("resume", job), 1)
        self.wait_job(job, "downloading", min_done=saved + 1)
        self.assertEqual(self.call("file_limit", ids=[job], limit=0), 1)
        self.check_resumed(job, before, ranges)

    def test_group_changes_only_selected_queued_paused_and_failed_jobs(self):
        self.configure(concurrent=1)
        failed, = self.add("/missing/bad.bin")
        self.assertIn("404", self.wait_job(failed, "failed")["error"])
        paused, other = self.add("/file/a.bin", "/file/b.bin", paused=True, speed_limit=KIB)
        running, queued = self.add("/no-range/current.bin?size=32771",
                                   "/no-range/next.bin?size=32771", speed_limit=KIB)
        self.wait_job(running, "downloading", min_done=1)
        self.assertEqual(self.call("file_limit", ids=[failed, paused, queued], limit=MAX_RATE), 3)
        self.assertEqual({j["id"]: (j["status"], j["speed_limit"]) for j in self.jobs()}, {
            failed: ("failed", MAX_RATE), paused: ("paused", MAX_RATE), other: ("paused", KIB),
            running: ("downloading", KIB), queued: ("queued", MAX_RATE),
        })
        self.assertEqual(self.action("pause", running), 1)
        self.assertEqual(self.completed(queued, 32771)["speed_limit"], MAX_RATE)

        # The final selection is now ineligible. Reject the entire change
        # even though the earlier jobs are still editable.
        before = self.jobs()
        with self.assertRaisesRegex(AssertionError, "file_limit: "):
            self.call("file_limit", ids=[failed, paused, queued], limit=0)
        self.assertEqual(self.jobs(), before)

    def test_invalid_add_and_group_limit_leave_the_queue_unchanged(self):
        low, = self.add("/file/low.bin", paused=True, speed_limit=KIB)
        high, = self.add("/file/high.bin", paused=True, speed_limit=MAX_RATE)
        before = self.jobs()
        self.assertEqual([j["speed_limit"] for j in before], [KIB, MAX_RATE])
        for rate in (-1, 1, KIB - 1, MAX_RATE + 1, 1024.5):
            with self.subTest(rate=rate):
                with self.assertRaisesRegex(AssertionError, "add: "):
                    self.add("/file/invalid.bin", paused=True, speed_limit=rate)
                with self.assertRaisesRegex(AssertionError, "file_limit: "):
                    self.call("file_limit", ids=[low, high], limit=rate)
                self.assertEqual(self.jobs(), before)
        self.assertEqual(self.call("file_limit", ids=[low, high], limit=0), 2)
        self.assertEqual([j.get("speed_limit", 0) for j in self.jobs()], [0, 0])
        self.assertFalse(self.origin.requests)

    def test_two_live_file_caps_still_share_one_app_limit(self):
        rate = 512 * KIB
        self.configure(concurrent=2, limit=rate)
        ids = self.add(*(f"/no-range/{name}.bin?size={rate}" for name in "ab"), speed_limit=KIB)
        for job in ids:
            self.wait_job(job, "downloading", min_done=1)
        start = time.monotonic()
        self.assertEqual(self.call("file_limit", ids=ids, limit=8 * rate), 2)
        for job in ids:
            self.assertEqual(self.completed(job, rate)["speed_limit"], 8 * rate)
        # Two seconds of shared traffic, allowing the bucket's 100 ms idle
        # credit and the small amount each job already wrote at 1 KiB/s.
        self.assertGreaterEqual(time.monotonic() - start, 1.75)
        self.assertEqual(self.call("snapshot")["effective_limit"], rate)
        self.assertEqual(len(self.origin.requests), 2)

    def start_retry(self, status, *, repeat=False):
        self.configure(concurrent=1, retries=1)
        attempts = []

        def throttle(request):
            attempts.append(time.monotonic())
            if repeat or len(attempts) == 1:
                request._empty(status, **{"Retry-After": RETRY_AFTER})
                return True

        self.origin.before_request = throttle
        # Queue a different origin behind the first GET before it can
        # receive Retry-After. Only releasing the slot can let it finish.
        with fixture() as healthy:
            with self.origin.hold_responses(1) as ready:
                first, = self.add("/no-range/retry.bin?size=32771")
                self.assertTrue(ready.wait(5), self.origin.requests)
                second, = self.call("add", input={"urls": healthy.base_url + "/no-range/ok.bin?size=4099"})
                self.assertEqual(self.call("target", id=second)["status"], "queued")
                released = time.monotonic()
            self.completed(second, 4099)
            self.assertEqual(len(attempts), 1, self.origin.requests)
            pending = self.call("target", id=first)
            self.assertEqual(pending["status"], "queued")
            self.assertIsNotNone(pending.get("retry_at"))
        return first, released, attempts

    def test_retry_after_frees_the_slot_then_recovers(self):
        job, released, attempts = self.start_retry(429)
        self.completed(job, 32771)
        self.assertEqual([r["status"] for r in self.origin.requests], [429, 200])
        self.assertGreaterEqual(attempts[1] - released, RETRY_AFTER - 0.1)

    def test_retry_after_does_not_reset_the_retry_budget(self):
        job, released, attempts = self.start_retry(503, repeat=True)
        self.assertIn("503", self.wait_job(job, "failed")["error"])
        self.assertEqual([r["status"] for r in self.origin.requests], [503, 503])
        self.assertGreaterEqual(attempts[1] - released, RETRY_AFTER - 0.1)

    def test_pausing_during_retry_after_cancels_the_wakeup(self):
        job, _, attempts = self.start_retry(429)
        self.assertEqual(self.action("pause", job), 1)
        self.assertIsNone(self.wait_job(job, "paused").get("retry_at"))
        # Wait from the confirmed pause so even a delayed response has
        # passed its original deadline by at least two scheduler ticks.
        time.sleep(RETRY_AFTER + 0.4)
        self.assertEqual(self.call("target", id=job)["status"], "paused")
        self.assertEqual(len(attempts), 1, self.origin.requests)
        self.assertEqual(self.action("resume", job), 1)
        self.completed(job, 32771)
        self.assertEqual([r["status"] for r in self.origin.requests], [429, 200])


def load_tests(loader, tests, pattern):
    # Reuse the queue harness without repeating its own test cases.
    return unittest.TestSuite(
        FileLimits(name) for name in loader.getTestCaseNames(FileLimits) if name in vars(FileLimits)
    )


if __name__ == "__main__":
    unittest.main(verbosity=2)
