"""Drive three loopback origins with event gates. Run python -B tests/mirror_selection.py."""

import hashlib
import threading
import unittest

if __package__:
    from . import test_queue as queue
    from .fixture import fixture, payload
    from .mirrors_recovery import body, large, offsets
else:
    import test_queue as queue
    from fixture import fixture, payload
    from mirrors_recovery import body, large, offsets


MIB = 1024 * 1024
# Three connections split this file into six ranges. Raising the limit to
# four can start another range before any of the original requests finish.
SIZE = 27 * MIB
DATA = memoryview(payload(SIZE))
DIGEST = hashlib.sha256(DATA).hexdigest()
PATH = f"/file/selection.bin?size={SIZE}"
TAG = f'"rill-1-{SIZE}"'


def begin(request, start, end):
    request.close_connection = True
    request._headers(206, {
        "Content-Range": f"bytes {start}-{end}/{SIZE}",
        "Content-Length": end - start + 1,
        "ETag": TAG,
        "Connection": "close",
    })


class Tests(queue.QueueTests):
    def test_additional_connection_uses_observed_progress_before_first_completion(self):
        with fixture() as slow, fixture() as fast:
            # Explicit links stay useful with automatic discovery disabled.
            self.configure(connections=3, auto_mirrors=False)
            send_fast, extra, finish = (threading.Event() for _ in range(3))
            # Leave room for up to 128 KiB buffered per connection.
            prefix = 384 * 1024

            def serve(request):
                start, end = offsets(request)
                if end - start <= 4096:
                    return  # Allow ordinary probes and sample validation.
                begin(request, start, end)
                if request.server.attempt("GET", "payload") > 1:
                    extra.set()
                    cut = start
                elif request.server is fast:
                    send_fast.wait(10)
                    cut = start + 3 * MIB
                else:
                    cut = start + prefix
                request.wfile.write(DATA[start:cut])
                finish.wait(10)
                request.wfile.write(DATA[cut:end + 1])
                return True

            for server in (self.origin, slow, fast):
                server.before_request = serve
            try:
                job, = self.add(PATH, mirrors=[slow.base_url + PATH, fast.base_url + PATH],
                                sha256=DIGEST)
                # Each slow lane must have committed at least 128 KiB to
                # qualify for a measured rate. Leave all three requests open.
                self.wait_job(job, "downloading", min_done=prefix + 128 * 1024)
                send_fast.set()
                self.wait_job(job, "downloading", min_done=2 * prefix + 2 * MIB)
                self.configure(connections=4, auto_mirrors=False)
                self.assertTrue(extra.wait(5), "No new range after the connection limit increased")
                self.assertEqual([len(large(s)) for s in (self.origin, slow, fast)], [1, 1, 2])
            finally:
                send_fast.set()
                finish.set()
            result = self.completed(job, SIZE)
            self.assertEqual((result["matched_mirrors"], result["sha256"]), (2, DIGEST))

    def test_two_inflight_failures_retire_one_source_and_keep_both_prefixes(self):
        with fixture() as broken, fixture() as healthy:
            self.configure(connections=6, retries=0)
            release = threading.Event()
            prefix = 384 * 1024

            def serve(request):
                start, end = offsets(request)
                if end - start <= 4096:
                    return
                if request.server is broken:
                    begin(request, start, end)
                    request.wfile.write(DATA[start:start + prefix])
                    release.wait(10)
                    return True  # Close with a short body on both connections.
                release.wait(10)
                return body(request, DATA, tag=TAG)

            for server in (self.origin, broken, healthy):
                server.before_request = serve
            try:
                job, = self.add(PATH, mirrors=[broken.base_url + PATH, healthy.base_url + PATH],
                                sha256=DIGEST)
                # Only the broken source has sent any data. More than one
                # prefix proves both its requests made progress before failure.
                self.wait_job(job, "downloading", min_done=prefix + 1)
                self.assertEqual(len(large(broken)), 2)
            finally:
                release.set()
            result = self.completed(job, SIZE)
            self.assertEqual(result["sha256"], DIGEST)
            self.assertEqual(len(large(broken)), 2, "A retired mirror got another request")
            survivors = large(self.origin) + large(healthy)
            for failed in large(broken):
                start, end = map(int, failed["range"][6:].split("-"))
                replacements = [r for r in survivors if r["range"].endswith(f"-{end}")]
                self.assertEqual(len(replacements), 1)
                resumed = int(replacements[0]["range"][6:].split("-")[0])
                self.assertTrue(start < resumed <= start + prefix, (failed, replacements))


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(Tests(name) for name in loader.getTestCaseNames(Tests) if name in vars(Tests))


if __name__ == "__main__":
    unittest.main(verbosity=2)
