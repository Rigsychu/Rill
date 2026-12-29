"""Exercise real segmented, browser capture and replacement-link queue behavior on loopback."""

import hashlib
import json
import threading
import unittest
import uuid

if __package__:
    from . import test_queue as queue
    from .fixture import fixture, payload
else:
    import test_queue as queue
    from fixture import fixture, payload

SIZE = 4 * 1024 * 1024 + 19
DATA = payload(SIZE)
DIGEST = hashlib.sha256(DATA).hexdigest()
PATH = f"/file/data.bin?size={SIZE}"
TAG = f'"rill-1-{SIZE}"'


def offsets(request):
    return tuple(map(int, request.headers["Range"].removeprefix("bytes=").split("-")))


def body(request, data=DATA, *, tag=TAG):
    a, b = offsets(request)
    request._headers(206, {
        "Content-Range": f"bytes {a}-{b}/{len(data)}",
        "Content-Length": b - a + 1,
        "ETag": tag,
    })
    request.wfile.write(data[a:b + 1])
    return True


def large(origin):
    return [r for r in origin.requests if r["range"] and
            (lambda a, b: b - a > 4096)(*map(int, r["range"][6:].split("-")))]


class Tests(queue.QueueTests):
    def reject(self, cmd, **fields):
        print(json.dumps({"cmd": cmd, **fields}), file=self.proc.stdin, flush=True)
        reply = json.loads(self.proc.stdout.readline())
        self.assertFalse(reply["ok"])
        return reply["error"]

    def test_simultaneous_mirrors_are_bound_to_their_own_validator(self):
        with fixture() as other:
            # Require a segment to be in flight on both servers before either
            # response is allowed to deliver payload bytes.
            primary, mirror = threading.Event(), threading.Event()
            overlap = threading.Event()

            def serve(request):
                a, b = offsets(request)
                first = request.server == self.origin
                if b - a > 4096:
                    (primary if first else mirror).set()
                    if (mirror if first else primary).wait(2):
                        overlap.set()
                return body(request, tag=TAG if first else '"independent-etag"')

            self.origin.before_request = other.before_request = serve
            job, = self.add(PATH, mirrors=[other.base_url + PATH], sha256=DIGEST)
            result = self.completed(job, SIZE)
            self.assertTrue(overlap.is_set())
            self.assertEqual(result["sha256"], DIGEST)
            self.assertEqual(result["matched_mirrors"], 1)
            for host, tag in [(self.origin, TAG), (other, '"independent-etag"')]:
                self.assertTrue(large(host))
                self.assertTrue(all(r["if_range"] == tag for r in large(host)))

    def test_unmatched_and_non_range_mirrors_never_supply_data(self):
        with fixture() as other:
            def serve(request):
                if "different-tag" in request.path:
                    return body(request, tag='"different-version"')
                if "different-content" in request.path:
                    return body(request, b"!" * SIZE)
            other.before_request = serve
            mirrors = [other.base_url + suffix for suffix in (
                PATH + "&different-tag", PATH + "&different-content",
                "/file/wrong.bin?size=9000000", f"/no-range/other.bin?size={SIZE}")]
            job, = self.add(PATH, mirrors=mirrors)
            self.assertEqual(self.completed(job, SIZE)["matched_mirrors"], 0)
            self.assertFalse(large(other))
            self.assertEqual(len([r for r in other.requests if r["range"] == queue.PROBE]), 4)

    def test_mirror_failure_reassigns_only_unwritten_bytes(self):
        with fixture() as other:
            def serve(request):
                a, b = offsets(request)
                if b - a <= 4096:
                    return
                request._headers(206, {
                    "Content-Range": f"bytes {a}-{b}/{SIZE}", "Content-Length": b-a+1,
                    "ETag": TAG, "Connection": "close",
                })
                request.close_connection = True
                request.wfile.write(DATA[a:a + 256*1024])
                return True
            other.before_request = serve
            job, = self.add(PATH, mirrors=[other.base_url + PATH])
            self.assertEqual(self.completed(job, SIZE)["matched_mirrors"], 1)
            missing = large(other)
            self.assertTrue(missing)
            for entry in missing:
                start, end = map(int, entry["range"][6:].split("-"))
                retry = [r for r in large(self.origin) if r["range"].endswith(f"-{end}")]
                self.assertEqual(len(retry), 1)
                resumed = int(retry[0]["range"][6:].split("-")[0])
                self.assertTrue(start < resumed <= start + 256*1024, (entry, retry))

    def test_unsampled_corruption_retries_original_then_verifies_it(self):
        self.configure(retries=1)
        with fixture() as other:
            changed = bytearray(DATA)
            for start in range(64 * 1024, SIZE - 4096, 128 * 1024):
                changed[start] ^= 1
            def serve(request):
                a, b = offsets(request)
                if b - a > 4096:
                    return body(request, changed)
            other.before_request = serve
            job, = self.add(PATH, mirrors=[other.base_url + PATH], sha256=DIGEST)
            result = self.completed(job, SIZE)
            self.assertEqual(result["sha256"], DIGEST)
            self.assertEqual(result["matched_mirrors"], 0)
            self.assertEqual(sum(r["range"] == queue.PROBE for r in self.origin.requests), 2)
            self.assertEqual(sum(r["range"] == queue.PROBE for r in other.requests), 1)
            self.assertEqual(len(list(self.folder.iterdir())), 1)

    def test_mirror_input_restrictions(self):
        def rejected(original, values):
            self.reject("add", input={"urls": original, "mirrors": values})
        root = self.origin.base_url
        rejected(root + PATH, [root + PATH])
        rejected(root + PATH, [root + PATH + "&copy"] * 2)
        rejected(root + PATH, [root + PATH + str(i) for i in range(5)])
        rejected("https://example.test/a.zip", [root + PATH])
        rejected(root + PATH, ["file:///example.bin"])
        rejected(root + PATH, ["https://user:pass@example.test/a.zip"])
        rejected(root + PATH + "\n" + root + PATH + "&b", [root + PATH + "&copy"])
        self.assertEqual(self.jobs(), [])
        self.assertEqual(self.origin.requests, [])

    def partial(self):
        self.configure(limit=1024*1024)
        job, = self.add(PATH + "&signature=old")
        self.wait_job(job, "downloading", min_done=65536)
        self.action("pause", job)
        paused = self.wait_job(job, "paused")
        self.configure()
        return job, paused

    def test_refresh_after_restart_resumes_the_identical_partial(self):
        job, paused = self.partial()
        self.stop()
        self.start()
        url = self.origin.base_url + PATH + "&signature=fresh"
        self.assertEqual(self.call("renew_link", id=job, url=url), [job])
        result = self.completed(job, SIZE)
        self.assertEqual(result["url"], url)
        ranges = [r["range"] for r in large(self.origin) if "fresh" in r["path"]]
        remaining = sum((lambda a, b: b - a + 1)(*map(int, value[6:].split("-"))) for value in ranges)
        self.assertEqual(remaining + paused["done"], SIZE)
        self.assertEqual(len(self.jobs()), 1)

    def test_rejected_replacement_keeps_checkpoint_and_old_url(self):
        job, paused = self.partial()
        side = self.staging(job) / "ranges.json"
        before = side.read_bytes()

        def serve(request):
            if "corrupt" in request.path:
                return body(request, b"X" * SIZE)
            if "version" in request.path:
                return body(request, tag='"changed"')
        self.origin.before_request = serve
        for path in [PATH.replace("data.bin", "other.bin"), PATH + "&version",
                     "/file/data.bin?size=789009", PATH + "&corrupt"]:
            self.reject("renew_link", id=job, url=self.origin.base_url + path)
            self.assertEqual(side.read_bytes(), before)
            self.assertEqual(self.call("target", id=job), paused)
        self.action("resume", job)
        self.completed(job, SIZE)

    def test_a_change_between_link_check_and_resume_does_not_truncate(self):
        job, paused = self.partial()
        side = self.staging(job) / "ranges.json"
        before = side.read_bytes()
        def change(request):
            if "fresh" in request.path and request.headers["Range"] == queue.PROBE:
                if self.origin.attempt("GET", "generation") > 1:
                    return body(request, tag='"changed"')
        self.origin.before_request = change
        self.call("renew_link", id=job, url=self.origin.base_url + PATH + "&signature=fresh")
        failed = self.wait_job(job, "failed")
        self.assertEqual(failed["done"], paused["done"])
        self.assertEqual(side.read_bytes(), before)
        self.assertIn("progress was kept", failed["error"])
        self.origin.before_request = None
        self.action("resume", job)
        self.completed(job, SIZE)

    def test_a_new_capture_renews_only_an_expired_browser_transfer(self):
        old, new = (str(uuid.uuid4()) for _ in range(2))
        def capture(ticket, query):
            return self.call("browser_capture", ticket=ticket, url=self.origin.base_url + PATH + query, size=SIZE)
        def expire(request):
            if "old" in request.path and request.headers.get("If-Range"):
                start, _ = offsets(request)
                if start:
                    request._empty(403)
                    return True
        self.origin.before_request = expire
        self.assertEqual(capture(old, "&token=old"), [old])
        failed = self.wait_job(old, "failed")
        self.assertTrue(failed["expired"])
        self.assertTrue(0 < failed["done"] < SIZE)
        self.assertEqual(capture(new, "&token=new"), [old])
        self.completed(old, SIZE)
        self.stop()
        self.start()
        self.assertTrue(self.call("browser_receipt", ticket=new))
        self.assertTrue(self.call("browser_receipt", ticket=old))
        self.assertEqual(capture(new, "&token=new"), [old])
        self.assertEqual(len(self.jobs()), 1)
        self.assertFalse(any(r["range"].startswith("bytes=0-") and "new" in r["path"] for r in large(self.origin)))

    def test_paused_browser_download_never_restarts_from_another_capture(self):
        self.configure(limit=1024*1024)
        old, new = (str(uuid.uuid4()) for _ in range(2))
        def capture(ticket):
            return self.call("browser_capture", ticket=ticket, url=self.origin.base_url + PATH + "&sig=" + ticket, size=SIZE)
        self.assertEqual(capture(old), [old])
        self.wait_job(old, "downloading", min_done=65536)
        self.action("pause", old)
        paused = self.wait_job(old, "paused")
        self.configure()
        self.assertEqual(capture(new), [new])
        self.wait_job(new, "completed")
        self.assertEqual(self.call("target", id=old), paused)


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(Tests(name) for name in loader.getTestCaseNames(Tests) if name in vars(Tests))


if __name__ == "__main__":
    unittest.main(verbosity=2)
