"""Paired, synthetic HTTP download trials for two Rill queue drivers (Python 3.10+).

    python -B tests/lab_trials.py --baseline old/driver.exe --candidate new/driver.exe --smoke
    python -B tests/lab_trials.py --baseline old/driver.exe --repeats 4 --json trials.json
    python -B tests/lab_trials.py --baseline old/driver.exe --cases rtt shared --smart-ranges

Each pair runs back to back, alternating which binary goes first each round.
Each sample starts with an empty queue, fresh loopback origins and no proxy or
automatic mirror discovery. Time runs from add through the first completed
status, including disk writes and Rill's checksum pass for the mirror case.
Independent file verification, setup and teardown are outside the timer.
first_progress_s is the first positive byte count observed by polling. It
can lag behind the first primary data request or coincide with completion.

rtt     Fixed delay before every response, then high per-response bandwidth
probe   Same size and bandwidth as rtt, delay only the one-byte probe
shared  One aggregate byte budget regardless of connection count
shared_rtt  Same aggregate byte budget plus a delay on every response
tail    Only the first response for the final range is slow
mirror  Delayed manual mirror with sample checks and a known SHA-256
local   Unpaced local range server, sensitive to disk speed and polling noise

These are loopback models, not internet or browser speed estimates. No timing
or speedup is required to pass. Paired speedup is baseline time divided by
candidate time. Progress goes to stderr and results are JSON.
"""

import argparse
import hashlib
import json
import shutil
import sys
import tempfile
import threading
from contextlib import ExitStack
from dataclasses import asdict, dataclass, replace
from pathlib import Path
from statistics import median
from time import perf_counter, sleep

if __package__:
    from . import fixture, test_queue
else:
    import fixture
    import test_queue


MIB = 1024**2
CHUNK = 128 * 1024
PATH = "/range/trial.bin"
POLL_MS = 10
LABS = dict(predictive=True, endgame=True, disk=True, protocols=True)
ADAPTIVE = dict(smart_ranges=True, predictive=True, disk=True, shadow=True)


@dataclass(frozen=True)
class Case:
    size_mib: int
    response_mib_s: int = 0
    delay_ms: int = 0
    probe_delay_ms: int = 0
    shared_mib_s: int = 0
    tail_mib_s: int = 0
    mirror_mib_s: int = 0
    mirror_delay_ms: int = 0


CASES = {
    "rtt": Case(256, response_mib_s=64, delay_ms=160),
    "probe": Case(256, response_mib_s=64, probe_delay_ms=160),
    "shared": Case(256, shared_mib_s=64),
    "shared_rtt": Case(256, shared_mib_s=64, delay_ms=160),
    "tail": Case(96, response_mib_s=14, tail_mib_s=2),
    "mirror": Case(96, response_mib_s=8, mirror_mib_s=16, mirror_delay_ms=200),
    "local": Case(128),
}


class SharedLink:
    """Schedule bytes on a single clock across all response threads."""

    def __init__(self, mib_s):
        self.rate = mib_s * MIB
        self.lock = threading.Lock()
        self.due = 0

    def reserve(self, length):
        with self.lock:
            # Idle time earns no credit. Never hold the lock during sleep or I/O.
            self.due = max(self.due, perf_counter()) + length / self.rate
            return self.due


def attach(origin, source, case, body):
    """Serve precomputed bytes and count completed socket writes, including overlaps."""
    link = SharedLink(case.shared_mib_s) if case.shared_mib_s else None
    rate = case.response_mib_s if source == "primary" else case.mirror_mib_s
    delay_ms = case.delay_ms if source == "primary" else case.mirror_delay_ms
    tag = f'"rill-1-{len(body)}"'

    def serve(handler):
        requested = handler.headers.get("Range", "")
        if handler.command != "GET" or handler.path != PATH:
            handler._empty(400)
            return True
        try:
            start, stop = fixture._parse_range(requested, len(body))
        except ValueError:
            handler._empty(416)
            return True

        # Select by offset. A later helper requesting the same suffix gets
        # normal bandwidth even if the original socket is still draining.
        slow = bool(case.tail_mib_s and stop == len(body)
                    and origin.attempt("GET", "tail") == 1)
        bps = (case.tail_mib_s if slow else rate) * MIB
        entry = dict(source=source, method="GET", path=PATH, status=206,
                     range=requested, if_range=handler.headers.get("If-Range"),
                     etag=tag, length=stop - start, slow=slow, sent=0,
                     began=perf_counter(), finished=threading.Event())
        origin.record(entry)
        try:
            wait_ms = delay_ms + (case.probe_delay_ms if requested == test_queue.PROBE else 0)
            if wait_ms:
                sleep(wait_ms / 1000)
            handler.send_response(206)
            handler.send_header("Content-Type", "application/octet-stream")
            handler.send_header("Accept-Ranges", "bytes")
            handler.send_header("Content-Range", f"bytes {start}-{stop - 1}/{len(body)}")
            handler.send_header("Content-Length", str(stop - start))
            handler.send_header("ETag", tag)
            handler.end_headers()
            epoch = perf_counter()
            for offset in range(start, stop, CHUNK):
                end = min(offset + CHUNK, stop)
                # Absolute deadlines avoid accumulating scheduler jitter.
                if link or bps:
                    due = link.reserve(end - offset) if link else epoch + (end - start) / bps
                    delay = due - perf_counter()
                    if delay > 0:
                        sleep(delay)
                if origin.stopping.is_set():
                    break
                handler.wfile.write(body[offset:end])
                entry["sent"] = end - start
        finally:
            entry["ended"] = perf_counter()
            entry["finished"].set()
        return True

    origin.before_request = serve


def primary_can_finish(case, connections, labs):
    # The primary can start even the last range while checks are pending.
    # Allow a partially consumed final wave, plus half a second for jitter.
    return bool(case.mirror_mib_s and labs.get("smart_ranges") and
                case.size_mib <= connections * case.response_mib_s
                * (4 * case.mirror_delay_ms / 1000 + 0.5))


def request_stats(q, origins, case, start, allow_early_finish):
    records = []
    for index, origin in enumerate(origins):
        log = origin.requests
        optional = allow_early_finish and index > 0
        if optional and not log:
            continue  # A tiny file can finish before even the mirror probe.
        q.assertTrue(log, "No requests at a configured origin")
        q.assertEqual(log[0]["range"], test_queue.PROBE)
        for entry in log:
            q.assertEqual(entry["status"], 206, entry)
            q.assertTrue(entry["finished"].wait(2), entry)
            validator = None if entry["range"] == test_queue.PROBE else entry["etag"]
            q.assertEqual(entry["if_range"], validator)
            records.append(dict(source=entry["source"], range=entry["range"],
                                length=entry["length"], start_s=entry["began"] - start,
                                end_s=entry["ended"] - start, sent=entry["sent"],
                                slow=entry["slow"]))
        # Mirror admission alone fetches one byte and three 4 KiB samples.
        if not optional:
            q.assertTrue(any(e["sent"] > 4096 for e in log), "Origin supplied no file data")
    records.sort(key=lambda r: r["start_s"])
    q.assertEqual(sum(r["slow"] for r in records), int(bool(case.tail_mib_s)))
    sent = sum(r["sent"] for r in records)
    data = [r for r in records if r["length"] > 4096]
    first = next(r["start_s"] for r in data if r["source"] == "primary")
    # Overlap at the server, including writes to a socket the client may
    # already have closed. This is not a count of the client's active lanes.
    boundaries = [(r["start_s"], 1) for r in data] + [(r["end_s"], -1) for r in data]
    peak = active = 0
    for _, change in sorted(boundaries):
        active += change
        peak = max(peak, active)
    stats = dict(request_count=len(records), data_requests=len(data),
                 sent_bytes=sent, first_primary_data_request_s=first,
                 max_range_bytes=max(r["length"] for r in data),
                 peak_server_responses=peak,
                 extra_bytes=sent - case.size_mib * MIB, requests=records)
    if case.mirror_mib_s:
        # Includes the verification GETs, excludes data requests even if cancelled.
        checks = [r for r in records if r["source"] == "mirror" and r["length"] <= 4096]
        complete = len(checks) == 4 and all(r["sent"] == r["length"] for r in checks)
        checks_end = max(r["end_s"] for r in checks) if complete else None
        stats["mirror_checks_end_s"] = checks_end
        stats["primary_started_during_checks"] = first < checks_end if complete else None
        mirror_data = [r for r in data if r["source"] == "mirror"]
        if mirror_data:
            total = case.size_mib * MIB
            samples = [f"bytes={a}-{a + 4095}" for a in (0, (total - 4096) // 2, total - 4096)]
            q.assertTrue(complete)
            q.assertEqual([r["range"] for r in checks], [test_queue.PROBE, *samples])
            q.assertEqual([r["range"] for r in records if r["source"] == "primary"
                           and r["length"] <= 4096], [test_queue.PROBE, *samples])
            q.assertGreaterEqual(mirror_data[0]["start_s"], checks[-1]["start_s"])
        stats["mirror_data_bytes"] = sum(r["sent"] for r in mirror_data)
    return stats


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        while chunk := stream.read(MIB):
            digest.update(chunk)
    return digest.hexdigest()


def measure(driver, case, body, expected, connections, labs, smoke):
    with tempfile.TemporaryDirectory(prefix="rill-trial-") as temp, ExitStack() as stack:
        q = test_queue.QueueTests()
        q.driver = driver
        q.state = Path(temp) / "state"
        q.folder = Path(temp) / "downloads"
        q.folder.mkdir()
        q.origin = stack.enter_context(fixture.fixture())
        origins = [q.origin]
        attach(q.origin, "primary", case, body)
        options = {}
        if case.mirror_mib_s:
            mirror = stack.enter_context(fixture.fixture())
            origins.append(mirror)
            attach(mirror, "mirror", case, body)
            options = dict(mirrors=[mirror.base_url + PATH], sha256=expected)

        q.start()
        try:
            q.configure(connections=connections, limit=0, auto_mirrors=False, labs=labs)
            settings = q.call("snapshot")["settings"]
            q.assertEqual((settings["connections"], settings["limit"], settings["auto_mirrors"]),
                          (connections, 0, False))
            for name in set(ADAPTIVE) | set(LABS) | {"memory"}:
                q.assertEqual(settings["labs"].get(name, False), labs.get(name, False), name)
            first_progress = None
            start = perf_counter()
            job_id, = q.add(PATH, **options)
            # Leave headroom beyond QueueTests.wait_job's seven seconds on
            # busy hosts, within its 25 s process watchdog.
            while True:
                job = q.call("target", id=job_id)
                elapsed = perf_counter() - start
                if first_progress is None and job["done"] > 0:
                    first_progress = dict(first_progress_s=elapsed,
                                          first_progress_bytes=job["done"])
                if job["status"] == "completed":
                    break
                if job["status"] == "failed" or elapsed > 20:
                    q.fail(f"Trial failed or timed out after {elapsed:.3f} s: {job}")
                sleep(POLL_MS / 1000)
        finally:
            q.stop()

        q.assertEqual((job["done"], job["total"]), (len(body), len(body)))
        q.assertIsNone(job["error"])
        q.assertEqual(Path(job["folder"]), q.folder)
        # A fast primary can finish before the end of verification or leave
        # no ranges for the mirror. This is correct for small files and on
        # high lane counts. Keep the standard mirror trial strict.
        allow_early_finish = smoke or primary_can_finish(case, connections, labs)
        stats = request_stats(q, origins, case, start, allow_early_finish)
        if case.mirror_mib_s:
            q.assertEqual(job["sha256"], expected)
            if stats["mirror_data_bytes"] or not allow_early_finish:
                q.assertEqual(job["matched_mirrors"], 1)
        actual = sha256(q.folder / job["name"])
        q.assertEqual(actual, expected)
        q.assertFalse(q.staging(job_id).exists())
        return dict(elapsed_s=elapsed, useful_mib_s=case.size_mib / elapsed,
                    sha256=actual, assists=job.get("assists", 0),
                    matched_mirrors=job.get("matched_mirrors", 0), **first_progress,
                    **stats)


def schedule(cases, repeats):
    cases = list(dict.fromkeys(cases))
    for index in range(repeats):
        order = ("baseline", "candidate") if index % 2 == 0 else ("candidate", "baseline")
        for case in cases:
            yield index + 1, case, order
        cases = cases[1:] + cases[:1]


def summarize(pairs):
    ratios = [p["baseline"]["elapsed_s"] / p["candidate"]["elapsed_s"] for p in pairs]
    deltas = [p["baseline"]["elapsed_s"] - p["candidate"]["elapsed_s"] for p in pairs]
    summary = dict(pairs=len(pairs), median_paired_speedup=median(ratios),
                   median_seconds_saved=median(deltas),
                   candidate_wins=sum(d > 0 for d in deltas),
                   paired_speedups=ratios)
    for label in ("baseline", "candidate"):
        times = [p[label]["elapsed_s"] for p in pairs]
        progress = [p[label]["first_progress_s"] for p in pairs]
        summary[label] = dict(median_s=median(times), min_s=min(times), max_s=max(times),
                              median_first_progress_s=median(progress),
                              median_useful_mib_s=median(p[label]["useful_mib_s"] for p in pairs),
                              median_extra_bytes=median(p[label]["extra_bytes"] for p in pairs),
                              median_max_range_bytes=median(p[label]["max_range_bytes"] for p in pairs),
                              median_peak_server_responses=median(p[label]["peak_server_responses"]
                                                                for p in pairs),
                              median_requests=median(p[label]["request_count"] for p in pairs))
    return summary


def lab_settings(args):
    if args.adaptive:
        return {"baseline": {}, "candidate": ADAPTIVE.copy()}
    baseline = LABS.copy() if args.labs else {}
    candidate = LABS.copy() if args.labs or args.candidate_labs else {}
    if args.smart_ranges:
        candidate["smart_ranges"] = True
    return {"baseline": baseline, "candidate": candidate}


def run(args, root):
    cases = {name: CASES[name] for name in args.cases}
    repeats = args.repeats
    if args.smoke:
        # Let verification finish before a small file drains on the primary.
        cases = {name: replace(case, size_mib=8, mirror_delay_ms=min(25, case.mirror_delay_ms))
                 for name, case in cases.items()}
        repeats = 1
    elif args.size_mib:
        cases = {name: replace(case, size_mib=args.size_mib) for name, case in cases.items()}
    drivers = {}
    labs = lab_settings(args)
    report = dict(platform=sys.platform, python=sys.version.split()[0], chunk_bytes=CHUNK,
                  connections=args.connections, poll_ms=POLL_MS, repeats=repeats,
                  smoke=args.smoke, drivers={}, cases={}, pairs=[], summary={})
    for label, path in (("baseline", args.baseline), ("candidate", args.candidate)):
        # Snapshot once so rebuilds can't change a driver between pairs.
        drivers[label] = shutil.copy(path, root / (label + path.suffix))
        report["drivers"][label] = dict(sha256=sha256(drivers[label]), labs=labs[label])

    body = memoryview(fixture.payload(max(c.size_mib for c in cases.values()) * MIB))
    for name, case in cases.items():
        digest = hashlib.sha256(body[:case.size_mib * MIB]).hexdigest()
        report["cases"][name] = dict(**asdict(case), sha256=digest)
    for repeat, name, order in schedule(cases, repeats):
        case = cases[name]
        pair = dict(repeat=repeat, case=name, order=order)
        for label in order:
            sample = measure(drivers[label], case, body[:case.size_mib * MIB],
                             report["cases"][name]["sha256"], args.connections, labs[label],
                             args.smoke)
            pair[label] = sample
            print(f"{repeat}/{repeats} {name:6} {label:9} {sample['elapsed_s']:.3f} s "
                  f"{sample['useful_mib_s']:.2f} MiB/s, {sample['request_count']} requests, "
                  "SHA-256 OK", file=sys.stderr, flush=True)
        report["pairs"].append(pair)
    for name in cases:
        summary = summarize([p for p in report["pairs"] if p["case"] == name])
        report["summary"][name] = summary
        if not args.smoke:
            print(f"{name:6} median {summary['baseline']['median_s']:.3f} s baseline, "
                  f"{summary['candidate']['median_s']:.3f} s candidate, "
                  f"{summary['median_paired_speedup']:.3f}x median paired speedup",
                  file=sys.stderr, flush=True)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--baseline", type=Path, required=True, help="reference queue driver")
    parser.add_argument("--candidate", type=Path, default=test_queue.DRIVER,
                        help="candidate queue driver (default: target/debug/examples/driver)")
    parser.add_argument("--repeats", type=int, default=4, help="pairs per case (default: 4)")
    parser.add_argument("--cases", nargs="+", choices=CASES, default=list(CASES))
    parser.add_argument("--connections", type=int, default=4, help="per-site ceiling (default: 4)")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--labs", action="store_true",
                       help="enable predictive, endgame, disk and protocols on both drivers")
    group.add_argument("--candidate-labs", action="store_true",
                       help="enable the same four Labs settings on the candidate only")
    group.add_argument("--adaptive", action="store_true",
                       help="compare the Adaptive preset against the default engine")
    parser.add_argument("--smart-ranges", action="store_true",
                        help="enable smart_ranges on the candidate only, independent of --labs")
    size = parser.add_mutually_exclusive_group()
    size.add_argument("--size-mib", type=int,
                      help="override file size for all cases (minimum 8 MiB, 20 s per sample)")
    size.add_argument("--smoke", action="store_true",
                      help="check the harness with a single 8 MiB pair per case")
    parser.add_argument("--json", type=Path, help="write the report here instead of stdout")
    args = parser.parse_args()
    if not args.baseline.is_file() or not args.candidate.is_file():
        parser.error("Supply existing binaries for --baseline and --candidate")
    if args.repeats < 1 or not 1 <= args.connections <= 16:
        parser.error("Use at least one repeat and 1 to 16 connections")
    if args.connections == 1 and "mirror" in args.cases:
        parser.error("The mirror case requires at least two connections")
    if args.size_mib is not None and args.size_mib < 8:
        parser.error("Use a payload of at least 8 MiB")
    if args.json:
        if args.json.is_dir():
            parser.error("Supply a file path for --json")
        drivers = (args.baseline, args.candidate)
        if args.json.exists() and any(args.json.samefile(path) for path in drivers):
            parser.error("Use a report path separate from the driver binaries")
        args.json.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="rill-trial-drivers-") as temp:
        report = run(args, Path(temp))
    result = json.dumps(report, indent=2) + "\n"
    if args.json:
        args.json.write_text(result, encoding="utf-8")
    else:
        sys.stdout.write(result)


if __name__ == "__main__":
    main()
