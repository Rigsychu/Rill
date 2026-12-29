"""HTTP recovery against the real queue. Run python -B tests/test_recovery.py."""

import hashlib
import io
import json
import os
import threading
import time
import unittest
import zipfile

if __package__:
    from . import test_queue as queue
else:
    import test_queue as queue


SIGN_IN = b"<!doctype html><title>Sign in</title><p>Please sign in.</p>"


def partial_range(request, data, count):
    """Promise the complete range but send only its prefix before closing."""
    start, end = map(int, request.headers["Range"].removeprefix("bytes=").split("-"))
    request._headers(206, {
        "Content-Range": f"bytes {start}-{end}/{len(data)}",
        "Content-Length": end - start + 1,
        "ETag": request.headers["If-Range"], "Connection": "close",
    })
    request.close_connection = True
    request.wfile.write(data[start:min(start + count, end + 1)])


class RecoveryTests(queue.QueueTests):
    def test_pausing_single_stream_releases_unusable_bytes(self):
        job = self.start_partial("no-range")
        part = self.staging(job) / "download.part"
        self.assertGreater(part.stat().st_size, 0)
        self.assertEqual(self.action("pause", job), 1)
        paused = self.wait_job(job, "paused")
        self.assertFalse(paused["resumable"])
        self.assertEqual(paused["done"], 0)
        self.assertFalse(part.exists())
        self.configure()
        self.assertEqual(self.action("resume", job), 1)
        self.completed(job, queue.MULTIPART)

    @unittest.skipUnless(os.name == "nt", "requires Windows file sharing semantics")
    def test_removing_a_locked_partial_survives_a_crash(self):
        job = self.start_partial()
        self.assertEqual(self.action("pause", job), 1)
        self.wait_job(job, "paused")
        stage = self.staging(job)
        other = self.folder / ".rill-unrelated"
        other.mkdir()
        (other / "keep").write_bytes(b"untouched")
        with (stage / "download.part").open("rb"):
            self.assertEqual(self.action("remove", job), 1)
            state = self.call("snapshot")
            self.assertEqual(state["jobs"], [])
            self.assertIn("will retry", state["warning"])
            self.assertNotIn("cleanup", state)
            disk = json.loads((self.state / "queue.json").read_text())
            self.assertIsInstance(disk["cleanup"], str)
            self.assertNotIn(job, disk["cleanup"])
            self.stop(crash=True)
        self.assertTrue(stage.is_dir())
        self.start()
        self.assertEqual(self.jobs(), [])
        self.assertFalse(stage.exists())
        self.assertEqual((other / "keep").read_bytes(), b"untouched")
        self.stop()
        self.assertNotIn("cleanup", json.loads((self.state / "queue.json").read_text()))
        self.start()

    @unittest.skipUnless(os.name == "nt", "requires Windows file sharing semantics")
    def test_locked_removal_retries_while_idle(self):
        job = self.start_partial()
        self.action("pause", job)
        self.wait_job(job, "paused")
        stage = self.staging(job)
        with (stage / "download.part").open("rb"):
            self.assertEqual(self.action("remove", job), 1)
            self.assertTrue(stage.is_dir())
        deadline = time.monotonic() + 13
        while stage.exists() and time.monotonic() < deadline:
            time.sleep(.15)
        self.assertFalse(stage.exists())
        self.assertEqual(self.jobs(), [])

    def serve_html(self, page=SIGN_IN, *, attachment=False):
        headers = {"Content-Type": "text/html; charset=utf-8", "Content-Length": len(page)}
        if attachment:
            headers["Content-Disposition"] = "attachment; filename=actual.zip"

        def reply(request):
            request._headers(200, headers)
            request.wfile.write(page)
            return True

        self.origin.before_request = reply
        return page

    def test_pasted_zip_rejects_html_instead_of_saving_a_sign_in_page(self):
        self.serve_html()
        job, = self.add("/file/archive.zip")
        failed = self.wait_job(job, "failed")
        self.assertIn("web page", failed["error"])
        self.assertEqual(failed["done"], 0)
        self.assertFalse((self.folder / "archive.zip").exists())
        self.assertEqual([r["status"] for r in self.origin.requests], [200])

    def test_explicit_html_download_saves_the_page_unchanged(self):
        page = self.serve_html()
        job, = self.add("/file/page.html")
        finished = self.wait_job(job, "completed")
        self.assertEqual((finished["name"], finished["done"]), ("page.html", len(page)))
        self.assertEqual((self.folder / "page.html").read_bytes(), page)
        self.assertFalse(self.staging(job).exists())
        self.assertEqual([r["status"] for r in self.origin.requests], [200])

    def test_attachment_name_cannot_turn_a_sign_in_page_into_a_zip(self):
        self.serve_html(attachment=True)
        job, = self.add("/file/download.zip")
        failed = self.wait_job(job, "failed")
        self.assertIn("web page", failed["error"])
        self.assertFalse(any(path.is_file() for path in self.folder.iterdir()))

    def test_valid_zip_attachment_with_mislabeled_html_type(self):
        buf = io.BytesIO()
        contents = queue.payload(8193)
        with zipfile.ZipFile(buf, "w") as archive:
            archive.writestr(zipfile.ZipInfo("sample.bin"), contents)
        data = buf.getvalue()
        self.assertTrue(data.startswith(b"PK\x03\x04"))
        self.serve_html(data, attachment=True)
        job, = self.add("/file/download.zip")
        saved = self.wait_job(job, "completed")
        self.assertEqual((saved["name"], saved["done"]), ("actual.zip", len(data)))
        output = self.folder / "actual.zip"
        self.assertEqual(output.read_bytes(), data)
        with zipfile.ZipFile(output) as archive:
            self.assertEqual(archive.read("sample.bin"), contents)
        self.assertFalse(self.staging(job).exists())

    def rotating_link(self, *, expire_first=False):
        """The submitted URL stays fixed while each probe gets a fresh signed URL."""
        source = f"/shared/resume.bin?size={queue.MULTIPART}"
        target = f"/file/resume.bin?size={queue.MULTIPART}&X-Amz-Signature="

        def redirect(request):
            if request.path == source:
                generation = self.origin.attempt(request.command, source)
                request._empty(302, Location=target + str(generation))
                return True
            if expire_first and request.path == target + "1" and request.headers.get("If-Range"):
                request._empty(403)
                return True

        self.origin.before_request = redirect
        return source, target + "1", target + "2"

    def test_rotating_signature_keeps_paused_bytes(self):
        source, original, refreshed = self.rotating_link()
        job = self.start_partial("shared")
        self.action("pause", job)
        paused = self.wait_job(job, "paused")
        saved, remaining = self.remaining(job)
        self.assertEqual(paused["done"], saved)
        self.configure()
        self.action("resume", job)
        self.completed(job, queue.MULTIPART)

        self.assertEqual([r["range"] for r in self.requests(source)], [queue.PROBE] * 2)
        probe, *segments = self.requests(refreshed)
        self.assertEqual(probe["range"], queue.PROBE)
        self.assertEqual(probe["etag"], self.requests(original)[0]["etag"])
        self.assertCountEqual([r["range"] for r in segments], remaining)
        for segment in segments:
            self.assertEqual((segment["status"], segment["if_range"]), (206, probe["etag"]))

    def test_expired_redirect_reprobes_the_original_link(self):
        source, expired, refreshed = self.rotating_link(expire_first=True)
        self.configure(retries=1, connections=1)
        job, = self.add(source)
        self.completed(job, queue.MULTIPART)

        self.assertEqual([r["range"] for r in self.requests(source)], [queue.PROBE] * 2)
        self.assertEqual([r["status"] for r in self.requests(expired)], [206, 403])
        probe, segment = self.requests(refreshed)
        self.assertEqual(probe["range"], queue.PROBE)
        self.assertEqual((segment["status"], segment["if_range"]), (206, probe["etag"]))

    def test_refreshed_redirect_still_downloads_in_parallel(self):
        source, expired, refreshed = self.rotating_link(expire_first=True)
        digest = hashlib.sha256(queue.payload(queue.MULTIPART)).hexdigest()
        self.configure(retries=1, connections=4)
        job, = self.add(source, sha256=digest)
        self.wait_job(job, "retrying")
        refused = [r for r in self.requests(expired) if r["if_range"]]
        self.assertTrue(refused and all(r["status"] == 403 for r in refused))
        # Every lane on the expired URL failed. Prove two overlap on the refreshed URL.
        with self.origin.hold_responses(len(refused) + 2, segments=True) as ready:
            self.assertTrue(ready.wait(5), self.requests(refreshed))
            self.assertGreaterEqual(self.wait_job(job, "downloading")["connections"], 2)
        finished = self.completed(job, queue.MULTIPART)
        self.assertEqual(finished["sha256"], digest)
        self.assertEqual([r["range"] for r in self.requests(source)], [queue.PROBE] * 2)
        probe, *segments = self.requests(refreshed)
        self.assertGreaterEqual(len(segments), 2)
        for r in segments:
            self.assertEqual((r["status"], r["if_range"]), (206, probe["etag"]))

    def test_direct_forbidden_segment_is_not_an_expired_redirect(self):
        def refuse(request):
            if request.headers.get("If-Range"):
                request._empty(403)
                return True

        self.origin.before_request = refuse
        self.configure(retries=1, connections=1)
        job, = self.add("/file/private.bin?size=65539")
        self.assertIn("403", self.wait_job(job, "failed")["error"])
        self.assertEqual([r["status"] for r in self.origin.requests], [206, 403])
        self.assertFalse((self.folder / "private.bin").exists())

    def test_parallel_403_keeps_the_good_segment_and_retries_one_at_a_time(self):
        def limit_connections(request):
            if request.headers.get("If-Range"):
                n = self.origin.attempt("GET", "segments")
                if 2 <= n <= 4:
                    request._empty(403)
                    return True

        self.origin.before_request = limit_connections
        self.configure(retries=1, connections=4)
        # Hold all four requests in flight to make the initial overload deterministic.
        with self.origin.hold_responses(4, segments=True) as ready:
            job, = self.add(f"/file/limited.bin?size={queue.MULTIPART}")
            self.assertTrue(ready.wait(5), self.origin.requests)
        self.wait_job(job, "retrying")
        saved, remaining = self.remaining(job)
        self.assertGreaterEqual(saved, 512 * 1024)
        self.assertEqual(len(remaining), 3)
        with self.origin.hold_responses(5, segments=True) as ready:
            self.assertTrue(ready.wait(5), self.origin.requests)
            self.assertEqual(self.wait_job(job, "downloading")["connections"], 1)
        self.completed(job, queue.MULTIPART)
        segments = [r for r in self.origin.requests if r["if_range"]]
        self.assertCountEqual([r["status"] for r in segments[:4]], [206, 403, 403, 403])
        self.assertCountEqual([r["range"] for r in segments[4:]], remaining)
        self.assertTrue(all(r["status"] == 206 for r in segments[4:]))

    def test_next_job_remembers_a_host_limit_until_user_changes_connections(self):
        def limit(request):
            if request.headers.get("If-Range"):
                n = self.origin.attempt("GET", "mixed")
                if n in (3, 4):
                    request._empty(429)
                    return True

        self.origin.before_request = limit
        self.configure(retries=1, connections=4)
        first, = self.add(f"/file/busy.bin?size={queue.MULTIPART}")
        self.completed(first, queue.MULTIPART)
        for name, expected in [("remembered", 2), ("new-setting", 3)]:
            if name == "new-setting":
                self.configure(retries=1, connections=3)
            path = f"/file/{name}.bin?size={queue.MULTIPART}"
            job, = self.add(path)
            self.completed(job, queue.MULTIPART)
            self.assertEqual(len([r for r in self.requests(path) if r["if_range"]]), expected)

    @unittest.skipUnless(os.name == "nt", "requires Windows file sharing semantics")
    def test_retry_locked_single_stream_rename_without_another_get(self):
        data = queue.payload(131099)
        release = threading.Event()

        def single_stream(request):
            request._headers(200, {
                "Content-Type": "application/octet-stream", "Content-Length": len(data),
                "Accept-Ranges": "none",
            })
            if release.wait(5):
                request.wfile.write(data)
            else:
                request.close_connection = True
            return True

        self.origin.before_request = single_stream
        try:
            job, = self.add("/no-range/locked.bin")
            self.wait_job(job, "downloading")
            part = self.staging(job) / "download.part"
            # CPython's Windows file open shares reads and writes, but not delete/rename.
            with part.open("rb") as held:
                release.set()
                failed = self.wait_job(job, "failed")
                self.assertIn("Cannot save the finished download", failed["error"])
                self.assertFalse(failed["resumable"])
                self.assertEqual(held.read(), data)
                self.assertTrue((self.staging(job) / "publish.json").is_file())
                self.assertFalse((self.folder / "locked.bin").exists())
        finally:
            release.set()
        self.assertEqual(self.action("resume", job), 1)
        self.assertEqual(self.completed(job, len(data))["name"], "locked.bin")
        self.assertEqual([(r["method"], r["status"]) for r in self.origin.requests], [("GET", 200)])

    def interrupt_first_two_segments(self, send_bytes):
        data = queue.payload(queue.MULTIPART)

        def interrupt(request):
            if request.headers.get("If-Range") and self.origin.attempt("GET", "segments") <= 2:
                partial_range(request, data, send_bytes)
                return True

        self.origin.before_request = interrupt
        self.configure(connections=1, retries=1)
        job, = self.add(f"/file/interrupted.bin?size={len(data)}")
        return job

    def test_substantial_range_progress_renews_the_retry_budget(self):
        # Leave room for buffered bytes that may have arrived but weren't saved.
        job = self.interrupt_first_two_segments(768 * 1024)
        self.completed(job, queue.MULTIPART)
        segments = [r for r in self.origin.requests if r["if_range"]]
        self.assertEqual(len(segments), 3)
        spans = [tuple(map(int, r["range"].removeprefix("bytes=").split("-"))) for r in segments]
        self.assertEqual(spans[0][0], 0)
        self.assertTrue(all(end == queue.MULTIPART - 1 for _, end in spans))
        for previous, current in zip(spans, spans[1:]):
            self.assertGreaterEqual(current[0] - previous[0], 512 * 1024)

    def test_no_progress_exhausts_the_retry_budget(self):
        job = self.interrupt_first_two_segments(0)
        failed = self.wait_job(job, "failed")
        self.assertEqual(failed["done"], 0)
        self.assertTrue(failed["error"])
        self.assertFalse((self.folder / "interrupted.bin").exists())
        segments = [r["range"] for r in self.origin.requests if r["if_range"]]
        self.assertEqual(segments, [f"bytes=0-{queue.MULTIPART - 1}"] * 2)

    def test_loopback_outage_keeps_checkpoint_and_restores_parallel_downloads(self):
        data = queue.payload(queue.MULTIPART)
        disconnect = threading.Event()

        def partial(request):
            # No idle keep-alive socket should survive the listener shutdown.
            request.close_connection = True
            if request.headers.get("If-Range"):
                partial_range(request, data, 320 * 1024)
                disconnect.wait(6)
                return True

        port = self.origin.server_port
        self.origin.before_request = partial
        self.configure(connections=4, retries=1)
        try:
            with self.origin.hold_responses(4, segments=True) as ready:
                job, = self.add(f"/file/outage.bin?size={len(data)}")
                self.assertTrue(ready.wait(5), self.origin.requests)
            active = self.wait_job(job, "downloading", min_done=512 * 1024)
            self.assertEqual(active["connections"], 4)
            self.origin.shutdown()
            self.origin.server_close()
            until = time.monotonic() + 8.5
        finally:
            disconnect.set()

        self.wait_job(job, "retrying")
        saved, remaining = self.remaining(job)
        self.assertGreaterEqual(saved, 512 * 1024)
        self.assertEqual(len(remaining), 4)
        time.sleep(max(0, until - time.monotonic()))
        self.assertEqual(self.remaining(job), (saved, remaining))
        # Only the test server is offline. Reopen the identical loopback URL.
        with queue.fixture(port) as restored:
            self.origin = restored
            with self.origin.hold_responses(2, segments=True) as ready:
                self.assertTrue(ready.wait(8), (restored.requests, self.call("target", id=job)))
                resumed = self.wait_job(job, "downloading")
                self.assertEqual(resumed["done"], saved)
                self.assertGreaterEqual(resumed["connections"], 2)
            self.check_resumed(job, 0, remaining)

    def test_transient_full_response_preserves_other_segments(self):
        def ignore_range_once(request):
            tag = request.headers.get("If-Range")
            if tag and self.origin.attempt("GET", "segments") == 1:
                # Keep Range and If-Range in the log, even though this reply ignores them.
                request._headers(200, {
                    "Content-Type": "application/octet-stream",
                    "Content-Length": queue.MULTIPART, "ETag": tag,
                })
                request.wfile.write(queue.payload(queue.MULTIPART))
                return True

        self.origin.before_request = ignore_range_once
        self.configure(retries=1, connections=4)
        job, = self.add(f"/file/burst.bin?size={queue.MULTIPART}")
        completed = self.completed(job, queue.MULTIPART)
        self.assertTrue(completed["resumable"])
        self.assertTrue(all(r["range"] for r in self.origin.requests), self.origin.requests)
        segments = [r for r in self.origin.requests if r["if_range"]]
        ignored, = [r for r in segments if r["status"] == 200]
        self.assertEqual(ignored["etag"], ignored["if_range"])
        successful = [r["range"] for r in segments if r["status"] == 206]
        self.assertIn(ignored["range"], successful)
        self.assertEqual(len(successful), 4)
        self.assertEqual(len(set(successful)), 4)

    def test_connection_closed_before_probe_headers_retries_once(self):
        dropped = []

        def close_once(request):
            if not dropped:
                dropped.append(request.headers.get("Range"))
                request.close_connection = True
                return True

        self.origin.before_request = close_once
        self.configure(retries=1)
        job, = self.add("/file/reconnect.bin?size=65539")
        self.completed(job, 65539)
        self.assertEqual(dropped, [queue.PROBE])
        self.assertEqual([r["range"] for r in self.origin.requests], [queue.PROBE, "bytes=0-65538"])


def load_tests(loader, tests, pattern):
    # Reuse the queue harness without running its original tests twice.
    return unittest.TestSuite(
        RecoveryTests(name)
        for name in loader.getTestCaseNames(RecoveryTests)
        if name in vars(RecoveryTests)
    )


if __name__ == "__main__":
    unittest.main(verbosity=2)
