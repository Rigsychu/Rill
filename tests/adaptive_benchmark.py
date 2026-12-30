"""Synthetic loopback benchmark for sharing unfinished HTTP ranges.

    python -B tests/adaptive_benchmark.py --driver .qa/baseline042/driver.exe
    python -B tests/adaptive_benchmark.py --requests --repeats 1
    python -B tests/adaptive_benchmark.py --cases primary mirror
    python -B tests/adaptive_benchmark.py --compare-labs --cases uniform tail slowdown mirror

Four connections normally drain two waves of four 8 MiB requests. In 'tail'
only the original final range is slow. In 'slowdown' the first range becomes
slow after 2 MiB. New requests have independent bandwidth. 'primary' and
'mirror' both enable Rill's file hash check and use the same slower primary.
Only 'mirror' supplies a second origin, which requires a mirror-aware driver.

Times include queueing, disk writes and completion polling. There are no speed
assertions. This models independent response rates on localhost, not a shared
network bottleneck or maximum internet throughput.
"""

import argparse
import hashlib
import re
import shutil
import tempfile
import threading
from contextlib import ExitStack
from pathlib import Path
from statistics import median
from time import perf_counter, sleep

if __package__:
    from .fixture import fixture, payload
    from .test_queue import DRIVER, PROBE, QueueTests
else:
    from fixture import fixture, payload
    from test_queue import DRIVER, PROBE, QueueTests


MIB = 1024 * 1024
SIZE = 64 * MIB
CHUNK = 64 * 1024
FAST, SLOW, PRIMARY = 32 * MIB, 2 * MIB, 8 * MIB  # bytes/s per response
PATH = "/range/adaptive.bin"
ETAG = '"rill-adaptive-v1"'
DEFAULT_CASES = ("uniform", "tail", "slowdown")


def pace(origin, case, data, source):
    """Serve precomputed bytes and log actual writes, including cancelled ranges."""
    body = memoryview(data)

    def serve(handler):
        requested = handler.headers.get("Range", "")
        match = re.fullmatch(r"bytes=(\d+)-(\d+)", requested)
        if handler.command != "GET" or handler.path != PATH or not match:
            handler._empty(400)
            return True
        start, end = map(int, match.groups())
        if not 0 <= start <= end < SIZE:
            handler._empty(416)
            return True

        # Select by file offset, not by racing request arrival order. Only one
        # response gets the slowdown, even if the client re-requests its suffix.
        target = (case == "tail" and end == SIZE - 1) or (
            case == "slowdown" and start == 0 and requested != PROBE
        )
        slow = target and origin.attempt("GET", "straggler") == 1
        rate = PRIMARY if case in ("primary", "mirror") and source == "primary" else FAST
        prefix = 2 * MIB if case == "slowdown" and slow else 0
        if slow:
            rate = SLOW

        entry = dict(source=source, status=206, range=requested, start=start, end=end, slow=slow,
                     if_range=handler.headers.get("If-Range"), sent=0,
                     began=perf_counter(), finished=threading.Event())
        origin.record(entry)
        try:
            handler.send_response(entry["status"])
            handler.send_header("Content-Type", "application/octet-stream")
            handler.send_header("Content-Length", str(end - start + 1))
            handler.send_header("Content-Range", f"bytes {start}-{end}/{SIZE}")
            handler.send_header("Accept-Ranges", "bytes")
            handler.send_header("ETag", ETAG)
            handler.end_headers()
            # Absolute deadlines avoid accumulating sleep and scheduler jitter
            # on Windows. Generate no payload blocks during a timed transfer.
            epoch = perf_counter()
            for offset in range(start, end + 1, CHUNK):
                stop = min(offset + CHUNK, end + 1)
                n = stop - start
                due = epoch + min(n, prefix) / FAST + max(0, n - prefix) / rate
                remaining = due - perf_counter()
                if remaining > 0:
                    sleep(remaining)
                if origin.stopping.is_set():
                    break
                handler.wfile.write(body[offset:stop])
                entry["sent"] = n
        finally:
            entry["finished"].set()
        return True

    origin.before_request = serve


def check_requests(q, origins, case, start, verbose):
    segments = []
    sources = []
    for origin in origins:
        log = origin.requests
        q.assertTrue(log, f"No requests at {origin.base_url}")
        q.assertEqual(log[0]["range"], PROBE)
        q.assertIsNone(log[0]["if_range"])
        for entry in log:
            q.assertEqual(entry["status"], 206, entry)
            q.assertTrue(entry["finished"].wait(2), entry)
        ranges = [e for e in log if e["range"] != PROBE]
        for entry in ranges:
            q.assertEqual(entry["if_range"], ETAG)
        sent = sum(e["sent"] for e in ranges)
        q.assertGreater(sent, 0, "Expected data on each requested origin")
        sources.append(f"{log[0]['source']} ranges={len(ranges)} ({sent / MIB:.2f} MiB)")
        segments.extend(ranges)

    # A split leaves overlapping *requested* intervals. Verify gap-free
    # coverage using the bytes the server actually wrote to each socket.
    covered = 0
    for entry in sorted(segments, key=lambda e: e["start"]):
        q.assertLessEqual(entry["start"], covered, entry)
        covered = max(covered, entry["start"] + entry["sent"])
    q.assertEqual(covered, SIZE)
    slow = [e for e in segments if e["slow"]]
    q.assertEqual(len(slow), int(case in ("tail", "slowdown")))
    detail = " + ".join(sources)
    if slow:
        lane, = slow
        if case == "slowdown":
            q.assertGreater(lane["sent"], 2 * MIB, "Slowdown was never exercised")
        else:
            q.assertGreaterEqual(sum(e["began"] < lane["began"] for e in segments), 4,
                                 "Expected the final range to be queued behind the first wave")
        helpers = sum(lane["start"] < e["start"] <= lane["end"] and e["began"] > lane["began"]
                      for e in segments)
        detail += f", slow response sent {lane['sent'] / MIB:.2f} MiB, suffix requests={helpers}"
    if verbose:
        log = [e for origin in origins for e in origin.requests]
        for e in sorted(log, key=lambda e: e["began"]):
            print(f"  +{e['began'] - start:6.3f}s {e['source']:7} GET {e['range']:24} "
                  f"If-Range={e['if_range'] or '-'} {e['status']} sent={e['sent']}"
                  f"{' slow' if e['slow'] else ''}")
    return detail


def measure(driver, case, data, digest, verbose, labs=False):
    # Each sample gets new sockets, queue state, host limits and output. The
    # existing test harness disables proxies and bounds driver lifetime.
    with tempfile.TemporaryDirectory(prefix="rill-adaptive-run-") as temp, ExitStack() as stack:
        q = QueueTests()
        q.driver = driver
        q.state = Path(temp) / "state"
        q.folder = Path(temp) / "downloads"
        q.folder.mkdir()
        q.origin = stack.enter_context(fixture())
        origins = [q.origin]
        pace(q.origin, case, data, "primary")
        options = {}
        if case in ("primary", "mirror"):
            options["sha256"] = digest
        if case == "mirror":
            mirror = stack.enter_context(fixture())
            origins.append(mirror)
            pace(mirror, case, data, "mirror")
            options["mirrors"] = [mirror.base_url + PATH]

        q.start()
        try:
            settings = {}
            if labs:
                settings["labs"] = dict(predictive=True, endgame=True, disk=True, protocols=True)
            q.configure(connections=4, limit=0, **settings)
            start = perf_counter()
            job_id, = q.add(PATH, **options)
            job = q.wait_job(job_id, "completed")
            elapsed = perf_counter() - start
        finally:
            q.stop()

        q.assertEqual((job["done"], job["total"]), (SIZE, SIZE))
        q.assertIsNone(job["error"])
        q.assertEqual(Path(job["folder"]), q.folder)
        q.assertTrue((q.folder / job["name"]).read_bytes() == data, "File bytes differ")
        q.assertFalse(q.staging(job_id).exists())
        return elapsed, check_requests(q, origins, case, start, verbose)


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--driver", type=Path, default=DRIVER)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--cases", nargs="+", choices=(*DEFAULT_CASES, "primary", "mirror"),
                        default=DEFAULT_CASES)
    parser.add_argument("--requests", action="store_true", help="print each origin's request log")
    parser.add_argument("--compare-labs", action="store_true",
                        help="Alternate default runs with predictive splitting, endgame racing, "
                             "disk-aware buffering and protocol selection enabled")
    args = parser.parse_args()
    if args.repeats < 1 or not args.driver.is_file():
        parser.error("Supply an existing --driver and at least one repeat")

    data = payload(SIZE)
    digest = hashlib.sha256(data).hexdigest()
    print(f"Loopback only, {SIZE // MIB} MiB, four connections, 20 ms status polling. "
          f"Per response: fast {FAST // MIB}, slow {SLOW // MIB}, "
          f"mirror test primary {PRIMARY // MIB} MiB/s.\nPayload SHA-256 {digest}")
    modes = [False, True] if args.compare_labs else [False]
    labels = {False: "default " if args.compare_labs else "", True: "Labs "}
    samples = {(case, labs): [] for case in args.cases for labs in modes}
    with tempfile.TemporaryDirectory(prefix="rill-adaptive-") as temp:
        driver = shutil.copy(args.driver, Path(temp) / args.driver.name)
        print(f"Driver {args.driver} SHA-256 {hashlib.sha256(driver.read_bytes()).hexdigest()}", flush=True)
        cases = list(dict.fromkeys(args.cases))
        for run in range(1, args.repeats + 1):
            for case in cases:
                for labs in modes:
                    elapsed, detail = measure(driver, case, data, digest, args.requests, labs)
                    samples[case, labs].append(elapsed)
                    print(f"Run {run} {case:8} {labels[labs]}{elapsed:.3f} s, {detail}, bytes OK", flush=True)
            modes.reverse()
            cases = cases[1:] + cases[:1]
    for (case, labs), times in samples.items():
        mid = median(times)
        print(f"{case:8} {labels[labs]}median {mid:.3f} s ({SIZE / MIB / mid:.2f} MiB/s), "
              f"min {min(times):.3f}, max {max(times):.3f}, n={len(times)}")


if __name__ == "__main__":
    main()
