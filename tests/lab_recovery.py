"""Five-minute local BitTorrent recovery check with the real release timeouts.

Use a release example driver, not the desktop app. Two separate queues test
a magnet with no seed and a stalled peer concurrently. Each uses a loopback
tracker, DHT off, uploads off, and only generated content.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile
import time

if __package__:
    from . import fixture, torrent_fixture, torrent_transfer
else:
    import fixture
    import torrent_fixture
    import torrent_transfer


@contextmanager
def queue():
    test = torrent_transfer.TorrentTransfers()
    test.setUp()
    try:
        with test.driver(timeout=385):
            test.settings(retries=0, concurrent=1, torrent_upload=False)
            yield test
    finally:
        test.doCleanups()


def wait_for_timeout(test, job_id, seconds, label):
    start = last = time.monotonic()
    while True:
        job = test.call("target", id=job_id)
        now = time.monotonic()
        if job["status"] in ("completed", "failed") or now - start > seconds + 30:
            test.assertEqual(job["status"], "failed", label)
            test.assertGreaterEqual(now - start, seconds - 2, label)
            print(f"{label} reported a timeout after {now-start:.1f} s", flush=True)
            return job, now - start
        if now - last >= 60:
            print(f"{label} after {now-start:.0f} s: {job['done']} bytes saved", flush=True)
            last = now
        time.sleep(.8)


def magnet_lookup():
    with torrent_fixture.torrent_fixture(size=12345) as swarm, fixture.fixture() as files, queue() as q:
        peers, swarm.peers = swarm.peers, b""
        job_id = q.add(swarm)
        q.wait(job_id, "connecting")
        other, = q.call("add", input={"urls": files.base_url + "/range/local.bin?size=54321",
                                      "folder": str(q.folder)})
        q.assertEqual(q.call("target", id=other)["status"], "queued")
        failed, elapsed = wait_for_timeout(q, job_id, 150, "Magnet lookup")
        q.assertNotIn(swarm.tracker, failed["error"])
        q.assertEqual(failed["done"], 0)
        q.wait(other, "completed")
        q.assertEqual((q.folder / "local.bin").read_bytes(), fixture.payload(54321))
        swarm.peers = peers
        q.assertEqual(q.call("action", action="resume", ids=[job_id]), 1)
        q.completed(job_id, swarm)
        swarm.assert_files(q.folder)
        q.assertEqual(swarm.uploaded, 0)
        return dict(elapsed_s=elapsed, next_file_verified=True, content_verified=True,
                    total=swarm.size, uploaded=swarm.uploaded)


def stalled_peer():
    block = torrent_fixture.BLOCK
    with torrent_fixture.torrent_fixture(size=80 * block, delay=.025) as swarm, queue() as q:
        job_id = q.add(swarm)
        q.wait(job_id, "downloading", lambda j: j["done"] >= block)
        swarm.delay = 355
        failed, elapsed = wait_for_timeout(q, job_id, 300, "Stalled peer")
        q.assertNotIn(swarm.tracker, failed["error"])
        q.assertTrue(block <= failed["done"] < swarm.size)
        before, lookups = len(swarm.requests), swarm.metadata_requests
        swarm.delay = .001
        q.assertEqual(q.call("action", action="resume", ids=[job_id]), 1)
        q.completed(job_id, swarm)
        q.assertEqual(swarm.metadata_requests, lookups)
        fetched = {i for i, _, _ in swarm.requests[before:]}
        q.assertEqual(len(fetched) * block, swarm.size - failed["done"])
        swarm.assert_files(q.folder)
        q.assertEqual(swarm.uploaded, 0)
        return dict(elapsed_s=elapsed, saved=failed["done"], distinct_bytes_on_retry=len(fetched) * block,
                    total=swarm.size, content_verified=True, uploaded=swarm.uploaded)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    if not args.driver.is_file():
        parser.error(f"Missing driver: {args.driver}")
    if args.json:
        if args.json.exists() and args.json.samefile(args.driver):
            parser.error("Use a report path separate from the driver")
        args.json.parent.mkdir(parents=True, exist_ok=True)
    if any(os.environ.get(key) for key in ("RILL_TEST_MAGNET_TIMEOUT_MS", "RILL_TEST_TORRENT_STALL_MS")):
        parser.error("Remove simulated timeout overrides for this test.")
    with tempfile.TemporaryDirectory() as tmp:
        torrent_transfer.DRIVER = shutil.copy(args.driver, Path(tmp) / args.driver.name)
        report = dict(driver=hashlib.sha256(torrent_transfer.DRIVER.read_bytes()).hexdigest())
        with ThreadPoolExecutor(max_workers=2) as pool:
            jobs = {fn.__name__: pool.submit(fn) for fn in (magnet_lookup, stalled_peer)}
            for name, job in jobs.items():
                report[name] = job.result()
                print(f"{name} passed: {report[name]}", flush=True)
    if args.json:
        args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
