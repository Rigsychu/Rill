"""Adaptive HTTP range regressions. Run python -B tests/adaptive_transfers.py.

Use an isolated copy of the debug queue driver and one loopback origin per
test. Gates control which responses can finish. No throughput assertions.
"""

import json
import shutil
import tempfile
import threading
import time
import unittest
from contextlib import ExitStack
from pathlib import Path

if __package__:
    from . import test_queue as queue
    from .fixture import fixture, payload
else:
    import test_queue as queue
    from fixture import fixture, payload


MIB = 1024 * 1024
UNIT = 128 * 1024
# With two lanes the initial requests span one half each. With one lane,
# the 8 MiB block ceiling divides this same file into two sequential requests.
SIZE = 12 * MIB + 17
MID = (SIZE + 1) // 2
URL = f"/range/adaptive.bin?size={SIZE}"
ETAG = f'"rill-1-{SIZE}"'


def header(start, stop):
    return f"bytes={start}-{stop - 1}"


INITIAL = [header(0, MID), header(MID, SIZE)]


def interval(handler):
    start, end = handler.headers["Range"].removeprefix("bytes=").split("-")
    return int(start), int(end) + 1


def begin_range(handler, start, stop):
    # Use the fixture's own request recorder. The server may deliberately
    # send a short body, so never reuse one of these connections.
    handler.close_connection = True
    handler._headers(206, {
        "Content-Type": "application/octet-stream",
        "Content-Range": f"bytes {start}-{stop - 1}/{SIZE}",
        "Content-Length": stop - start,
        "Accept-Ranges": "bytes",
        "ETag": ETAG,
        "Connection": "close",
    })


class AdaptiveTransfers(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        root = tempfile.TemporaryDirectory(prefix="rill-adaptive-driver-")
        cls.addClassCleanup(root.cleanup)
        cls.driver = shutil.copy(queue.DRIVER, Path(root.name) / queue.DRIVER.name)
        cls.body = payload(SIZE)

    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="rill-adaptive-")))
        q = self.q = queue.QueueTests()
        q.driver = self.driver
        q.state = root / "state"
        q.folder = root / "downloads"
        q.folder.mkdir()
        q.origin = stack.enter_context(fixture())
        q.start()
        stack.callback(q.stop)
        self.release = threading.Event()
        stack.callback(self.release.set)

    def check_requests(self, expected, before=0):
        probe, *requests = self.q.origin.requests[before:]
        self.assertEqual((probe["path"], probe["range"], probe["if_range"]), (URL, queue.PROBE, None))
        self.assertEqual(probe["etag"], ETAG)
        self.assertCountEqual([r["range"] for r in requests], expected)
        for request in requests:
            self.assertEqual((request["path"], request["status"], request["if_range"]), (URL, 206, ETAG))

    def check_finished(self, job):
        result = self.q.wait_job(job, "completed")
        self.assertEqual((result["done"], result["total"]), (SIZE, SIZE))
        self.assertIsNone(result["error"])
        self.assertTrue((self.q.folder / result["name"]).read_bytes() == self.body, "File bytes differ")
        self.assertFalse(self.q.staging(job).exists())
        return result

    def slow_response(self, *, lanes=2, limit=0, finish="hold"):
        """Complete the fast block, then feed progress until a helper arrives."""
        q = self.q
        q.configure(connections=lanes, limit=limit, retries=0)
        # Splitting the *first* range appends the helper out of order. In the
        # one-lane case finish the first block to establish a fast baseline.
        left, right = (0, MID) if lanes == 2 else (MID, SIZE)
        healthy = SIZE - (right - left)
        enabled = lanes > 1 and not limit
        start_pulses = threading.Event()
        self.addCleanup(start_pulses.set)
        helper = threading.Event()
        original_held = threading.Event()
        helper_held = threading.Event()
        cursor = left
        split = None

        def serve(handler):
            nonlocal cursor, split
            if not handler.headers.get("If-Range"):
                return False
            start, stop = interval(handler)
            if stop != right:
                return False
            if start != left:
                split = start
                helper.set()
                if not enabled:
                    return False
                begin_range(handler, start, stop)
                handler.wfile.write(self.body[start:start + 5 * UNIT])
                helper_held.set()
                if self.release.wait(12) and finish == "full":
                    handler.wfile.write(self.body[start + 5 * UNIT:stop])
                return True  # Short response in the failed-helper case.

            begin_range(handler, start, stop)
            handler.wfile.write(self.body[start:start + 2 * UNIT])
            cursor += 2 * UNIT
            if not start_pulses.wait(8):
                return True
            # Advance through multiple sampling ticks. The helper request,
            # not a fixed delay, stops the original lane on an adaptive run.
            for _ in range(32 if enabled else 8):
                if self.release.is_set() or helper.wait(0.15):
                    break
                handler.wfile.write(self.body[cursor:cursor + UNIT])
                cursor += UNIT
            if not enabled:
                handler.wfile.write(self.body[cursor:stop])
                return True
            original_held.set()
            if self.release.wait(12) and finish != "hold" and split is not None:
                # The old response still promises the whole range. Distinct
                # bytes past the new boundary reveal any stale buffered write.
                handler.wfile.write(self.body[cursor:split] + bytes(stop - split))
            return True

        q.origin.before_request = serve
        job, = q.add(URL)
        q.wait_job(job, "downloading", min_done=healthy + 1)
        start_pulses.set()
        if not enabled:
            result = self.check_finished(job)
            self.assertFalse(helper.is_set(), q.origin.requests)
            self.assertEqual(result["assists"], 0)
            self.check_requests(INITIAL)
            return

        self.assertTrue(helper_held.wait(7), q.origin.requests)
        self.assertTrue(original_held.wait(3), q.origin.requests)
        self.assertTrue(cursor < split < MID - 5 * UNIT, (cursor, split))
        live = q.wait_job(job, "downloading", min_done=healthy + cursor + 1)
        self.assertEqual((live["assists"], live["connections"]), (1, 2))
        self.assertEqual(len(live["parts"]), 2)
        self.check_requests([*INITIAL, header(split, MID)])
        return job, split

    def checkpoint(self, job, split, *, stopped=None, original_finished=False):
        """Verify exact, ordered, gap-free coverage and each durable prefix."""
        stage = self.q.staging(job)
        plan = json.loads((stage / "ranges.json").read_text("utf-8"))
        self.assertEqual((plan["tag"], plan["total"]), (ETAG, SIZE))
        self.assertEqual([(s["start"], s["end"] + 1) for s in plan["spans"]],
                         [(0, split), (split, MID), (MID, SIZE)])
        first, suffix, healthy = plan["saved"]
        self.assertTrue(0 < first <= split)
        self.assertEqual(first == split, original_finished)
        self.assertTrue(0 < suffix < MID - split)
        self.assertEqual(healthy, SIZE - MID)
        if stopped is not None:
            self.assertEqual(stopped["done"], sum(plan["saved"]))
            self.assertAlmostEqual(stopped["parts"][0], (first + suffix) / MID, places=5)
            self.assertEqual(stopped["parts"][1], 1)
        self.assertFalse((self.q.folder / "adaptive.bin").exists())
        pending = []
        with (stage / "download.part").open("rb") as part:
            for span, saved in zip(plan["spans"], plan["saved"], strict=True):
                start, stop = span["start"], span["end"] + 1
                part.seek(start)
                self.assertTrue(part.read(saved) == self.body[start:start + saved], span)
                if start + saved < stop:
                    pending.append(header(start + saved, stop))
        return pending

    def resume(self, job, pending, *, paused=None, interrupted=False):
        q = self.q
        self.release.set()
        q.origin.before_request = None
        before = len(q.origin.requests)
        if paused is not None or interrupted:
            q.start()
        if not interrupted:
            if paused is not None:
                saved, = q.jobs()
                self.assertEqual((saved["id"], saved["status"], saved["done"]),
                                 (job, "paused", paused["done"]))
            self.assertEqual(q.action("resume", job), 1)
        self.check_finished(job)
        self.check_requests(pending, before)

    def test_original_response_cannot_overwrite_the_helpers_bytes(self):
        job, split = self.slow_response(finish="full")
        self.release.set()
        result = self.check_finished(job)
        self.assertEqual(result["assists"], 1)
        self.check_requests([*INITIAL, header(split, MID)])

    def test_pause_after_split_and_relaunch(self):
        job, split = self.slow_response()
        self.assertEqual(self.q.action("pause", job), 1)
        paused = self.q.wait_job(job, "paused")
        self.q.stop()
        pending = self.checkpoint(job, split, stopped=paused)
        self.resume(job, pending, paused=paused)

    def test_interrupted_split_restores_periodic_checkpoint(self):
        job, split = self.slow_response()
        path = self.q.staging(job) / "ranges.json"
        deadline = time.monotonic() + 7
        while True:
            try:
                plan = json.loads(path.read_text("utf-8"))
            except PermissionError:
                # Windows can deny a reader during atomic checkpoint replacement.
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.04)
                continue
            if len(plan["spans"]) == 3 and all(plan["saved"]):
                break
            self.assertLess(time.monotonic(), deadline, plan)
            time.sleep(0.04)
        # Kill only this test's driver. No graceful checkpoint is possible.
        self.q.stop(crash=True)
        pending = self.checkpoint(job, split)
        self.resume(job, pending, interrupted=True)

    def test_failed_helper_keeps_healthy_prefix_and_retries_only_its_remainder(self):
        job, split = self.slow_response(finish="short")
        self.release.set()
        failed = self.q.wait_job(job, "failed")
        self.assertTrue(failed["resumable"])
        self.assertRegex(failed["error"].lower(), "stopped sending data|connection closed")
        pending = self.checkpoint(job, split, stopped=failed, original_finished=True)
        self.assertEqual(len(pending), 1)
        self.resume(job, pending)

    def test_global_limiter_suppresses_helpers(self):
        self.slow_response(limit=64 * MIB)

    def test_one_lane_suppresses_helpers(self):
        self.slow_response(lanes=1)

    def test_stalled_tail_restarts_at_the_first_unwritten_byte(self):
        q = self.q
        q.configure(connections=2, retries=0)
        reassigned = threading.Event()
        rest = None

        def serve(handler):
            nonlocal rest
            if not handler.headers.get("If-Range"):
                return False
            start, stop = interval(handler)
            if stop != SIZE:
                return False
            if start == MID:
                begin_range(handler, start, stop)
                # Leave less than two minimum helper blocks, even with the
                # client's partial write buffer. Only a stall can reassign it.
                handler.wfile.write(self.body[start:stop - UNIT])
                self.release.wait(12)
                return True
            rest = start
            reassigned.set()
            self.release.wait(12)
            return False

        q.origin.before_request = serve
        job, = q.add(URL)
        self.assertTrue(reassigned.wait(8), q.origin.requests)
        live = q.wait_job(job, "downloading", min_done=SIZE - 2 * UNIT)
        self.assertEqual(live["parts"][0], 1)
        self.assertEqual(live["assists"], 0)
        self.assertEqual(rest, live["done"])
        self.assertTrue(SIZE - 2 * UNIT <= rest <= SIZE - UNIT)
        self.release.set()
        self.check_finished(job)
        self.check_requests([*INITIAL, header(rest, SIZE)])


if __name__ == "__main__":
    unittest.main(verbosity=2)
