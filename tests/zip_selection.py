"""Run python -B tests/zip_selection.py after building the debug queue driver.

Use private queues, synthetic ZIPs and a loopback-only byte-range origin.
"""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler
import io
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from zipfile import ZIP_BZIP2, ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo

if __package__:
    from .fixture import LoopbackServer, _parse_range, payload
    from .test_queue import DRIVER
else:
    from fixture import LoopbackServer, _parse_range, payload
    from test_queue import DRIVER


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        test = self.server.test
        data = test.archive
        match = self.headers.get("If-Range")
        if "Range" not in self.headers:
            test.requests.append((0, len(data), None))
            self.send_error(400)
            return
        start, end = _parse_range(self.headers["Range"], len(data))
        test.requests.append((start, end, match))
        if test.reject_suffix and self.headers["Range"].startswith("bytes=-"):
            self.send_error(416)
            return
        if test.range_cap and end - start > test.range_cap[0]:
            _, status, retry = test.range_cap
            self.send_response(status)
            if retry is not None:
                self.send_header("Retry-After", retry)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if test.redirect and self.path.startswith("/package.zip?"):
            self.send_response(302)
            self.send_header("Location", test.redirect)
            self.end_headers()
            return
        if test.ignore:
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            return
        self.send_response(206)
        first = start + 1 if test.wrong_range == start else start
        self.send_header("Content-Range", f"bytes {first}-{end - 1}/{len(data)}")
        self.send_header("Content-Length", str(end - start))
        if test.tag is not None:
            self.send_header("ETag", '"changed"' if test.changed_at == start else test.tag)
        if test.modified:
            self.send_header("Last-Modified", test.modified)
        self.end_headers()
        if test.interrupt and end - start > 65536:
            test.interrupt = False
            end = start + 65536
        try:
            self.wfile.write(data[start:end])
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            pass


def compact_selection():
    entries = [(f"files/{i}.bin", payload(1024 + i, i + 1), (ZIP_STORED, ZIP_DEFLATED)[i % 2])
               for i in range(12)]
    return entries, [i for i in range(12) if i not in (2, 9)]


class ZipSelection(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="rill-zip-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.folder = self.root / "files"
        self.folder.mkdir()
        self.state = self.root / "state"
        self.driver = shutil.copy(DRIVER, self.root / Path(DRIVER).name)
        self.requests = []
        self.tag = '"archive-v1"'
        self.modified = None
        self.redirect = self.changed_at = self.wrong_range = None
        self.ignore = self.interrupt = self.reject_suffix = False
        self.range_cap = None
        self.server = LoopbackServer(("127.0.0.1", 0), Handler)
        self.server.test = self
        self.url = f"http://127.0.0.1:{self.server.server_port}/package.zip?signed=private"
        server = threading.Thread(target=self.server.serve_forever, args=(0.02,), daemon=True)
        server.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    @contextmanager
    def running(self, **settings):
        env = {**os.environ, "RILL_DATA_DIR": str(self.state), "NO_PROXY": "*",
               "TEMP": str(self.root), "TMP": str(self.root), "TMPDIR": str(self.root),
               "HOME": str(self.root), "XDG_CONFIG_HOME": str(self.root), "XDG_DATA_HOME": str(self.root),
               "APPDATA": str(self.root), "LOCALAPPDATA": str(self.root)}
        with subprocess.Popen([self.driver, self.state], cwd=self.root, env=env, encoding="utf-8",
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as child:
            self.proc = child
            timer = threading.Timer(35, child.kill)
            timer.start()
            try:
                self.call("settings", settings={"folder": str(self.folder), "retries": 0, **settings})
                yield
            finally:
                try:
                    if child.poll() is None:
                        self.call("shutdown")
                    self.assertEqual(child.wait(timeout=8), 0)
                finally:
                    timer.cancel()
                    if child.poll() is None:
                        child.kill()

    def command(self, cmd, **options):
        print(json.dumps({"cmd": cmd, **options}), file=self.proc.stdin, flush=True)
        line = self.proc.stdout.readline()
        self.assertTrue(line, f"Driver exited or stalled during {cmd}")
        return json.loads(line)

    def call(self, cmd, **options):
        result = self.command(cmd, **options)
        self.assertTrue(result["ok"], result.get("error"))
        return result["value"]

    def files(self, entries, comment=b""):
        content = io.BytesIO()
        with ZipFile(content, "w") as z:
            for path, data, mode in entries:
                z.writestr(path, data, compress_type=mode)
            z.comment = comment
        self.archive = bytearray(content.getvalue())

    def span(self, name, *, header=False):
        with ZipFile(io.BytesIO(self.archive)) as z:
            info = z.getinfo(name)
        at = info.header_offset
        start = at + 30 + sum(struct.unpack_from("<HH", self.archive, at + 26))
        return (at if header else start), start + info.compress_size

    def preview(self):
        return self.call("inspect_zip", url=self.url)

    def add(self, preview, indices, **options):
        selection = {"ticket": preview["ticket"], "indices": indices}
        return self.call("add", input={"urls": self.url, "zip": selection, **options})

    def wait(self, job_id, status, minimum=0):
        deadline = time.monotonic() + 12
        while True:
            job = self.call("target", id=job_id)
            if job["status"] == status and job["done"] >= minimum:
                return job
            if job["status"] in ("completed", "failed") or time.monotonic() > deadline:
                self.fail(f"Expected {status}, got {job['status']} with error {job['error']!r}")
            time.sleep(0.025)

    def completed(self, job_id, expected):
        job = self.wait(job_id, "completed")
        self.assertEqual((job["done"], job["total"]), (len(expected), len(expected)))
        path = self.folder / job["name"]
        self.assertEqual(path.read_bytes(), expected)
        if os.name == "nt":
            self.assertIn("ZoneId=3", Path(f"{path}:Zone.Identifier").read_text())
        return path

    def test_only_selected_ranges_and_safe_flat_publication(self):
        link = ZipInfo("link.txt")
        link.create_system = 3
        link.external_attr = 0o120777 << 16
        a, b = b"rill" * 300_000, b"stored text"
        self.files([
            ("unselected.bin", payload(2 * 1024 * 1024), ZIP_STORED),
            ("files/", b"", ZIP_STORED),
            ("files/report.txt", a, ZIP_DEFLATED),
            ("other/report.txt", b, ZIP_STORED),
            ("雪.dat", b"", ZIP_STORED),
            ("../escape", b"", ZIP_STORED),
            ("C:/other.txt", b"", ZIP_STORED),
            ("report.txt:stream", b"", ZIP_STORED),
            ("nul.txt", b"", ZIP_STORED),
            (link, b"target", ZIP_STORED),
            ("unsupported.txt", b"other", ZIP_BZIP2),
        ], b"An ordinary archive comment")
        original = self.folder / "report.txt"
        original.write_bytes(b"old")
        with self.running():
            preview = self.preview()
            self.assertEqual(preview["size"], len(self.archive))
            self.assertEqual(preview["skipped"], 6)
            self.assertEqual([e["path"] for e in preview["entries"]],
                             ["unselected.bin", "files/report.txt", "other/report.txt", "雪.dat"])
            self.assertEqual(preview["entries"][1]["method"], "Deflate")
            self.assertNotIn("private", json.dumps(preview))
            self.assertNotIn("offset", json.dumps(preview))
            self.assertLess(sum(end - start for start, end, _ in self.requests), 2048)
            first, second, empty = self.add(preview, [1, 2, 3])
            paths = self.completed(first, a), self.completed(second, b)
            self.assertEqual({p.name for p in paths}, {"report (1).txt", "report (2).txt"})
            self.assertEqual(self.completed(empty, b"").name, "雪.dat")
            self.assertEqual(original.read_bytes(), b"old")
            self.assertFalse((self.folder / "files").exists())
            start, end = self.span("unselected.bin")
            self.assertTrue(all(r <= start or l >= end for l, r, _ in self.requests))
            for name in ("files/report.txt", "other/report.txt"):
                self.assertIn((*self.span(name, header=True), self.tag), self.requests)

    def test_two_preview_ranges_then_one_per_compact_selection(self):
        entries, selected = compact_selection()
        self.files(entries)
        with ZipFile(io.BytesIO(self.archive)) as z:
            directory = z.start_dir
        with self.running():
            preview = self.preview()
            end = len(self.archive)
            self.assertEqual(self.requests, [(end - 22, end, None), (directory, end - 22, self.tag)])
            self.requests.clear()
            # The old path made two requests for each member, even in a
            # sequential batch. The new one must leave both gaps untouched.
            ids = self.add(preview, selected, batch_limit=1)
            for job_id, i in zip(ids, selected):
                self.completed(job_id, entries[i][1])
            self.assertCountEqual(self.requests, [
                (*self.span(entries[i][0], header=True), self.tag) for i in selected
            ])
            self.assertNotIn("archive-v1", json.dumps(preview))
        self.assertNotIn("archive-v1", (self.state / "queue.json").read_text("utf-8"))

    def test_offset_only_server_and_malformed_suffix(self):
        self.files([("file.txt", b"data", ZIP_STORED)])
        end = len(self.archive)
        with self.running():
            self.wrong_range = end - 22
            self.assertIn("different bytes", self.command("inspect_zip", url=self.url)["error"])
            self.assertEqual(self.requests, [(end - 22, end, None)])
            self.requests.clear()
            self.wrong_range = None
            self.reject_suffix = True
            preview = self.preview()
            self.assertEqual(self.requests[:3], [
                (end - 22, end, None), (0, 1, None), (end - 22, end, self.tag),
            ])
            job_id, = self.add(preview, [0])
            self.completed(job_id, b"data")

    def test_combined_range_above_server_limit_splits_once(self):
        data = payload(256 * 1024)
        self.files([("file.bin", data, ZIP_STORED)])
        start, end = self.span("file.bin")
        with self.running():
            preview = self.preview()
            for status in (400, 413, 416):
                self.requests.clear()
                self.range_cap = (len(data), status, None)
                job_id, = self.add(preview, [0])
                self.completed(job_id, data)
                self.assertEqual(self.requests, [
                    (0, end, self.tag), (0, start, None), (start, end, self.tag),
                ])
            # Re-probe the original identity before accepting a split payload.
            self.requests.clear()
            self.changed_at = 0
            job_id, = self.add(preview, [0])
            self.assertIn("changed", self.wait(job_id, "failed")["error"])
            self.assertEqual(self.requests, [(0, end, self.tag), (0, start, None)])

    def test_combined_range_respects_retry_after_and_other_errors(self):
        self.files([("file.bin", payload(256 * 1024), ZIP_STORED)])
        _, end = self.span("file.bin")
        with self.running():
            preview = self.preview()
            for status, retry in [(400, "30"), (413, "30"), (416, "30"), (403, None), (200, None)]:
                self.requests.clear()
                self.range_cap = (256 * 1024, status, retry)
                job_id, = self.add(preview, [0])
                self.assertEqual(self.wait(job_id, "failed")["done"], 0)
                self.assertEqual(self.requests, [(0, end, self.tag)])
                self.assertFalse((self.folder / "file.bin").exists())

    def test_out_of_order_directory_with_skipped_member_and_local_only_extra(self):
        self.files([("left.bin", b"left", ZIP_STORED), ("skip.bin", payload(4096), ZIP_BZIP2),
                    ("last.bin", b"last", ZIP_DEFLATED)])
        # Give only the final local header an extra field. The offsets in
        # the directory are unchanged, but the directory itself moves.
        last, _ = self.span("last.bin", header=True)
        field = b"\xfe\xca\x04\x00test"
        name_end = last + 30 + len("last.bin")
        struct.pack_into("<H", self.archive, last + 28, len(field))
        self.archive[name_end:name_end] = field
        record = 46 + len("last.bin")
        directory = len(self.archive) - 22 - 3 * record
        struct.pack_into("<I", self.archive, len(self.archive) - 6, directory)
        # Move last.bin to the front without changing the local file order.
        self.archive[directory:-22] = (self.archive[directory + 2 * record:-22]
                                        + self.archive[directory:directory + 2 * record])
        with self.running():
            preview = self.preview()
            self.assertEqual(preview["skipped"], 1)
            self.assertEqual([e["name"] for e in preview["entries"]], ["last.bin", "left.bin"])
            self.requests.clear()
            a, b = self.add(preview, [0, 1])
            self.completed(a, b"last")
            self.completed(b, b"left")
            self.assertCountEqual(self.requests, [
                (last, name_end, None), (*self.span("last.bin"), self.tag),
                (*self.span("left.bin", header=True), self.tag),
            ])

    def test_evicted_preview_reprobes_the_local_header(self):
        self.files([("file.txt", b"data", ZIP_STORED)])
        start, end = self.span("file.txt")
        with self.running():
            job_id, = self.add(self.preview(), [0], paused=True)
            for i in range(4):
                self.call("inspect_zip", url=self.url + str(i))
            self.requests.clear()
            self.call("action", action="resume", ids=[job_id])
            self.completed(job_id, b"data")
            self.assertEqual(self.requests, [(0, start, None), (start, end, self.tag)])

    def test_selection_bound_to_preview_and_url(self):
        self.files([("doc.txt", b"test", ZIP_STORED)])
        with self.running():
            ticket = self.preview()["ticket"]
            for values in ([], [0, 0], [1], [-1], list(range(501))):
                selection = {"ticket": ticket, "indices": values}
                self.assertFalse(self.command("add", input={"urls": self.url, "zip": selection})["ok"])
            selection = {"ticket": ticket, "indices": [0]}
            for args in ({"urls": self.url + "2"}, {"filename": "new.exe"},
                         {"zip": {**selection, "offset": 0}}, {"mirrors": [self.url + "2"]}):
                request = {"urls": self.url, "zip": selection, **args}
                self.assertFalse(self.command("add", input=request)["ok"])
            self.assertEqual(self.call("snapshot")["jobs"], [])

    def test_requires_byte_ranges_and_stable_version(self):
        self.files([("doc.txt", b"test", ZIP_STORED)])
        with self.running():
            self.ignore = True
            self.assertIn("byte ranges", self.command("inspect_zip", url=self.url)["error"])
            self.ignore = False
            self.tag = 'W/"weak"'
            self.assertIn("ETag", self.command("inspect_zip", url=self.url)["error"])
            self.tag = None
            self.modified = "Mon, 01 Jan 2024 00:00:00 GMT"
            preview = self.preview()
            self.assertIn(self.modified, [match for _, _, match in self.requests])
            self.modified = "Tue, 02 Jan 2024 00:00:00 GMT"
            job_id, = self.add(preview, [0])
            self.assertIn("changed", self.wait(job_id, "failed")["error"])
            self.assertFalse((self.folder / "doc.txt").exists())

    def test_crc_failure_and_clean_retry(self):
        data = b"stored bytes"
        self.files([("file.bin", data, ZIP_STORED)])
        with self.running():
            preview = self.preview()
            start, _ = self.span("file.bin")
            self.archive[start] ^= 1
            job_id, = self.add(preview, [0])
            self.assertIn("CRC-32", self.wait(job_id, "failed")["error"])
            self.assertFalse((self.folder / "file.bin").exists())
            self.archive[start] ^= 1
            self.call("action", action="resume", ids=[job_id])
            self.completed(job_id, data)

    def test_pause_relaunch_and_resume_at_verified_compressed_offset(self):
        data = payload(1024 * 1024)
        self.files([("file.bin", data, ZIP_DEFLATED)])
        start, end = self.span("file.bin")
        with self.running(limit=128 * 1024):
            job_id, = self.add(self.preview(), [0])
            self.wait(job_id, "downloading", 16384)
            self.call("action", action="pause", ids=[job_id])
            paused = self.wait(job_id, "paused")
            self.assertTrue(paused["resumable"])
            self.assertLess(paused["done"], end - start)
        self.requests.clear()
        with self.running():
            self.call("action", action="resume", ids=[job_id])
            self.completed(job_id, data)
            self.assertIn((start + paused["done"], end, self.tag), self.requests)
            self.assertNotIn((start, end, self.tag), self.requests)

    def test_interrupt_retries_only_missing_bytes(self):
        data = payload(512 * 1024)
        self.files([("file.bin", data, ZIP_STORED)])
        start, end = self.span("file.bin")
        self.interrupt = True
        with self.running(retries=1):
            job_id, = self.add(self.preview(), [0])
            self.completed(job_id, data)
            self.assertIn((start + 65536, end, self.tag), self.requests)

    def test_resume_checks_origin_before_reading_saved_prefix(self):
        data = payload(512 * 1024)
        self.files([("file.bin", data, ZIP_STORED)])
        start, end = self.span("file.bin")
        with self.running():
            job_id, = self.add(self.preview(), [0], speed_limit=64 * 1024)
            self.wait(job_id, "downloading", 8192)
            self.call("action", action="pause", ids=[job_id])
            paused = self.wait(job_id, "paused")
            part = self.folder / (".rill-" + job_id.replace("-", "")) / "zip.part"
            # A crash can leave bytes after a valid checkpoint. Opening the
            # staged prefix would hash it and truncate this extra suffix.
            with part.open("ab") as handle:
                handle.write(b"uncheckpointed")
            saved = part.read_bytes()
            self.requests.clear()
            self.changed_at = 0
            self.call("action", action="resume", ids=[job_id])
            self.assertIn("changed", self.wait(job_id, "failed")["error"])
            self.assertEqual(self.requests, [(0, start, None)])
            self.assertEqual(part.read_bytes(), saved)
            self.changed_at = None
            self.call("file_limit", ids=[job_id], limit=0)
            self.call("action", action="resume", ids=[job_id])
            self.completed(job_id, data)
            self.assertEqual(self.requests[-1], (start + paused["done"], end, self.tag))

    def test_compact_interrupt_excludes_header_from_checkpoint(self):
        data = payload(128 * 1024)
        self.files([("skip", b"skip me", ZIP_STORED), ("file.bin", data, ZIP_STORED)])
        offset, end = self.span("file.bin", header=True)
        start, _ = self.span("file.bin")
        with self.running(retries=1):
            preview = self.preview()
            self.requests.clear()
            self.interrupt = True
            job_id, = self.add(preview, [1])
            self.completed(job_id, data)
            self.assertEqual(self.requests, [
                (offset, end, self.tag), (offset, start, None), (offset + 65536, end, self.tag),
            ])

    def test_compact_pause_with_split_header_and_live_file_limit(self):
        data = payload(48 * 1024)
        self.files([("nested/file.bin", data, ZIP_DEFLATED)])
        start, end = self.span("nested/file.bin")
        with self.running():
            preview = self.preview()
            self.requests.clear()
            # The limiter passes 32-byte chunks, splitting this 45-byte header.
            job_id, = self.add(preview, [0], speed_limit=2048)
            self.wait(job_id, "downloading", 256)
            self.call("action", action="pause", ids=[job_id])
            paused = self.wait(job_id, "paused")
            self.assertEqual(self.requests, [(0, end, self.tag)])
            self.assertLess(paused["done"], end - start)
            self.call("file_limit", ids=[job_id], limit=0)
            self.call("action", action="resume", ids=[job_id])
            self.completed(job_id, data)
            self.assertEqual(self.requests[1:], [(0, start, None), (start + paused["done"], end, self.tag)])

    def test_corrupted_partial_restarts_instead_of_appending(self):
        data = payload(512 * 1024)
        self.files([("file.bin", data, ZIP_DEFLATED)])
        with self.running(limit=128 * 1024):
            job_id, = self.add(self.preview(), [0])
            self.wait(job_id, "downloading", 8192)
            self.call("action", action="pause", ids=[job_id])
            self.wait(job_id, "paused")
            part = self.folder / (".rill-" + job_id.replace("-", "")) / "zip.part"
            with part.open("r+b") as handle:
                handle.write(b"wrong prefix")
            self.requests.clear()
            self.call("settings", settings={"folder": str(self.folder)})
            self.call("action", action="resume", ids=[job_id])
            self.completed(job_id, data)
            self.assertIn((*self.span("file.bin"), self.tag), self.requests)

    def test_zip64_streaming_descriptor_and_long_comment(self):
        class Stream(io.BytesIO):
            def seek(self, *args):
                raise io.UnsupportedOperation("non-seekable")

        stream = Stream()
        data = payload(2048)
        # Exercise real ZIP64 fields with only a few KiB of payload. The
        # non-seekable output also forces a streaming data descriptor.
        with patch("zipfile.ZIP64_LIMIT", 64), ZipFile(stream, "w") as z:
            z.writestr("nested/data.bin", data, compress_type=ZIP_DEFLATED)
            z.comment = b"A" * 65535
        self.archive = stream.getvalue()
        self.assertIn(b"PK\x06\x06", self.archive)
        self.assertIn(b"PK\x07\x08", self.archive)
        with self.running():
            preview = self.preview()
            self.assertEqual(preview["entries"][0]["size"], len(data))
            job_id, = self.add(preview, [0])
            self.completed(job_id, data)

    def test_small_commented_archive_preview_does_not_fetch_the_body(self):
        self.files([("a", b"small", ZIP_STORED)], comment=b"c" * 85)
        with self.running():
            self.assertEqual(self.preview()["entries"][0]["name"], "a")
            start, end = self.span("a")
            self.assertTrue(all(r <= start or l >= end for l, r, _ in self.requests))

    def test_zip64_comment_probe_reuses_locator_and_header(self):
        with patch("zipfile.ZIP64_LIMIT", 64):
            self.files([("item.bin", payload(2048), ZIP_STORED)], comment=b"c" * 500)
        with ZipFile(io.BytesIO(self.archive)) as z:
            directory = z.start_dir
        self.assertIn(b"PK\x06\x06", self.archive)
        with self.running():
            self.assertEqual(self.preview()["entries"][0]["name"], "item.bin")
            cursor = len(self.archive)
            for start, end, _ in self.requests:
                self.assertEqual(end, cursor)
                cursor = start
            self.assertEqual(cursor, directory)

    def test_invalid_local_name_and_expansion_past_declared_size(self):
        data = b"x" * 200000
        self.files([("file.bin", data, ZIP_DEFLATED)])
        with self.running():
            preview = self.preview()
            self.archive[30] ^= 1
            job_id, = self.add(preview, [0])
            self.assertIn("header", self.wait(job_id, "failed")["error"])
            self.archive[30] ^= 1
            directory = self.archive.index(b"PK\x01\x02")
            struct.pack_into("<I", self.archive, 22, 4)
            struct.pack_into("<I", self.archive, directory + 24, 4)
            job_id, = self.add(self.preview(), [0])
            self.assertIn("declared size", self.wait(job_id, "failed")["error"])
            self.assertFalse((self.folder / "file.bin").exists())

    def test_encrypted_entry_is_skipped_and_directory_limits_fail_closed(self):
        self.files([("private.txt", b"test", ZIP_STORED), ("public.txt", b"test", ZIP_STORED)])
        central = self.archive.index(b"PK\x01\x02")
        struct.pack_into("<H", self.archive, central + 8, 1)
        with self.running():
            preview = self.preview()
            self.assertEqual([e["name"] for e in preview["entries"]], ["public.txt"])
            self.assertEqual(preview["skipped"], 1)
            struct.pack_into("<HH", self.archive, len(self.archive) - 14, 10001, 10001)
            self.assertIn("10000", self.command("inspect_zip", url=self.url)["error"])
            struct.pack_into("<HH", self.archive, len(self.archive) - 14, 2, 2)
            struct.pack_into("<I", self.archive, central + 42, 0xfffffffe)
            self.assertIn("directory", self.command("inspect_zip", url=self.url)["error"])

    def test_signed_redirect_can_rotate_query_but_not_target(self):
        self.files([("file.txt", b"data", ZIP_STORED)])
        self.redirect = "/cdn/file.zip?temporary=one"
        with self.running():
            preview = self.preview()
            self.redirect = "/cdn/different.zip?temporary=two"
            job_id, = self.add(preview, [0])
            self.assertIn("changed", self.wait(job_id, "failed")["error"])
            self.redirect = "/cdn/file.zip?temporary=two"
            job_id, = self.add(preview, [0])
            self.completed(job_id, b"data")

    def test_rejects_inconsistent_payload_range_and_version(self):
        with self.running():
            for size in (256 * 1024, 256 * 1024 + 1):
                self.files([("file.bin", payload(size), ZIP_STORED)])
                start, end = self.span("file.bin", header=size == 256 * 1024)
                expected = ([(0, start, None)] if start else []) + [(start, end, self.tag)]
                preview = self.preview()
                self.requests.clear()
                self.changed_at = start
                job_id, = self.add(preview, [0])
                self.assertIn("version changed", self.wait(job_id, "failed")["error"])
                self.assertEqual(self.requests, expected)
                self.requests.clear()
                self.changed_at = None
                self.wrong_range = start
                job_id, = self.add(preview, [0])
                self.assertIn("different bytes", self.wait(job_id, "failed")["error"])
                self.assertEqual(self.requests, expected)
                self.wrong_range = None
                self.assertFalse((self.folder / "file.bin").exists())

    def test_deflate_rejects_trailing_and_truncated_streams(self):
        with self.running():
            for delta in (1, -1):
                self.files([("file.bin", b"output" * 500, ZIP_DEFLATED)])
                start, end = self.span("file.bin")
                if delta == 1:
                    self.archive[end:end] = b"!"
                    struct.pack_into("<I", self.archive, len(self.archive) - 6, end + 1)
                central = self.archive.index(b"PK\x01\x02")
                for field in (18, central + 20):
                    struct.pack_into("<I", self.archive, field, end - start + delta)
                job_id, = self.add(self.preview(), [0])
                error = self.wait(job_id, "failed")["error"]
                self.assertRegex(error, "Trailing data|DEFLATE stream")
                self.assertFalse((self.folder / "file.bin").exists())


if __name__ == "__main__":
    unittest.main()
