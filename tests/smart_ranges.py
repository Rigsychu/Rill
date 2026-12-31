"""Smart ranges against controlled origins, including overlap and recovery.

Run python -B tests/smart_ranges.py after cargo build --example driver.
The only deliberate latency is on the first byte of the large-file fixture.
Events, rather than a required speedup, establish request ordering.
"""
import json
import threading
import time
import unittest

if __package__:
    from . import fixture, test_queue
    from .mirrors_recovery import DATA, DIGEST, PATH, SIZE, TAG, body, large, offsets
else:
    import fixture
    import test_queue
    from mirrors_recovery import DATA, DIGEST, PATH, SIZE, TAG, body, large, offsets


MIB = 1024 ** 2
WIDE = 32 * MIB
SITE = f"/range/long.bin?size={WIDE}"
VALIDATOR = f'"rill-1-{WIDE}"'


def slow_probe(handler):
    if handler.headers.get("Range") == test_queue.PROBE:
        time.sleep(.15)
        return True
    return False


class SmartRanges(test_queue.QueueTests):
    def setUp(self):
        super().setUp()
        self.tune(2)

    def tune(self, lanes, smart=True, **settings):
        self.configure(connections=lanes, auto_mirrors=False,
                       labs={"smart_ranges": smart}, **settings)

    def test_wider_requests_only_when_enabled_and_uncapped(self):
        def serve(request):
            slow_probe(request)
            return False

        self.origin.before_request = serve
        for mode, cap, width in [(False, 0, 8), (True, 128 * MIB, 8), (True, 0, 16)]:
            self.tune(2, smart=mode, limit=cap)
            path = SITE + f"&case={int(mode)}-{cap}"
            job, = self.add(path)
            self.completed(job, WIDE)
            probe, *requests = self.requests(path)
            self.assertEqual(probe["range"], test_queue.PROBE)
            step = width * MIB
            self.assertCountEqual([r["range"] for r in requests], [
                f"bytes={start}-{start + step - 1}" for start in range(0, WIDE, step)])
            self.assertTrue(all(r["if_range"] == VALIDATOR for r in requests))

    def test_server_size_limit_retries_only_smaller_validated_ranges(self):
        def serve(request):
            if slow_probe(request):
                return False
            if not request.headers.get("Range"):
                request._empty(500)
                return True
            a, b = offsets(request)
            if b - a + 1 <= 8 * MIB:
                return False
            if "ignore" in request.path:
                request.close_connection = True
                request._headers(200, {"ETag": VALIDATOR, "Content-Length": WIDE,
                                       "Connection": "close"})
            else:
                request._empty(416, **{"Content-Range": f"bytes */{WIDE}"})
            return True

        self.origin.before_request = serve
        for refusal in ["ignore", "refuse"]:
            path = SITE + "&" + refusal
            job, = self.add(path)
            self.completed(job, WIDE)
            _, *requests = self.requests(path)
            self.assertTrue(any(r["status"] != 206 for r in requests))
            self.assertTrue(all(r["if_range"] == VALIDATOR for r in requests))
            self.assertCountEqual([r["range"] for r in requests if r["status"] == 206],
                                  [f"bytes={i * 8*MIB}-{(i + 1) * 8*MIB - 1}" for i in range(4)])

    def test_wide_checkpoint_can_resume_with_experiment_off(self):
        release = threading.Event()
        self.addCleanup(release.set)

        def serve(request):
            if slow_probe(request):
                return False
            a, b = offsets(request)
            request.close_connection = True
            request._headers(206, {"ETag": VALIDATOR, "Content-Length": b - a + 1,
                                   "Content-Range": f"bytes {a}-{b}/{WIDE}",
                                   "Connection": "close"})
            for chunk in fixture._chunks(a, a + MIB, 1):
                request.wfile.write(chunk)
            release.wait(8)
            return True

        self.origin.before_request = serve
        job, = self.add(SITE)
        self.wait_job(job, "downloading", min_done=MIB)
        self.assertEqual(self.call("snapshot")["performance"]["jobs"][job]["range_kib"], 16384)
        self.action("pause", job)
        paused = self.wait_job(job, "paused")
        release.set()
        self.stop()
        self.origin.before_request = None
        count = len(self.origin.requests)
        plan = json.loads((self.staging(job) / "ranges.json").read_text("utf-8"))
        self.assertEqual(len(plan["spans"]), 2)
        self.assertEqual(sum(plan["saved"]), paused["done"])
        self.start()
        self.tune(2, smart=False)
        self.action("resume", job)
        self.completed(job, WIDE)
        segments = self.origin.requests[count + 1:]
        ranges = [fixture._parse_range(r["range"], WIDE) for r in segments]
        self.assertTrue(all(end - start <= 8 * MIB for start, end in ranges))
        self.assertEqual(sum(end - start for start, end in ranges) + paused["done"], WIDE)
        for span, saved in zip(plan["spans"], plan["saved"]):
            first = span["start"]
            self.assertTrue(all(b <= first or a >= first + saved for a, b in ranges))

    def test_explicit_wait_never_triggers_an_immediate_size_or_full_get_fallback(self):
        def serve(request):
            if slow_probe(request):
                return False
            code = int(request.path.split("code=")[1])
            request.close_connection = True
            request._headers(code, {"Content-Length": WIDE if code == 200 else 0,
                                    "ETag": VALIDATOR, "Connection": "close", "Retry-After": "30"})
            return True

        self.origin.before_request = serve
        for code in [200, 400, 413, 416]:
            path = SITE + f"&code={code}"
            job, = self.add(path)
            failed = self.wait_job(job, "failed")
            self.assertEqual(failed["done"], 0)
            _, *payload = self.requests(path)
            self.assertTrue(payload)
            self.assertLessEqual(len(payload), 2)
            for r in payload:
                start, stop = fixture._parse_range(r["range"], WIDE)
                self.assertEqual(stop - start, 16 * MIB)
                self.assertEqual(r["if_range"], VALIDATOR)

    def test_probe_refusal_with_retry_after_does_not_issue_a_full_get(self):
        def refuse(request):
            status = int(request.path.split("code=")[1])
            request._empty(status, **{"Retry-After": "30"})
            return True

        self.origin.before_request = refuse
        for code in (400, 416):
            with self.subTest(code=code):
                path = PATH + f"&code={code}"
                job, = self.add(path)
                self.assertEqual(self.wait_job(job, "failed")["done"], 0)
                self.assertEqual([r["range"] for r in self.requests(path)], [test_queue.PROBE])

    def test_concurrent_failures_keep_the_longest_retry_after(self):
        self.tune(2, retries=1)
        for status, delay in [(416, None), (503, 5), (503, 45)]:
            with self.subTest(status=status, delay=delay):
                self.check_concurrent_failures(status, delay)

    def check_concurrent_failures(self, status, delay):
        held, release = threading.Event(), threading.Event()

        def serve(request):
            if request.headers.get("Range") == test_queue.PROBE:
                return False
            if not request.headers.get("Range"):
                request._empty(400)
            elif offsets(request)[0] == 0:
                held.wait(5)
                request._empty(429, **{"Retry-After": "30"})
            else:
                held.set()
                release.wait(7)
                headers = {"Retry-After": delay} if delay else {"Content-Range": f"bytes */{SIZE}"}
                request._empty(status, **headers)
            return True

        self.origin.before_request = serve
        path = PATH + f"&late={status}-{delay}"
        started_ms = time.time_ns() // 1_000_000
        job, = self.add(path)
        try:
            self.assertTrue(held.wait(5))
            # Wait for the scheduler to consume the 429 before releasing
            # the other response, independent of HTTP delivery order.
            deadline = time.monotonic() + 3
            while True:
                current = self.call("target", id=job)
                if current["status"] == "downloading" and current["connections"] == 1:
                    break
                self.assertLess(time.monotonic(), deadline, current)
                time.sleep(.02)
        finally:
            release.set()
        pending = self.wait_job(job, "queued")
        self.assertEqual([r["status"] for r in self.requests(path)], [206, 429, status])
        self.assertGreaterEqual(pending["retry_at"] - started_ms, 1000 * max(30, delay or 0))

    def test_live_reduction_releases_verification_permits_and_does_not_add_a_mirror(self):
        verifying, writing, proceed = (threading.Event() for _ in range(3))
        with fixture.fixture() as mirror:
            def verify(request):
                verifying.set()
                proceed.wait(7)
                return False

            def write(request):
                a, b = offsets(request)
                if b - a > 4096:
                    writing.set()
                    proceed.wait(7)
                return False

            mirror.before_request = verify
            self.origin.before_request = write
            try:
                job, = self.add(PATH, mirrors=[mirror.base_url + PATH], sha256=DIGEST)
                self.assertTrue(verifying.wait(5) and writing.wait(5))
                self.tune(1)
                deadline = time.monotonic() + 3
                while True:
                    metrics = self.call("snapshot")["performance"]["jobs"][job]
                    if metrics["ceiling"] == 1 and not metrics["checking_mirrors"]:
                        break
                    self.assertLess(time.monotonic(), deadline, metrics)
                    time.sleep(.02)
                proceed.set()
                result = self.completed(job, SIZE)
                self.assertEqual(result["matched_mirrors"], 0)
                self.assertEqual(len(mirror.requests), 1)
                self.assertEqual(len(large(self.origin)), 2)
            finally:
                proceed.set()

    def test_cancel_during_checks_drops_the_verifier_and_keeps_progress(self):
        checking, proceed = threading.Event(), threading.Event()
        with fixture.fixture() as mirror:
            def verify(request):
                checking.set()
                proceed.wait(8)
                return False

            def serve(request):
                a, b = offsets(request)
                if b - a <= 4096:
                    return False
                request._headers(206, {"ETag": TAG, "Content-Length": b - a + 1,
                                       "Content-Range": f"bytes {a}-{b}/{SIZE}"})
                request.wfile.write(DATA[a:a + MIB])
                proceed.wait(8)
                return True

            mirror.before_request = verify
            self.origin.before_request = serve
            try:
                job, = self.add(PATH, mirrors=[mirror.base_url + PATH], sha256=DIGEST)
                self.assertTrue(checking.wait(5))
                self.wait_job(job, "downloading", min_done=MIB // 2)
                self.action("pause", job)
                paused = self.wait_job(job, "paused")
                self.assertGreater(paused["done"], 0)
                self.assertEqual(paused["connections"], 0)
                self.assertNotIn(job, self.call("snapshot")["performance"]["jobs"])
                self.origin.before_request = None
                # The resumed job sees a different file at the mirror.
                mirror.before_request = lambda request: body(request, b"!" * SIZE)
                proceed.set()
                self.action("resume", job)
                result = self.completed(job, SIZE)
                self.assertEqual(result["matched_mirrors"], 0)
                self.assertEqual(result["sha256"], DIGEST)
                self.assertFalse(large(mirror))
            finally:
                proceed.set()

    def test_mirror_payload_only_after_samples_while_primary_is_writing(self):
        checking, proceed, finish = (threading.Event() for _ in range(3))
        with fixture.fixture() as mirror:
            def serve(request):
                a, b = offsets(request)
                if request.server == mirror:
                    if b == 0:
                        checking.set()
                        proceed.wait(8)
                    if b - a > 4096:
                        finish.set()
                    return body(request, tag='"different-origin"')
                if b - a > 4096:
                    request._headers(206, {"ETag": TAG, "Content-Length": b - a + 1,
                                           "Content-Range": f"bytes {a}-{b}/{SIZE}"})
                    request.wfile.write(DATA[a:a + MIB])
                    finish.wait(8)
                    request.wfile.write(DATA[a + MIB:b + 1])
                    return True
                return False

            self.origin.before_request = mirror.before_request = serve
            try:
                job, = self.add(PATH, mirrors=[mirror.base_url + PATH], sha256=DIGEST)
                self.assertTrue(checking.wait(6))
                self.wait_job(job, "downloading", min_done=MIB // 2)
                self.assertFalse(large(mirror))
                self.assertTrue(self.call("snapshot")["performance"]["jobs"][job]["checking_mirrors"])
                proceed.set()
                result = self.completed(job, SIZE)
                self.assertEqual((result["matched_mirrors"], result["sha256"]), (1, DIGEST))
                self.assertEqual(len(mirror.requests), 5)
                self.assertEqual(large(mirror)[0]["if_range"], '"different-origin"')
                self.assertEqual(len(large(self.origin)), 1)
            finally:
                proceed.set()
                finish.set()

    def test_late_mirror_recovers_primary_failure_without_training_a_false_limit(self):
        with fixture.fixture() as mirror:
            failed = threading.Event()

            def serve(request):
                a, b = offsets(request)
                if b - a > 4096:
                    request._empty(503)
                    failed.set()
                    return True
                return False

            def wait(request):
                if not request.headers.get("If-Range"):
                    failed.wait(5)
                return False

            self.origin.before_request = serve
            mirror.before_request = wait
            for i in range(2):
                failed.clear()
                job, = self.add(PATH + f"&n={i}", mirrors=[mirror.base_url + PATH], sha256=DIGEST)
                result = self.completed(job, SIZE)
                self.assertTrue(failed.is_set())
                self.assertEqual((result["matched_mirrors"], result["sha256"]), (1, DIGEST))
            self.assertEqual(len(large(self.origin)), 2)

    def test_two_slots_do_not_serialize_a_healthy_copy_behind_a_stalled_mirror(self):
        with fixture.fixture() as stalled, fixture.fixture() as healthy:
            ready, release = threading.Event(), threading.Event()

            def hold(request):
                release.wait(8)
                return False

            def observe(request):
                ready.set()
                return False

            stalled.before_request = hold
            healthy.before_request = observe
            try:
                job, = self.add(PATH, mirrors=[stalled.base_url + PATH, healthy.base_url + PATH],
                                sha256=DIGEST)
                self.assertTrue(ready.wait(3), "healthy copy was blocked by first mirror")
                release.set()
                self.assertEqual(self.completed(job, SIZE)["matched_mirrors"], 2)
            finally:
                release.set()

    def test_lowering_limit_during_two_probes_cancels_both_before_payload(self):
        first, second, payload, release = (threading.Event() for _ in range(4))
        with fixture.fixture() as one, fixture.fixture() as two:
            arrivals = []

            def hold_probe(request):
                arrivals.append(request.headers["Range"])
                (first if request.server == one else second).set()
                release.wait(7)
                return False

            def primary(request):
                start, end = offsets(request)
                if end - start > 4096:
                    payload.set()
                return False

            one.before_request = two.before_request = hold_probe
            self.origin.before_request = primary
            try:
                job, = self.add(PATH, mirrors=[one.base_url + PATH, two.base_url + PATH],
                                sha256=DIGEST)
                self.assertTrue(first.wait(5) and second.wait(5))
                self.assertFalse(payload.is_set())
                self.tune(1)
                self.assertTrue(payload.wait(2), "primary waited for canceled probes")
                result = self.completed(job, SIZE)
                self.assertEqual((result["sha256"], result["matched_mirrors"]), (DIGEST, 0))
                self.assertEqual(arrivals, [test_queue.PROBE, test_queue.PROBE])
            finally:
                release.set()

    def test_mirror_takes_each_failed_primary_interval_only_once_during_checks(self):
        self.tune(3)
        ready, release = threading.Event(), threading.Event()
        with fixture.fixture() as stalled, fixture.fixture() as healthy:
            def hold_probe(request):
                release.wait(7)
                return False

            def primary(request):
                start, end = offsets(request)
                if end - start > 4096:
                    ready.wait(5)
                    request._empty(503)
                    return True
                return False

            def serve(request):
                start, end = offsets(request)
                if end - start > 4096:
                    ready.set()
                return body(request, tag='"healthy"')

            stalled.before_request = hold_probe
            healthy.before_request = serve
            self.origin.before_request = primary
            try:
                job, = self.add(PATH, mirrors=[stalled.base_url + PATH, healthy.base_url + PATH],
                                sha256=DIGEST)
                result = self.completed(job, SIZE)
                self.assertEqual((result["sha256"], result["matched_mirrors"]), (DIGEST, 1))
                self.assertEqual(len(large(self.origin)), 1)
                spans = sorted(fixture._parse_range(r["range"], SIZE) for r in large(healthy))
                self.assertTrue(spans)
                self.assertEqual([start for start, _ in spans] + [SIZE],
                                 [0] + [end for _, end in spans])
            finally:
                release.set()

    def test_verified_mirror_gets_payload_while_another_check_is_stalled(self):
        self.tune(3)
        blocked, writing, payload, release = (threading.Event() for _ in range(4))
        with fixture.fixture() as stalled, fixture.fixture() as healthy:
            def hold_probe(request):
                blocked.set()
                release.wait(8)
                return False

            def hold_primary(request):
                a, b = offsets(request)
                if b - a > 4096:
                    writing.set()
                    release.wait(8)
                return False

            def serve(request):
                a, b = offsets(request)
                if b - a > 4096:
                    payload.set()
                return body(request, tag='"healthy"')

            stalled.before_request = hold_probe
            self.origin.before_request = hold_primary
            healthy.before_request = serve
            try:
                job, = self.add(PATH, mirrors=[stalled.base_url + PATH, healthy.base_url + PATH],
                                sha256=DIGEST)
                self.assertTrue(blocked.wait(5) and writing.wait(5))
                # The verifier's four-second timeout must not be what
                # makes the already validated copy available.
                self.assertTrue(payload.wait(2), healthy.requests)
            finally:
                release.set()
            self.assertEqual(self.completed(job, SIZE)["sha256"], DIGEST)
            first = large(healthy)[0]
            self.assertEqual(first["if_range"], '"healthy"')
            self.assertEqual(healthy.requests.index(first), 4)


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(SmartRanges(name) for name in loader.getTestCaseNames(SmartRanges)
                              if name in vars(SmartRanges))


if __name__ == "__main__":
    unittest.main(verbosity=2)
