"""Synthetic loopback benchmark. Run python -B tests/benchmark.py with a built driver.

The fixture delays each connection independently. Real servers may instead share
a bottleneck or ignore Range. This does not measure Chrome or internet speeds.
"""

import hashlib
import shutil
import tempfile
import threading
from collections import defaultdict
from pathlib import Path
from statistics import median
from time import perf_counter

if __package__:
    from .fixture import BLOCK, Handler, fixture, payload
    from .test_queue import DRIVER, MULTIPART, PROBE, QueueTests
else:
    from fixture import BLOCK, Handler, fixture, payload
    from test_queue import DRIVER, MULTIPART, PROBE, QueueTests


MIB = 1024 * 1024
SIZE = 4 * MIB  # Eight 512 KiB pieces, aligned to the origin's blocks.
DELAY_MS = 5
REPEATS = 3


def measure_overlap(origin):
    """Count distinct live HTTP/1.1 clients per URL without holding any responses."""
    lock = threading.Lock()
    active = defaultdict(set)
    peak = defaultdict(int)

    class MeteredHandler(Handler):
        def do_GET(self):
            if self.headers.get("Range") in (None, PROBE):
                return super().do_GET()
            with lock:
                clients = active[self.path]
                clients.add(self.client_address)
                peak[self.path] = max(peak[self.path], len(clients))
            try:
                super().do_GET()
            finally:
                with lock:
                    clients.remove(self.client_address)

    origin.RequestHandlerClass = MeteredHandler
    return peak


def finish(q, job_id, start, size, expected):
    # Stop the timer on the first completed status, before reading the file back.
    job = q.wait_job(job_id, "completed")
    elapsed = perf_counter() - start
    q.assertEqual((job["done"], job["total"]), (size, size))
    q.assertIsNone(job["error"])
    actual = hashlib.sha256((q.folder / job["name"]).read_bytes()).hexdigest()
    q.assertEqual(actual, expected)
    return elapsed


def comparison(q, peak):
    digest = hashlib.sha256(payload(SIZE)).hexdigest()  # Also warms the block cache.
    samples = {1: [], 8: []}
    for run in range(REPEATS):
        for count in ((1, 8) if run % 2 == 0 else (8, 1)):
            q.configure(connections=count)
            path = f"/range/run-{run + 1}-{count}.bin?size={SIZE}&delay={DELAY_MS}"
            start = perf_counter()
            job_id, = q.add(path)
            elapsed = finish(q, job_id, start, SIZE, digest)

            probe, *segments = q.requests(path)
            q.assertEqual((probe["range"], probe["status"]), (PROBE, 206))
            q.assertEqual(peak[path], count, segments)
            step = SIZE // count
            q.assertCountEqual(
                [r["range"] for r in segments],
                [f"bytes={i}-{i + step - 1}" for i in range(0, SIZE, step)],
            )
            for r in segments:
                q.assertEqual((r["status"], r["if_range"]), (206, probe["etag"]))
            samples[count].append(elapsed)
            print(f"Run {run + 1}, streams {count}, {elapsed:.3f} s, "
                  f"peak concurrent range GETs {peak[path]}, SHA-256 OK", flush=True)

    one, eight = median(samples[1]), median(samples[8])
    print(f"All {2 * REPEATS} outputs match SHA-256 {digest}")
    print(f"Median add to completed: 1 stream {one:.3f} s ({SIZE / MIB / one:.2f} MiB/s), "
          f"8 streams {eight:.3f} s ({SIZE / MIB / eight:.2f} MiB/s). "
          f"Synthetic ratio {one / eight:.2f}x.", flush=True)


def controls(q):
    # Measure aggregate progress across four streams. The service reports progress
    # every 200 ms, so the two rates are estimates around the settings change.
    digest = hashlib.sha256(payload(MULTIPART)).hexdigest()
    low, high = MIB // 2, 2 * MIB
    q.configure(limit=low)
    start = perf_counter()
    job_id, = q.add(f"/range/limit.bin?size={MULTIPART}")
    progress = q.wait_job(job_id, "downloading", min_done=low)["done"]
    change = perf_counter()
    q.configure(limit=high)
    elapsed = finish(q, job_id, change, MULTIPART, digest)
    before, after = progress / (change - start), (MULTIPART - progress) / elapsed
    # Allow for the progress tick, token bucket credit and the final disk flush.
    # Both a stale low cap and an accidental unlimited transfer should fail.
    q.assertTrue(low * 0.65 <= before <= low * 1.15, f"Low cap: {before:.0f} B/s")
    q.assertTrue(high * 0.65 <= after <= high * 1.20, f"High cap: {after:.0f} B/s")
    print(f"Live cap {low / MIB:.2f} -> {high / MIB:.2f} MiB/s, "
          f"estimated {before / MIB:.2f} -> {after / MIB:.2f} MiB/s, SHA-256 OK")

    job_id = q.start_partial()
    start = perf_counter()
    q.assertEqual(q.action("pause", job_id), 1)
    paused = q.wait_job(job_id, "paused")
    pause = perf_counter() - start
    saved, ranges = q.remaining(job_id)
    q.assertEqual(paused["done"], saved)
    before_restart = len(q.origin.requests)
    start = perf_counter()
    q.stop()
    q.start()
    restored = q.call("target", id=job_id)
    restart = perf_counter() - start
    q.assertEqual((restored["status"], restored["done"]), ("paused", saved))
    q.configure(limit=0)
    start = perf_counter()
    q.assertEqual(q.action("resume", job_id), 1)
    elapsed = finish(q, job_id, start, MULTIPART, digest)
    probe, *segments = q.origin.requests[before_restart:]
    q.assertEqual((probe["range"], probe["status"]), (PROBE, 206))
    q.assertCountEqual([r["range"] for r in segments], ranges)
    for r in segments:
        q.assertEqual((r["status"], r["if_range"]), (206, probe["etag"]))
    print(f"Pause {pause:.3f} s, driver restart {restart:.3f} s, "
          f"preserved {saved} bytes, uncapped resume to completed {elapsed:.3f} s, "
          "only remaining ranges requested, SHA-256 OK")


def main():
    print(f"Synthetic localhost only. {SIZE / MIB:g} MiB, {DELAY_MS} ms delay per "
          f"{BLOCK // 1024} KiB per connection, 20 ms status polling. "
          "No browser comparison.", flush=True)
    with tempfile.TemporaryDirectory(prefix="rill-bench-") as temp, fixture() as origin:
        root = Path(temp)
        q = QueueTests()
        q.driver = shutil.copyfile(DRIVER, root / "driver.exe")
        print(f"Driver SHA-256 {hashlib.sha256(q.driver.read_bytes()).hexdigest()}", flush=True)
        q.state = root / "state"
        q.folder = root / "downloads"
        q.folder.mkdir()
        q.origin = origin
        peak = measure_overlap(origin)
        q.start()
        try:
            comparison(q, peak)
            controls(q)
        finally:
            q.stop()


if __name__ == "__main__":
    main()
