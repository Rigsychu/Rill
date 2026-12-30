"""Local, deterministic HTTP origin for testing download managers (Python 3.10+).

    python -B tests/fixture.py               # prints http://127.0.0.1:<port>
    python -B tests/fixture.py --self-test

    with fixture() as origin:
        url = origin.base_url + "/slow/example.zip?size=8388608&delay=5"
        # Download url, compare against payload(8388608), inspect origin.requests.

GET and HEAD accept /<route>[/filename]?size=BYTES (default 4 MiB). Routes:
  file, range    ordinary resumable file; slow adds 10 ms per 16 KiB
  redirect       302 to file; disposition supplies a UTF-8 filename
  no-range       ignores Range; unknown is also close-delimited
  chunked        ignores Range, uses HTTP/1.1 chunked framing
  zero           zero bytes; no-validator omits ETag and Last-Modified
  flaky          first N GETs per URL return 503 (failures=1)
  wrong-range    incorrect Content-Range except for a 0-0 probe
  truncated      short body except for a 0-0 probe
  change         version 1 on first GET, version 2 on subsequent GETs
  requests       snapshot of the request log as JSON (not itself logged)

Any file route accepts delay=MS. Unique query strings isolate flaky/change counters.
"""

import argparse
import hashlib
import http.client
import json
from socketserver import TCPServer
import threading
import time
from collections import Counter
from contextlib import contextmanager
from functools import lru_cache
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit


DEFAULT_SIZE = 4 * 1024 * 1024
BLOCK = 16 * 1024
ROUTES = {
    "file", "range", "slow", "redirect", "disposition", "no-range", "unknown",
    "chunked", "zero", "no-validator", "flaky", "wrong-range", "truncated", "change",
}


@lru_cache(maxsize=512)
def _block(version, index):
    # Each block is unique so a misaligned write cannot pass a byte comparison.
    return hashlib.shake_256(f"rill/{version}/{index}".encode()).digest(BLOCK)


def _chunks(start, stop, version):
    while start < stop:
        index, offset = divmod(start, BLOCK)
        chunk = _block(version, index)[offset:offset + stop - start]
        yield chunk
        start += len(chunk)


def payload(size=DEFAULT_SIZE, version=1):
    """Return exactly the bytes sent by the origin, independent of range boundaries."""
    return b"".join(_chunks(0, size, version))


def _parse_range(value, size):
    """Return a half-open interval or raise ValueError for an unsatisfiable range."""
    unit, _, spec = value.partition("=")
    first, separator, last = spec.partition("-")
    if unit.lower() != "bytes" or not separator or not size:
        raise ValueError
    if not first:
        suffix = int(last)
        if suffix <= 0:
            raise ValueError
        return max(0, size - suffix), size
    start = int(first)
    stop = min(int(last) + 1, size) if last else size
    if not 0 <= start < stop:
        raise ValueError
    return start, stop


class LoopbackServer(ThreadingHTTPServer):
    """Bind to the numeric loopback address without reverse DNS on the test host."""

    def server_bind(self):
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address


class Origin(LoopbackServer):
    request_queue_size = 64

    def __init__(self, port=0):
        super().__init__(("127.0.0.1", port), Handler)
        self.base_url = f"http://127.0.0.1:{self.server_port}"
        self._lock = threading.Lock()
        self._gets = Counter()
        self._requests = []
        self.before_request = None
        self.omit_validator = False
        self.stopping = threading.Event()

    @property
    def requests(self):
        with self._lock:
            return list(self._requests)

    def attempt(self, method, path):
        with self._lock:
            if method == "GET":
                self._gets[path] += 1
            return self._gets[path]

    def record(self, entry):
        with self._lock:
            self._requests.append(entry)

    @contextmanager
    def hold_responses(self, count, *, segments=False):
        """Block before sending headers to prove requests overlap without timing guesses."""
        record = self.record
        release, ready = threading.Event(), threading.Event()

        def hold(entry):
            record(entry)
            if segments and not entry["if_range"]:
                return
            if sum(1 for r in self.requests if not segments or r["if_range"]) >= count:
                ready.set()
            release.wait(10)

        self.record = hold
        try:
            yield ready
        finally:
            self.record = record
            release.set()

    def handle_error(self, request, client_address):
        # Pausing or abandoning a full-body probe routinely closes the socket.
        import sys
        if not isinstance(sys.exc_info()[1], ConnectionError):
            super().handle_error(request, client_address)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _headers(self, status, headers):
        self.server.record({
            "method": self.command, "path": self.path, "range": self.headers.get("Range"),
            "if_range": self.headers.get("If-Range"), "status": status, "etag": headers.get("ETag"),
        })
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name, str(value))
        self.end_headers()

    def _empty(self, status, **headers):
        self._headers(status, {"Content-Length": 0, **headers})

    def do_GET(self):
        if self.server.before_request and self.server.before_request(self):
            return
        parts = urlsplit(self.path)
        route, _, name = parts.path.lstrip("/").partition("/")
        if route == "requests":
            data = json.dumps(self.server.requests).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            if self.command == "GET":
                self.wfile.write(data)
            return
        if route not in ROUTES:
            return self._empty(404)
        if route == "redirect":
            location = "/file" + ("/" + name if name else "")
            return self._empty(302, Location=location + ("?" + parts.query if parts.query else ""))

        params = parse_qs(parts.query)
        try:
            size = 0 if route == "zero" else int(params.get("size", [DEFAULT_SIZE])[0])
            delay = int(params.get("delay", [10 if route == "slow" else 0])[0])
            failures = int(params.get("failures", [1])[0])
            if not 0 <= size <= 2**48 or not 0 <= delay <= 60000 or failures < 0:
                raise ValueError
        except ValueError:
            return self._empty(400)

        attempt = self.server.attempt(self.command, self.path)
        if route == "flaky" and self.command == "GET" and attempt <= failures:
            return self._empty(503, **{"Retry-After": "0"})
        version = 2 if route == "change" and attempt > 1 else 1
        etag = None if route == "no-validator" or self.server.omit_validator else f'"rill-{version}-{size}"'
        ranges = route not in ("no-range", "unknown", "chunked")
        headers = {"Content-Type": "application/octet-stream", "Accept-Ranges": "bytes" if ranges else "none"}
        if etag:
            headers["ETag"] = etag
        if route == "disposition":
            headers["Content-Disposition"] = (
                "attachment; filename=\"fallback.zip\"; filename*=UTF-8''caf%C3%A9%20notes.zip"
            )

        status, start, stop = 200, 0, size
        requested = self.headers.get("Range")
        if_range = self.headers.get("If-Range")
        if ranges and requested and (if_range is None or if_range == etag):
            try:
                start, stop = _parse_range(requested, size)
            except ValueError:
                return self._empty(416, **headers, **{"Content-Range": f"bytes */{size}"})
            status = 206
            reported = start + 1 if route == "wrong-range" and (start, stop) != (0, 1) else start
            headers["Content-Range"] = f"bytes {reported}-{stop - 1}/{size}"

        if route == "unknown":
            headers["Connection"] = "close"
        elif route == "chunked":
            headers["Transfer-Encoding"] = "chunked"
        else:
            headers["Content-Length"] = stop - start
        if route == "truncated" and (start, stop) != (0, 1):
            headers["Connection"] = "close"
            stop = start + (stop - start) // 2

        self._headers(status, headers)
        if self.command == "HEAD":
            return
        for chunk in _chunks(start, stop, version):
            if delay and self.server.stopping.wait(delay / 1000):
                self.close_connection = True
                return
            if route == "chunked":
                chunk = f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n"
            self.wfile.write(chunk)
        if route == "chunked":
            self.wfile.write(b"0\r\n\r\n")

    do_HEAD = do_GET


@contextmanager
def fixture(port=0):
    """Start a loopback-only server and shut it down on context exit."""
    with Origin(port) as origin:
        thread = threading.Thread(target=origin.serve_forever, args=(0.05,), daemon=True)
        thread.start()
        try:
            yield origin
        finally:
            origin.stopping.set()
            origin.shutdown()
            thread.join()


def _self_test():
    with fixture() as server:
        def fetch(path, byte_range=None, etag=None, method="GET"):
            headers = {}
            if byte_range:
                headers["Range"] = "bytes=" + byte_range
            if etag:
                headers["If-Range"] = etag
            client = http.client.HTTPConnection(*server.server_address, timeout=5)
            try:
                client.request(method, path, headers=headers)
                response = client.getresponse()
                return response.status, response.headers, response.read()
            finally:
                client.close()

        sample = payload(33333)
        url = "/file/test.bin?size=33333"
        status, headers, body = fetch(url, method="HEAD")
        assert status == 200 and not body and headers["Content-Length"] == "33333"
        assert fetch(url)[2] == sample
        assert fetch(url, "123-22222", headers["ETag"])[2] == sample[123:22223]
        assert fetch(url, "32766-")[2] == sample[32766:]
        assert fetch(url, "-9")[2] == sample[-9:]
        assert fetch(url, "33333-")[0] == 416
        assert fetch("/zero", "0-0")[1]["Content-Range"] == "bytes */0"
        for route in ("no-range", "unknown", "chunked"):
            status, _, body = fetch(f"/{route}?size=33333", "0-0")
            assert status == 200 and body == sample
        assert fetch("/redirect/test.bin?size=33333")[1]["Location"] == url
        assert "filename*" in fetch("/disposition", "0-0")[1]["Content-Disposition"]
        assert fetch("/flaky", "0-0")[0] == 503
        assert fetch("/flaky", "0-0")[0] == 206
        old = fetch("/change?size=45", "0-0")[1]["ETag"]
        status, _, body = fetch("/change?size=45", "1-", old)
        assert status == 200 and body == payload(45, 2)
        assert fetch("/wrong-range", "1-8")[1]["Content-Range"].startswith("bytes 2-8/")
        try:
            fetch("/truncated?size=128")
        except http.client.IncompleteRead as exc:
            assert exc.partial == sample[:64]
        else:
            raise AssertionError("expected a truncated response")
        assert json.loads(fetch("/requests")[2]) == server.requests
        print(f"fixture self-test passed ({len(server.requests)} requests)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        _self_test()
    else:
        with fixture(args.port) as server:
            print(server.base_url, flush=True)
            try:
                while True:
                    time.sleep(3600)
            except KeyboardInterrupt:
                pass
