"""Compare how two builds share a site when some batch probes take longer.

Run separately from throughput benchmarks. Requests are held before the first
payload byte to measure the initial allocation, then every file must finish
and match its generated contents. No public URL or existing queue is used.
"""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import shutil
import tempfile
import threading
import time

if __package__:
    from . import fixture, test_queue
else:
    import fixture
    import test_queue


SIZE = 16 * 1024 * 1024 + 1
CASES = ((4, 3, 1), (4, 4, 1), (4, 4, 2), (6, 3, 2),
         (8, 3, 1), (8, 4, 1), (8, 4, 2), (8, 5, 1), (8, 5, 2),
         (8, 5, 3), (8, 8, 3), (16, 6, 1))


def measure(driver, limit, files, delayed):
    paths = [f"/range/batch-{i}.bin?size={SIZE}" for i in range(files)]
    probes = threading.Barrier(files, timeout=6)
    release = threading.Event()
    first = threading.Event()

    def gate(request):
        if request.headers.get("Range") == test_queue.PROBE:
            probes.wait()
            if request.path in paths[-delayed:]:
                release.wait(8)
        else:
            first.set()
        return False

    with fixture.fixture() as server, tempfile.TemporaryDirectory() as folder:
        def counts():
            seen = Counter(r["path"] for r in server.requests if r["if_range"])
            return [seen[path] for path in paths]

        server.before_request = gate
        q = test_queue.QueueTests()
        q.driver = driver
        q.state = Path(folder) / "state"
        q.folder = Path(folder) / "downloads"
        q.folder.mkdir()
        q.origin = server
        q.start()
        try:
            q.configure(connections=limit, concurrent=files, auto_mirrors=False)
            with server.hold_responses(limit, segments=True):
                jobs = q.add(*paths, batch_limit=files)
                q.assertTrue(first.wait(7), "No file started after the first probes")
                time.sleep(.24)
                early = counts()
                release.set()
                # Observe the first wave before the one-second stall policy.
                time.sleep(.43)
                wave = counts()
            for job in jobs:
                q.completed(job, SIZE)
            even = sum(wave) == limit and max(wave) - min(wave) <= 1
            return dict(early=early, wave=wave, even=even, completed=len(jobs))
        finally:
            release.set()
            q.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    if args.json:
        if args.json.exists() and any(path.is_file() and args.json.samefile(path)
                                      for path in (args.baseline, args.candidate)):
            parser.error("Use a report path separate from the drivers")
        args.json.parent.mkdir(parents=True, exist_ok=True)
    results = dict(file_size=SIZE, probe_hold_ms=240, observation_ms=430, drivers={}, batches=[])
    with tempfile.TemporaryDirectory() as folder:
        drivers = {}
        for name in ("baseline", "candidate"):
            src = getattr(args, name)
            if not src.is_file():
                parser.error(f"Missing driver: {src}")
            path = shutil.copy(src.resolve(), Path(folder) / (name + src.suffix))
            drivers[name] = path
            results["drivers"][name] = hashlib.sha256(path.read_bytes()).hexdigest()
        for i, case in enumerate(CASES):
            limit, files, delayed = case
            batch = dict(limit=limit, files=files, delayed=delayed)
            for label in (reversed(drivers) if i % 2 else drivers):
                batch[label] = measure(drivers[label], *case)
            results["batches"].append(batch)
            print(f"{limit} slots, {files} files, {delayed} delayed: "
                  f"{batch['baseline']['wave']} -> {batch['candidate']['wave']}", flush=True)
    for label in drivers:
        rows = [batch[label] for batch in results["batches"]]
        print(f"{label}: {sum(r['even'] for r in rows)} of {len(rows)} even, "
              f"{sum(r['completed'] for r in rows)} files verified")
    if args.json:
        args.json.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
