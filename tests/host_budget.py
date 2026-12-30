"""Exercise the shared range budget with the queue driver and loopback servers."""
from collections import Counter
import threading
import time
import unittest

if __package__:
    from . import test_queue as queue
else:
    import test_queue as queue


SIZE = 5 * 1024 * 1024 + 17


def ranges(server):
    return [r for r in server.requests if r["if_range"]]


class HostBudgetTests(queue.QueueTests):
    def expect_lanes(self, ids, expected):
        # Requests reach the origin before the next queue progress tick.
        deadline = time.monotonic() + 3
        while True:
            counts = sorted(self.call("target", id=i)["connections"] for i in ids)
            if counts == expected or time.monotonic() >= deadline:
                self.assertEqual(counts, expected)
                return
            time.sleep(0.02)

    def test_five_files_share_eight_lanes_while_another_site_progresses(self):
        self.configure(concurrent=6, connections=8)
        paths = [f"/range/group-{i}.bin?size={SIZE}" for i in range(5)]
        # Release the five capability probes together, independently of disk
        # or process launch speed. Only actual ranges should consume capacity.
        probes = threading.Barrier(5, timeout=5)

        def together(request):
            if not request.headers.get("If-Range"):
                probes.wait()

        self.origin.before_request = together
        with queue.fixture() as other, self.origin.hold_responses(8, segments=True) as ready:
            ids = self.add(*paths, batch_limit=5)
            self.assertTrue(ready.wait(7), self.origin.requests)
            other_url = other.base_url + f"/range/other.bin?size={SIZE}"
            extra, = self.call("add", input={"urls": other_url, "folder": str(self.folder)})
            self.completed(extra, SIZE)
            self.assertEqual(len(ranges(other)), 8)
            by_file = Counter(r["path"] for r in ranges(self.origin))
            self.assertCountEqual(by_file, paths)
            self.assertEqual(sorted(by_file.values()), [1, 1, 2, 2, 2])
            self.expect_lanes(ids, [1, 1, 2, 2, 2])
            for job_id, path in zip(ids, paths):
                job = self.call("target", id=job_id)
                self.assertEqual((job["connections"], job["assists"]), (by_file[path], 0))
        for job_id in ids:
            self.completed(job_id, SIZE)

    def test_redirects_share_the_destination_budget_and_settings_change_live(self):
        self.configure(connections=1)
        size = 17 * 1024 * 1024  # Three blocks even with an initial single lane.
        with queue.fixture() as source:
            def redirect(request):
                request._empty(302, Location=self.origin.base_url + request.path)
                return True

            source.before_request = redirect
            urls = [source.base_url + f"/file/first.bin?size={size}",
                    self.origin.base_url + f"/file/second.bin?size={size}"]
            with self.origin.hold_responses(4, segments=True) as ready:
                ids = self.call("add", input={"urls": "\n".join(urls)})
                for job_id in ids:
                    self.wait_job(job_id, "downloading")
                self.expect_lanes(ids, [0, 1])
                self.configure(connections=4)
                self.assertTrue(ready.wait(5), self.origin.requests)
                self.expect_lanes(ids, [2, 2])
                self.configure(connections=1)
            for job_id in ids:
                self.completed(job_id, size)
            self.assertEqual(len(ranges(self.origin)), 6)
            self.assertEqual(len(source.requests), 1)

    def test_pausing_releases_capacity_and_the_survivor_uses_all_slots(self):
        self.configure(connections=4)
        left = f"/range/left.bin?size={SIZE}"
        right = f"/range/right.bin?size={SIZE}"
        more = threading.Event()
        record = self.origin.record
        probes = threading.Barrier(2, timeout=5)

        def together(request):
            if not request.headers.get("If-Range"):
                probes.wait()

        def count(entry):
            record(entry)
            if len([r for r in ranges(self.origin) if r["path"] == left]) == 4:
                more.set()

        # This test exercises two simultaneous starts. Staggered arrivals
        # while a server holds all response headers are covered separately.
        self.origin.before_request = together
        self.origin.record = count
        with self.origin.hold_responses(4, segments=True) as ready:
            a, b = self.add(left, right)
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.origin.before_request = None
            self.expect_lanes([a, b], [2, 2])
            self.action("pause", b)
            self.wait_job(b, "paused")
            self.assertTrue(more.wait(5), self.origin.requests)
            self.expect_lanes([a], [4])
        self.completed(a, SIZE)
        self.action("resume", b)
        self.completed(b, SIZE)

    def test_stalled_headers_cannot_starve_a_later_file_on_the_same_site(self):
        self.configure(concurrent=2, connections=2, retries=0)
        slow = f"/range/stalled.bin?size={SIZE}"
        small = "/range/small.bin?size=16384"
        release = threading.Event()
        both = threading.Event()
        record = self.origin.record

        def hold_first_file(entry):
            record(entry)
            if entry["path"] == slow and entry["if_range"]:
                if len(ranges(self.origin)) >= 2:
                    both.set()
                release.wait(15)

        self.origin.record = hold_first_file
        try:
            a, = self.add(slow)
            self.assertTrue(both.wait(5))
            b, = self.add(small)
            self.completed(b, 16384)
            self.assertEqual(self.call("target", id=a)["done"], 0)
        finally:
            release.set()
        self.completed(a, SIZE)

    def test_stalled_body_lends_a_slot_and_keeps_the_written_prefix(self):
        self.configure(concurrent=2, connections=2, retries=0)
        slow = f"/range/interrupted.bin?size={SIZE}"
        release = threading.Event()
        body = queue.payload(SIZE)

        def send_prefix(request):
            validator = request.headers.get("If-Range")
            if request.path != slow or not validator or self.origin.attempt("GET", "hold") > 2:
                return False
            start, end = map(int, request.headers["Range"][6:].split("-"))
            request._headers(206, {
                "Content-Length": end - start + 1,
                "Content-Range": f"bytes {start}-{end}/{SIZE}",
                "ETag": validator,
            })
            cut = start + 256 * 1024
            request.wfile.write(body[start:cut])
            release.wait(15)
            request.wfile.write(body[cut:end + 1])
            return True

        self.origin.before_request = send_prefix
        try:
            a, = self.add(slow)
            self.wait_job(a, "downloading", min_done=256 * 1024)
            self.expect_lanes([a], [2])
            b, = self.add("/range/short.bin?size=16384")
            self.completed(b, 16384)
        finally:
            release.set()
        self.completed(a, SIZE)
        starts = [r["range"].split("-")[0] for r in ranges(self.origin) if r["path"] == slow]
        self.assertGreaterEqual(len(starts), 3)
        self.assertEqual(len(set(starts)), len(starts), starts)

    def test_late_file_can_borrow_a_live_range_without_restarting_the_first(self):
        self.configure(concurrent=2, connections=2, retries=0)
        left = f"/range/larger-first.bin?size={SIZE}"
        right = f"/range/late.bin?size={SIZE}"
        a, = self.add(left, speed_limit=128 * 1024)
        self.wait_job(a, "downloading", min_done=65536)
        self.expect_lanes([a], [2])
        b, = self.add(right, speed_limit=128 * 1024)
        self.wait_job(b, "downloading", min_done=4096)
        self.expect_lanes([a, b], [1, 1])
        self.assertGreaterEqual(self.call("target", id=a)["done"], 65536)
        self.call("file_limit", ids=[a, b], limit=0)
        self.completed(a, SIZE)
        self.completed(b, SIZE)
        # The surrendered range continues at its first unwritten byte.
        parts = [r["range"] for r in ranges(self.origin) if r["path"] == left]
        self.assertGreaterEqual(len(parts), 3)
        self.assertEqual(len(parts), len(set(parts)), parts)
        self.assertEqual(sum(r.startswith("bytes=0-") for r in parts), 1)

    def test_learned_server_limit_is_shared_by_subsequent_files(self):
        def throttle(request):
            if request.headers.get("If-Range") and self.origin.attempt("GET", "mixed") in (3, 4):
                request._empty(429)
                return True

        self.configure(connections=4, retries=1)
        self.origin.before_request = throttle
        first, = self.add(f"/range/busy.bin?size={SIZE}")
        self.completed(first, SIZE)
        before = len(ranges(self.origin))
        with self.origin.hold_responses(before + 2, segments=True) as ready:
            ids = self.add(*(f"/range/next-{i}.bin?size={SIZE}" for i in range(2)))
            self.assertTrue(ready.wait(5), self.origin.requests)
            for job_id in ids:
                self.wait_job(job_id, "downloading")
            self.expect_lanes(ids, [1, 1])
        for job_id in ids:
            self.completed(job_id, SIZE)


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(
        HostBudgetTests(name)
        for name in loader.getTestCaseNames(HostBudgetTests)
        if name in vars(HostBudgetTests)
    )


if __name__ == "__main__":
    unittest.main(verbosity=2)
