"""Opt-in queue stress test with a real driver and a single loopback origin.

    python -B tests/queue_churn.py
    python -B tests/queue_churn.py --seed 42 --restart clean --smart-ranges

Six files total just over 96 MiB, with a 256 MiB cap on response bodies.
The seed controls file lengths and per-range bursts independently of request
arrival order. Gates keep jobs active through the restart. Timeouts only
guard against hangs. There are no throughput or latency expectations.
"""

import argparse
import json
import random
import shutil
import tempfile
import threading
import time
from pathlib import Path

if __package__:
    from . import fixture, test_queue as queue
else:
    import fixture
    import test_queue as queue


MIB = 1024 * 1024
CHUNK = 64 * 1024


def bursts(origin, bodies, seed, release):
    """Serve distinct deterministic files. Cap traffic including abandoned GETs."""
    budget = 256 * MIB
    lock = threading.Lock()

    def serve(handler):
        nonlocal budget
        body = bodies.get(handler.path)
        requested = handler.headers.get("Range")
        validator = handler.headers.get("If-Range")
        if handler.command != "GET" or body is None or not requested:
            handler._empty(400)
            return True
        tag = f'"churn-{len(body)}"'
        if validator != tag and not (validator is None and requested == queue.PROBE):
            handler._empty(412)
            return True
        try:
            start, stop = fixture._parse_range(requested, len(body))
        except ValueError:
            handler._empty(416, **{"Content-Range": f"bytes */{len(body)}"})
            return True
        # Give the largest file a high-latency probe on both drivers. At
        # four initial connections its spans can exceed the normal 8 MiB.
        if not validator and len(body) > 32 * MIB and origin.stopping.wait(0.15):
            handler.close_connection = True
            return True
        handler._headers(206, {
            "Content-Type": "application/octet-stream", "Accept-Ranges": "bytes",
            "Content-Range": f"bytes {start}-{stop - 1}/{len(body)}",
            "Content-Length": stop - start, "ETag": tag,
        })
        rng = random.Random(f"{seed}/{handler.path}/{requested}")
        for offset in range(start, stop, CHUNK):
            # Leave a partial write on every long-lived lane. Even a slow
            # test machine can reconfigure, pause and kill a busy driver.
            if offset == start + 6 * CHUNK and not release.wait(60):
                handler.close_connection = True
                break
            if origin.stopping.wait(rng.choice((0, 0, 0.002, 0.008, 0.035))):
                break
            chunk = body[offset:min(offset + CHUNK, stop)]
            with lock:
                budget -= len(chunk)
                if budget < 0:
                    handler.close_connection = True
                    break
            handler.wfile.write(chunk)
        return True

    origin.before_request = serve


def checkpoint(q, key, body, paused=None):
    """Check the on-disk plan and every committed prefix with writers stopped."""
    stage = q.staging(key)
    plan = json.loads((stage / "ranges.json").read_text("utf-8"))
    q.assertEqual((plan["tag"], plan["total"]), (f'"churn-{len(body)}"', len(body)))
    prefixes = []
    cursor = 0
    path = stage / "download.part"
    q.assertEqual(path.stat().st_size, len(body))
    with path.open("rb") as partial:
        for span, saved in zip(plan["spans"], plan["saved"], strict=True):
            start, stop = span["start"], span["end"] + 1
            q.assertEqual(start, cursor)
            q.assertTrue(start < stop <= len(body) and 0 <= saved <= stop - start, span)
            cursor = stop
            if saved:
                partial.seek(start)
                q.assertTrue(partial.read(saved) == body[start:start + saved], (key, span))
                prefixes.append((start, start + saved))
    q.assertEqual(cursor, len(body))
    count = sum(plan["saved"])
    q.assertTrue(0 < count < len(body), (key, count))
    if paused is not None:
        q.assertEqual((paused["status"], paused["done"]), ("paused", count))
    return prefixes


def check_resume(q, before, paths, prefixes):
    # Helpers can change the partition, so check byte intervals, not specific
    # request counts, ordering or block widths.
    log = q.origin.requests[before:]
    for key, saved in prefixes.items():
        requests = [r for r in log if r["path"] == paths[key]]
        q.assertTrue(requests, key)
        q.assertEqual((requests[0]["range"], requests[0]["if_range"]), (queue.PROBE, None))
        segments = [r for r in requests if r["if_range"]]
        q.assertTrue(segments, (key, requests))
        for request in segments:
            first, last = map(int, request["range"].removeprefix("bytes=").split("-"))
            for start, stop in saved:
                q.assertTrue(last < start or first >= stop, (key, request, saved))


def exercise(q, bodies, release, args):
    labs = {"smart_ranges": True} if args.smart_ranges else {}
    if args.adaptive:
        labs.update(disk=True, predictive=True, shadow=True)

    def check_settings(connections, limit):
        snap = q.call("snapshot")
        settings = snap["settings"]
        q.assertEqual((settings["connections"], settings["limit"]), (connections, limit))
        q.assertEqual(snap["effective_limit"], limit)
        for name in ("smart_ranges", "disk", "predictive", "shadow"):
            q.assertEqual(settings["labs"].get(name, False), labs.get(name, False), name)
        q.assertFalse(settings["auto_mirrors"])

    def tune(connections, limit):
        q.configure(concurrent=3, connections=connections, limit=limit,
                    auto_mirrors=False, auto_resume=True, labs=labs)
        check_settings(connections, limit)

    try:
        tune(4, 0)
    except AssertionError as exc:
        if args.smart_ranges and "unknown field `smart_ranges`" in str(exc):
            raise SystemExit("This driver does not support --smart-ranges. Use a newer --driver.") from None
        raise
    ids = q.add(*bodies)
    q.assertEqual(len(set(ids)), len(bodies))
    a, b, c, d, e, f = ids
    paths = dict(zip(ids, bodies, strict=True))
    data = {key: bodies[path] for key, path in paths.items()}
    names = {key: path.rsplit("/", 1)[1] for key, path in paths.items()}
    progress = {}

    def observe(label, condition, timeout=10):
        deadline = time.monotonic() + timeout
        while True:
            snap = q.call("snapshot")
            q.assertIsNone(snap["warning"])
            q.assertCountEqual([j["id"] for j in snap["jobs"]], ids)
            jobs = {j["id"]: j for j in snap["jobs"]}
            for key, job in jobs.items():
                q.assertEqual(job["url"], q.origin.base_url + paths[key])
                q.assertIsNone(job["error"], job)
                if job["status"] in ("downloading", "verifying", "completed"):
                    q.assertEqual(job["total"], len(data[key]))
                    q.assertTrue(job["resumable"], job)
                else:
                    q.assertIn(job["total"], (None, len(data[key])))
                q.assertTrue(0 <= job["done"] <= (job["total"] or 0), job)
                q.assertTrue(all(0 <= part <= 1 for part in job["parts"]), job)
                if job["status"] in ("downloading", "paused", "verifying", "completed"):
                    q.assertGreaterEqual(job["done"], progress.get(key, 0), job)
                    progress[key] = job["done"]
                if job["status"] in ("queued", "paused", "completed"):
                    q.assertEqual((job["connections"], job["speed"], job["eta"]), (0, 0, None))
            if condition(jobs):
                return jobs
            if time.monotonic() >= deadline:
                q.fail((label, [(j["name"], j["status"], j["done"], j["note"]) for j in jobs.values()]))
            time.sleep(0.04)

    def advancing(keys, previous):
        return observe("waiting for new writes", lambda jobs: all(
            jobs[k]["status"] == "downloading" and jobs[k]["done"] > previous.get(k, 0)
            for k in keys))

    first = advancing([a, b, c], {})
    q.assertTrue(all(first[k]["status"] == "queued" for k in (d, e, f)))
    initial = next(r for r in q.requests(paths[a]) if r["if_range"])
    start, stop = fixture._parse_range(initial["range"], len(data[a]))
    initial_bytes = stop - start
    q.assertEqual(initial_bytes > 8 * MIB, args.smart_ranges)
    q.assertEqual(q.call("file_limit", ids=[a, d], limit=2 * MIB), 2)
    tune(8, 6 * MIB)
    observe("live expansion", lambda jobs: sum(j["connections"] for j in jobs.values()) > 4)
    tune(2, 3 * MIB)
    q.assertEqual(q.action("pause_all"), len(ids))
    paused = observe("pause all", lambda jobs: all(j["status"] == "paused" for j in jobs.values()))
    saved = {k: checkpoint(q, k, data[k], paused[k]) for k in (a, b, c)}
    done = {k: j["done"] for k, j in paused.items()}
    q.assertEqual([done[k] for k in (d, e, f)], [0, 0, 0])
    before = len(q.origin.requests)
    q.assertEqual(q.action("resume", a, b), 2)
    advancing([a, b], done)
    tune(6, 0)
    q.assertEqual(q.action("resume", d, e, f), 3)
    advancing([d], done)
    q.assertEqual(q.action("pause", a), 1)
    again = observe("second pause", lambda jobs: jobs[a]["status"] == "paused")
    q.assertGreater(again[a]["done"], done[a])
    second = checkpoint(q, a, data[a], again[a])
    advancing([e], done)
    q.assertEqual(q.action("resume", a), 1)
    check_resume(q, before, paths, {k: saved[k] for k in (a, b)})
    tune(5, 5 * MIB)

    # A and F are queued, C is manually paused, B/D/E are active. Wait for
    # periodic checkpoints so an abrupt exit really tests durable recovery.
    def durable(jobs):
        q.assertEqual([jobs[k]["status"] for k in (a, c, f)], ["queued", "paused", "queued"])
        for k in (b, d, e):
            q.assertEqual(jobs[k]["status"], "downloading")
            try:
                plan = json.loads((q.staging(k) / "ranges.json").read_text("utf-8"))
            except (FileNotFoundError, PermissionError):  # Atomic replacement on Windows.
                return False
            if sum(plan["saved"]) <= done[k]:
                return False
        return True

    observe("periodic checkpoints", durable)
    q.assertEqual(q.call("notifications"), [])
    q.stop(crash=args.restart == "crash")
    durable_prefixes = {k: checkpoint(q, k, data[k]) for k in (a, b, c, d, e)}
    q.assertEqual((durable_prefixes[a], durable_prefixes[c]), (second, saved[c]))
    counts = {k: sum(end - start for start, end in spans) for k, spans in durable_prefixes.items()}
    q.assertFalse(any((q.folder / name).exists() for name in names.values()))
    before = len(q.origin.requests)
    # A crash can legitimately lose writes newer than the last flush.
    progress = counts.copy()
    q.start()
    check_settings(5, 5 * MIB)
    restored = advancing([a, b, d], counts)
    q.assertEqual((restored[c]["status"], restored[c]["done"]), ("paused", counts[c]))
    q.assertEqual([restored[k]["status"] for k in (e, f)], ["queued", "queued"])
    q.assertEqual([restored[k].get("speed_limit", 0) for k in ids],
                  [2 * MIB, 0, 0, 2 * MIB, 0, 0])
    q.assertEqual(q.action("resume", c), 1)
    q.assertEqual(q.call("file_limit", ids=[a, d], limit=0), 2)
    tune(8, 0)
    release.set()

    def completed(jobs):
        return all(j["status"] == "completed" for j in jobs.values())

    finished = observe("completion", completed, timeout=18)
    check_resume(q, before, paths, durable_prefixes)
    q.assertEqual(q.call("notifications"), [{"completed": len(ids), "failed": 0}])
    final = q.call("snapshot")
    q.assertEqual((final["channels"], final["performance"]["jobs"]), ({}, {}))
    requests = q.origin.requests
    q.assertTrue(all(r["status"] == 206 for r in requests), "Unexpected HTTP response")
    q.assertEqual(set(p.name for p in q.folder.iterdir()), set(names.values()))
    q.stop()
    q.start()
    persisted = observe("completed history", completed)
    q.assertEqual(q.call("notifications"), [])
    q.assertEqual(len(q.origin.requests), len(requests))
    q.assertEqual(set(p.name for p in q.folder.iterdir()), set(names.values()))
    for k in ids:
        for job in (finished[k], persisted[k]):
            q.assertEqual((job["done"], job["total"]), (len(data[k]), len(data[k])))
            q.assertEqual((job["name"], Path(job["folder"])), (names[k], q.folder))
            q.assertTrue(job["finished"] and not job["parts"], job)
            q.assertEqual(job.get("speed_limit", 0), 0)
        q.assertTrue((q.folder / names[k]).read_bytes() == data[k], names[k])
    print(f"PASS: {len(ids)} jobs, {sum(map(len, data.values()))} exact bytes, "
          f"{sum(counts.values())} checkpointed bytes, {len(requests)} GETs, "
          f"first large-file range {initial_bytes} bytes")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--driver", type=Path, default=queue.DRIVER, help="existing example driver")
    parser.add_argument("--seed", type=int, default=20261231, help="workload seed (default 20261231)")
    parser.add_argument("--restart", choices=("clean", "crash"), default="crash",
                        help="how to stop the active driver (default crash)")
    parser.add_argument("--smart-ranges", action="store_true", help="enable Labs smart_ranges on a supporting driver")
    parser.add_argument("--adaptive", action="store_true", help="enable the full Adaptive transfer preset")
    args = parser.parse_args()
    args.smart_ranges |= args.adaptive
    if not args.driver.is_file():
        parser.error(f"No driver at {args.driver}. Supply an existing --driver.")
    print(f"seed={args.seed} restart={args.restart} smart_ranges={args.smart_ranges} "
          f"adaptive={args.adaptive} driver={args.driver}", flush=True)
    rng = random.Random(args.seed)
    bodies = {f"/range/churn-{i}.bin": memoryview(fixture.payload(mib * MIB + rng.randrange(1, CHUNK), i))
              for i, mib in enumerate((33, 15, 12, 10, 8, 18), 1)}
    with tempfile.TemporaryDirectory(prefix="rill-churn-") as temp, fixture.fixture() as origin:
        q = queue.QueueTests()
        q.driver = shutil.copy(args.driver, Path(temp) / queue.DRIVER.name)
        q.state = Path(temp) / "state"
        q.folder = Path(temp) / "downloads"
        q.folder.mkdir()
        q.origin = origin
        release = threading.Event()
        bursts(origin, bodies, args.seed, release)
        q.start()
        try:
            exercise(q, bodies, release, args)
        finally:
            release.set()
            q.stop()


if __name__ == "__main__":
    main()
