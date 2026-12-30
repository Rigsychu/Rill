"""Loopback integration tests. Run python -B tests/test_queue.py after building the driver."""

import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import threading
import time
import unittest
from contextlib import ExitStack
from pathlib import Path

if __package__:
    from .fixture import fixture, payload
else:
    from fixture import fixture, payload


DRIVER = Path(__file__).resolve().parents[1] / "target/debug/examples" / (
    "driver.exe" if os.name == "nt" else "driver"
)
MULTIPART = 2 * 1024 * 1024 + 13
PROBE = "bytes=0-0"


class QueueTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Windows locks a running executable. Leave Cargo free to replace the build.
        temp = tempfile.TemporaryDirectory(prefix="rill-driver-")
        cls.addClassCleanup(temp.cleanup)
        cls.driver = shutil.copy(DRIVER, Path(temp.name) / DRIVER.name)

    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="rill-test-")))
        self.state = root / "state"
        self.folder = root / "downloads"
        self.folder.mkdir()
        self.origin = stack.enter_context(fixture())
        self.start()
        stack.callback(self.stop)
        self.configure()

    def start(self, **overrides):
        self.proc = subprocess.Popen(
            [self.driver, self.state], cwd=self.state.parent, encoding="utf-8",
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            env={**os.environ, "NO_PROXY": "*", "RILL_DATA_DIR": str(self.state), **overrides},
        )
        # Bound blocking JSON-line reads, including shutdown if a worker hangs.
        self.watchdog = threading.Timer(25, self.proc.kill)
        self.watchdog.start()

    def stop(self, crash=False):
        if self.proc is None:
            return
        try:
            if crash:
                self.proc.kill()
            elif self.proc.poll() is None:
                self.call("shutdown")
            code = self.proc.wait(timeout=5)
            if not crash:
                self.assertEqual(code, 0)
        finally:
            self.watchdog.cancel()
            if self.proc.poll() is None:
                self.proc.kill()
                self.proc.wait(timeout=5)
            self.proc.stdin.close()
            self.proc.stdout.close()
            self.proc = None

    def call(self, cmd, **args):
        print(json.dumps({"cmd": cmd, **args}), file=self.proc.stdin, flush=True)
        line = self.proc.stdout.readline()
        self.assertTrue(line, f"Driver exited or stalled during {cmd}")
        reply = json.loads(line)
        self.assertTrue(reply["ok"], f"{cmd}: {reply.get('error')}")
        return reply["value"]

    def configure(self, **options):
        self.call("settings", settings={
            "folder": str(self.folder), "connections": 4, "retries": 0, **options,
        })

    def add(self, *paths, **options):
        urls = "\n".join(self.origin.base_url + path for path in paths)
        ids = self.call("add", input={"urls": urls, "folder": str(self.folder), **options})
        self.assertEqual(len(ids), len(paths))
        return ids

    def action(self, action, *ids):
        return self.call("action", action=action, ids=ids)

    def jobs(self):
        snapshot = self.call("snapshot")
        self.assertIsNone(snapshot["warning"])
        self.assertEqual(Path(snapshot["settings"]["folder"]), self.folder)
        return snapshot["jobs"]

    def wait_job(self, job_id, status, min_done=0):
        deadline = time.monotonic() + 7
        while True:
            job = self.call("target", id=job_id)
            if job["status"] == status and job["done"] >= min_done:
                return job
            if job["status"] in ("completed", "failed") or time.monotonic() >= deadline:
                self.fail(f"Expected {status} with at least {min_done} bytes, got {job}")
            time.sleep(0.02)

    def completed(self, job_id, size, version=1):
        job = self.wait_job(job_id, "completed")
        self.assertEqual((job["done"], job["total"]), (size, size))
        self.assertIsNone(job["error"])
        self.assertEqual(Path(job["folder"]), self.folder)
        self.assertEqual((self.folder / job["name"]).read_bytes(), payload(size, version))
        self.assertFalse(self.staging(job_id).exists())
        return job

    def staging(self, job_id):
        return self.folder / (".rill-" + job_id.replace("-", ""))

    def requests(self, path):
        return [r for r in self.origin.requests if r["path"] == path]

    def test_parallel_ranges(self):
        path = f"/range/parallel.bin?size={MULTIPART}"
        with self.origin.hold_responses(4, segments=True) as ready:
            job_id, = self.add(path)
            self.assertTrue(ready.wait(5), self.origin.requests)
        job = self.completed(job_id, MULTIPART)
        self.assertTrue(job["resumable"])
        probe, *segments = self.requests(path)
        self.assertEqual(probe["range"], PROBE)
        self.assertEqual(len(segments), 4)
        spans = []
        for request in segments:
            self.assertEqual(request["status"], 206)
            self.assertEqual(request["if_range"], probe["etag"])
            spans.append(tuple(map(int, request["range"].removeprefix("bytes=").split("-"))))
        offset = 0
        for start, end in sorted(spans):
            self.assertEqual(start, offset)
            self.assertGreaterEqual(end, start)
            offset = end + 1
        self.assertEqual(offset, MULTIPART)

    def test_live_connection_change_never_restarts_the_transfer(self):
        # The initial plan has five blocks. Allow no response to the first
        # request, then increase concurrency and observe two more requests.
        size = 32 * 1024**2 + 7
        path = f"/file/live-tuning.zip?size={size}"
        self.configure(connections=1)
        with self.origin.hold_responses(3, segments=True) as ready:
            job_id, = self.add(path)
            first = self.wait_job(job_id, "downloading")
            self.assertEqual(first["connections"], 1)
            self.assertEqual(len(self.requests(path)), 2)
            self.configure(connections=3)
            self.assertTrue(ready.wait(4), self.requests(path))
            self.configure(connections=1)
        self.completed(job_id, size)
        probe, *ranges = self.requests(path)
        self.assertEqual(probe["range"], PROBE)
        self.assertEqual(len(ranges), 5)
        self.assertEqual(len({r["range"] for r in ranges}), 5)
        self.assertTrue(all(r["if_range"] == probe["etag"] for r in ranges))

    def test_single_stream_and_empty_files(self):
        for route in ("no-range", "chunked", "unknown", "zero", "no-validator"):
            with self.subTest(route=route):
                size = 0 if route == "zero" else 65539
                path = f"/{route}/{route}.bin?size={size}"
                job_id, = self.add(path)
                self.assertFalse(self.completed(job_id, size)["resumable"])
                expected = {
                    "zero": [(PROBE, 416)],
                    "no-validator": [(PROBE, 206), (None, 200)],
                }.get(route, [(PROBE, 200)])
                self.assertEqual([(r["range"], r["status"]) for r in self.requests(path)], expected)

    def test_filename_collision(self):
        original = self.folder / "café notes.zip"
        original.write_bytes(b"keep this file")
        first, second = self.add("/disposition/a?size=5001", "/disposition/b?size=5002")
        names = {self.completed(first, 5001)["name"], self.completed(second, 5002)["name"]}
        self.assertEqual(names, {"café notes (1).zip", "café notes (2).zip"})
        self.assertEqual(original.read_bytes(), b"keep this file")

    def test_submitted_sha256(self):
        size = 131079
        digest = hashlib.sha256(payload(size)).hexdigest()
        good, = self.add(f"/file/good.bin?size={size}", sha256=digest.upper())
        path = f"/file/bad.bin?size={size}"
        bad, = self.add(path, sha256="0" * 64)
        verified = self.completed(good, size)
        self.assertEqual((verified["expected"], verified["sha256"]), (digest, digest))
        for attempt in (1, 2):
            if attempt == 2:
                self.assertEqual(self.action("resume", bad), 1)
            failed = self.wait_job(bad, "failed")
            self.assertIn("SHA-256 mismatch", failed["error"])
            self.assertEqual((failed["sha256"], failed["done"]), (digest, 0))
            self.assertFalse((self.folder / "bad.bin").exists())
            self.assertFalse(self.staging(bad).exists())
            self.assertEqual(sum(r["range"] == PROBE for r in self.requests(path)), attempt)

    def start_partial(self, route="range", **options):
        # The cap keeps the transfer active across the engine's 200 ms progress ticks.
        self.configure(limit=512 * 1024, **options)
        job_id, = self.add(f"/{route}/resume.bin?size={MULTIPART}")
        self.wait_job(job_id, "downloading", min_done=1)
        return job_id

    def remaining(self, job_id):
        plan = json.loads((self.staging(job_id) / "ranges.json").read_text("utf-8"))
        saved = sum(plan["saved"])
        self.assertTrue(0 < saved < MULTIPART)
        ranges = [
            f"bytes={span['start'] + n}-{span['end']}"
            for span, n in zip(plan["spans"], plan["saved"], strict=True)
            if span["start"] + n <= span["end"]
        ]
        return saved, ranges

    def check_resumed(self, job_id, before, ranges):
        self.completed(job_id, MULTIPART)
        probe, *segments = self.origin.requests[before:]
        self.assertEqual(probe["range"], PROBE)
        self.assertCountEqual([r["range"] for r in segments], ranges)
        for segment in segments:
            self.assertEqual(segment["if_range"], probe["etag"])
            self.assertEqual(segment["status"], 206)

    def test_pause_resume_across_relaunch(self):
        job_id = self.start_partial()
        self.assertEqual(self.action("pause", job_id), 1)
        paused = self.wait_job(job_id, "paused")
        saved, ranges = self.remaining(job_id)
        self.assertEqual(paused["done"], saved)
        self.assertFalse((self.folder / "resume.bin").exists())
        self.stop()
        before = len(self.origin.requests)
        self.start()
        job, = self.jobs()
        self.assertEqual((job["id"], job["status"], job["done"]), (job_id, "paused", saved))
        self.configure()
        self.assertEqual(self.action("resume", job_id), 1)
        self.check_resumed(job_id, before, ranges)

    def test_recover_interrupted_active_job(self):
        job_id = self.start_partial()
        # Force a durable checkpoint, then interrupt a new transfer before shutdown.
        self.action("pause", job_id)
        paused = self.wait_job(job_id, "paused")
        self.action("resume", job_id)
        self.wait_job(job_id, "downloading", min_done=paused["done"] + 1)
        self.stop(crash=True)
        _, ranges = self.remaining(job_id)
        before = len(self.origin.requests)
        self.start()
        self.configure()
        self.check_resumed(job_id, before, ranges)

    def test_http_retry_budget(self):
        self.configure(retries=1)
        success = "/flaky/recovered.bin?size=32771&failures=1"
        exhausted = "/flaky/exhausted.bin?size=32771&failures=2"
        missing = "/missing/missing.bin"
        good, bad, absent = self.add(success, exhausted, missing)
        self.assertIn("404", self.wait_job(absent, "failed")["error"])
        self.completed(good, 32771)
        self.assertIn("503", self.wait_job(bad, "failed")["error"])
        for path, statuses in ((success, [503, 206, 206]), (exhausted, [503, 503]), (missing, [404])):
            self.assertEqual([r["status"] for r in self.requests(path)], statuses)
        self.assertFalse((self.folder / "missing.bin").exists())
        self.assertFalse((self.folder / "exhausted.bin").exists())

    def test_reject_segment_moving_to_different_resource(self):
        def redirect_segment(request):
            if request.path.startswith("/file/one") and request.headers.get("If-Range"):
                request._empty(302, Location=f"/file/two.bin?size={MULTIPART}")
                return True
        self.origin.before_request = redirect_segment
        job, = self.add(f"/file/one.bin?size={MULTIPART}")
        self.assertIn("redirected", self.wait_job(job, "failed")["error"])
        self.assertFalse((self.folder / "one.bin").exists())

    def test_throttling_keeps_healthy_segments_and_reduces_connections(self):
        lock = threading.Lock()
        retry_started = threading.Event()
        resume = threading.Event()
        count = 0

        def throttle(request):
            nonlocal count
            if request.headers.get("If-Range"):
                with lock:
                    count += 1
                    attempt = count
                if attempt in (3, 4):
                    request._empty(429, **{"Retry-After": 0})
                    return True
                if attempt > 4:
                    # On fast loopback the last pieces can finish between two
                    # snapshots. Hold the retry until its live budget is read.
                    retry_started.set()
                    resume.wait(10)
        self.origin.before_request = throttle
        self.configure(retries=1, connections=4)
        job, = self.add(f"/slow/burst.bin?size={MULTIPART}&delay=5")
        try:
            self.wait_job(job, "retrying")
            self.assertTrue(retry_started.wait(6), self.origin.requests)
            self.assertIn(self.wait_job(job, "downloading")["connections"], (1, 2))
        finally:
            resume.set()
        self.completed(job, MULTIPART)
        successful = [r["range"] for r in self.origin.requests if r["if_range"] and r["status"] == 206]
        self.assertEqual(len(successful), 4)
        self.assertEqual(len(set(successful)), 4)
        self.assertEqual(count, 6)

    def test_failed_full_fallback_preserves_resume_points(self):
        job = self.start_partial()
        self.action("pause", job)
        self.wait_job(job, "paused")
        resume = self.remaining(job)
        self.origin.omit_validator = True
        def refuse_full(request):
            if not request.headers.get("Range"):
                request._empty(503)
                return True
        self.origin.before_request = refuse_full
        self.action("resume", job)
        self.assertIn("503", self.wait_job(job, "failed")["error"])
        self.assertEqual(self.remaining(job), resume)
        self.origin.omit_validator = False
        self.origin.before_request = None
        before = len(self.origin.requests)
        self.configure()
        self.action("resume", job)
        self.check_resumed(job, before, resume[1])

    def test_deleted_partial_restarts_without_skipping_old_ranges(self):
        job = self.start_partial()
        self.action("pause", job)
        self.wait_job(job, "paused")
        self.remaining(job)
        (self.staging(job) / "download.part").unlink()
        self.configure()
        self.action("resume", job)
        self.completed(job, MULTIPART)

    def test_replacing_a_partial_with_a_same_length_file_forces_a_clean_start(self):
        job = self.start_partial()
        self.action("pause", job)
        self.wait_job(job, "paused")
        self.remaining(job)
        replacement = self.staging(job) / "replacement"
        replacement.write_bytes(bytes(MULTIPART))
        replacement.replace(self.staging(job) / "download.part")
        self.configure()
        self.action("resume", job)
        self.completed(job, MULTIPART)

    def test_priority_yields_then_restores_except_manual_pauses(self):
        ordinary = self.start_partial(concurrent=1)
        manual, = self.add("/file/manual.bin?size=1024", paused=True)
        urgent, = self.add("/file/urgent.bin?size=412937")
        self.action("prioritize", urgent)
        self.assertEqual(self.call("snapshot")["focus"], urgent)
        self.wait_job(ordinary, "queued")
        self.wait_job(urgent, "downloading")
        self.completed(urgent, 412937)
        self.assertIsNone(self.call("snapshot")["focus"])
        self.wait_job(ordinary, "downloading")
        self.configure()
        self.completed(ordinary, MULTIPART)
        self.wait_job(manual, "paused")

    def test_priority_pause_all_never_restarts_on_its_own(self):
        ordinary = self.start_partial(concurrent=1)
        urgent, = self.add(f"/file/urgent.bin?size={MULTIPART}")
        self.action("prioritize", urgent)
        self.wait_job(urgent, "downloading", 1)
        self.action("pause_all")
        self.wait_job(ordinary, "paused")
        self.wait_job(urgent, "paused")
        self.assertIsNone(self.call("snapshot")["focus"])
        self.stop()
        self.start()
        self.assertEqual([j["status"] for j in self.jobs()], ["paused", "paused"])

    def test_priority_survives_retry_after_without_holding_the_slot(self):
        ordinary = self.start_partial(concurrent=1, retries=1)
        ahead, = self.add("/file/ahead.bin?size=412937")
        urgent, = self.add("/file/urgent-retry.bin?size=2048")
        delayed = threading.Event()

        def delay_once(request):
            if "urgent-retry.bin" in request.path and not delayed.is_set():
                delayed.set()
                request._empty(503, **{"Retry-After": 2})
                return True

        self.origin.before_request = delay_once
        self.action("prioritize", urgent)
        self.assertTrue(delayed.wait(4))
        self.wait_job(ordinary, "downloading")
        self.assertEqual(self.call("snapshot")["focus"], urgent)
        self.assertEqual(self.call("target", id=urgent)["note"], "Waiting to retry")
        self.completed(urgent, 2048)
        self.assertIsNone(self.call("snapshot")["focus"])
        self.assertEqual(self.call("target", id=ahead)["status"], "queued")
        self.wait_job(ordinary, "downloading")
        self.configure()
        self.completed(ordinary, MULTIPART)
        self.completed(ahead, 412937)

    def test_temporary_limit_expires_and_never_changes_saved_limit(self):
        self.configure(limit=2*1024*1024)
        self.call("temporary_limit", seconds=1, limit=1024*1024)
        snapshot = self.call("snapshot")
        self.assertEqual(snapshot["settings"]["limit"], 2*1024*1024)
        self.assertEqual(snapshot["effective_limit"], 1024*1024)
        self.assertIsNotNone(snapshot["limit_until"])
        time.sleep(1.4)
        restored = self.call("snapshot")
        self.assertIsNone(restored["limit_until"])
        self.assertEqual(restored["effective_limit"], 2*1024*1024)
        self.call("temporary_limit", seconds=900, limit=1024*1024)
        self.stop()
        self.start()
        self.assertEqual(self.call("snapshot")["effective_limit"], 2*1024*1024)

    def test_changed_validator_restarts_with_fresh_bytes(self):
        size = 196613
        path = f"/change/changed.bin?size={size}"
        job_id, = self.add(path)
        self.assertFalse(self.completed(job_id, size, version=2)["resumable"])
        probe, conditional, *rest = self.requests(path)
        self.assertEqual(probe["range"], PROBE)
        self.assertEqual(conditional["if_range"], probe["etag"])
        self.assertNotEqual(conditional["etag"], probe["etag"])
        self.assertEqual(conditional["status"], 200)
        self.assertTrue(all(r["range"] is None and r["status"] == 200 for r in rest))

    def test_changed_validator_invalidates_paused_ranges(self):
        # Keep /change on v1 until after pausing, with the same URL and size on v2.
        version = 1
        self.origin.attempt = lambda method, path: version
        job_id = self.start_partial("change")
        self.action("pause", job_id)
        self.wait_job(job_id, "paused")
        self.remaining(job_id)
        old_tag = self.origin.requests[0]["etag"]
        before = len(self.origin.requests)
        version = 2
        self.configure()
        self.action("resume", job_id)
        self.completed(job_id, MULTIPART, version=2)
        probe, *segments = self.origin.requests[before:]
        self.assertNotEqual(probe["etag"], old_tag)
        self.assertEqual(len(segments), 4)
        self.assertTrue(all(r["if_range"] == probe["etag"] for r in segments))

    def test_reject_wrong_range_and_short_body(self):
        for route in ("wrong-range", "truncated"):
            with self.subTest(route=route):
                path = f"/{route}/{route}.bin?size=32777"
                job_id, = self.add(path)
                job = self.wait_job(job_id, "failed")
                self.assertTrue(job["error"])
                self.assertFalse((self.folder / job["name"]).exists())
                self.assertEqual([r["status"] for r in self.requests(path)], [206, 206])
                if route == "wrong-range":
                    self.assertIn("different bytes", job["error"])
                    self.assertEqual(job["done"], 0)

    def test_queue_reordering_controls_start_order(self):
        self.configure(concurrent=1)
        paths = [f"/no-range/{name}.bin?size=1025" for name in "abcd"]
        a, b, c, d = self.add(*paths, paused=True)
        for action, selected, order in (
            ("top", (d, b), [b, d, a, c]),
            ("down", (b, d), [a, b, d, c]),
            ("up", (d, c), [a, d, c, b]),
        ):
            self.assertEqual(self.action(action, *selected), 2)
            self.assertEqual([j["id"] for j in self.jobs()], order)
        self.assertEqual(self.origin.requests, [])
        self.assertEqual(self.action("resume_all"), 4)
        for job_id in (a, d, c, b):
            self.completed(job_id, 1025)
        self.assertEqual([r["path"] for r in self.origin.requests], [paths[i] for i in (0, 3, 2, 1)])

    def test_maximum_simultaneous_jobs(self):
        self.configure(concurrent=2)
        paths = [f"/no-range/{name}.bin?size=100" for name in "abc"]
        with self.origin.hold_responses(2) as ready:
            ids = self.add(*paths)
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.assertCountEqual([r["path"] for r in self.origin.requests], paths[:2])
            self.assertEqual([j["status"] for j in self.jobs()], ["connecting", "connecting", "queued"])
        for job_id in ids:
            self.completed(job_id, 100)
        self.assertEqual(self.origin.requests[-1]["path"], paths[2])

    def test_five_at_once_is_scoped_to_the_batch(self):
        self.configure(concurrent=3)
        paths = [f"/no-range/group-{n}.bin?size=100" for n in range(5)]
        with self.origin.hold_responses(5) as ready:
            ids = self.add(*paths, batch_limit=5)
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.assertCountEqual([r["path"] for r in self.origin.requests], paths)
            self.assertEqual([j["status"] for j in self.jobs()], ["connecting"] * 5)
            self.assertEqual(self.call("snapshot")["settings"]["concurrent"], 3)
        for job_id in ids:
            self.completed(job_id, 100)
        # Future jobs must still use three slots. Don't let the previous group
        # promote the entire queue to five.
        with self.origin.hold_responses(8) as ready:
            ordinary = self.add(*(p.replace("group-", "plain-") for p in paths))
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.assertEqual([j["status"] for j in self.jobs()[-5:]],
                             ["connecting"] * 3 + ["queued"] * 2)
        for job_id in ordinary:
            self.completed(job_id, 100)

    def test_batch_limit_survives_restart_and_leaves_other_slots_free(self):
        self.configure(concurrent=3)
        paths = [f"/no-range/serial-{n}.bin?size=88" for n in range(3)]
        serial = self.add(*paths, batch_limit=1, paused=True)
        others = self.add("/no-range/b.bin?size=88", "/no-range/c.bin?size=88", paused=True)
        self.stop()
        self.start()
        with self.origin.hold_responses(3) as ready:
            self.action("resume_all")
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.assertEqual([j["status"] for j in self.jobs()],
                             ["connecting", "queued", "queued", "connecting", "connecting"])
        for job_id in serial + others:
            self.completed(job_id, 88)

    def test_batch_boosts_cannot_stack_or_preempt(self):
        self.configure(concurrent=2)
        paths = [f"/no-range/parallel-{n}.bin?size=85" for n in range(9)]
        with self.origin.hold_responses(4) as ready:
            first = self.add(paths[0])
            one = self.add(*paths[1:5], batch_limit=4)
            two = self.add(*paths[5:], batch_limit=4)
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.assertEqual([j["status"] for j in self.jobs()],
                             ["connecting"] * 4 + ["queued"] * 5)
        for job_id in first + one + two:
            self.completed(job_id, 85)

    def test_batch_limit_validation_and_duplicate_links(self):
        url = self.origin.base_url + "/no-range/repeat.bin?size=100"
        for n in (0, 13):
            with self.assertRaisesRegex(AssertionError, "1 to 12"):
                self.call("add", input={"urls": url + "\n" + url + "2", "batch_limit": n})
        self.assertFalse(self.jobs())
        only, = self.call("add", input={"urls": url + "\n" + url + "#copy",
                                        "batch_limit": 5, "paused": True})
        self.assertNotIn("batch", self.call("target", id=only))
        self.assertFalse(self.origin.requests)

    def test_scheduled_job_waits_without_taking_a_slot(self):
        self.configure(concurrent=1)
        record = self.origin.record
        self.origin.record = lambda entry: record({**entry, "at": time.time_ns() // 1_000_000})
        due = time.time_ns() // 1_000_000 + 650
        later, = self.add("/no-range/later.bin?size=307", scheduled=due)
        self.assertEqual(self.call("target", id=later)["status"], "scheduled")
        immediate, = self.add("/no-range/now.bin?size=105")
        self.completed(immediate, 105)
        job = self.completed(later, 307)
        self.assertGreaterEqual(self.origin.requests[-1]["at"], due)
        self.assertIsNone(job["scheduled"])
        self.assertEqual([r["path"] for r in self.origin.requests],
                         ["/no-range/now.bin?size=105", "/no-range/later.bin?size=307"])

    def test_remove_paused_and_completed_jobs(self):
        partial = self.start_partial(auto_resume=False)
        self.stop()
        self.start()
        self.assertEqual(self.call("target", id=partial)["status"], "paused")
        self.remaining(partial)
        self.assertEqual(self.action("remove", partial), 1)
        self.assertFalse(self.staging(partial).exists())
        self.assertEqual(list(self.folder.iterdir()), [])
        finished, = self.add("/file/keep.bin?size=257")
        self.completed(finished, 257)
        self.assertEqual(self.action("remove", finished), 1)
        self.assertEqual(self.jobs(), [])
        self.stop()
        self.start()
        self.assertEqual(self.jobs(), [])
        self.assertEqual((self.folder / "keep.bin").read_bytes(), payload(257))


if __name__ == "__main__":
    unittest.main(verbosity=2)
