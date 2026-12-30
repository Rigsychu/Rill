"""Exercise the HTTP experiments against isolated loopback origins."""
import hashlib
import json
import threading
import time
import unittest

if __package__:
    from . import test_queue as queue
    from .fixture import fixture, payload
    from .mirrors_recovery import offsets
else:
    import test_queue as queue
    from fixture import fixture, payload
    from mirrors_recovery import offsets


MIB = 1024 * 1024
SIZE = 16 * MIB
PATH = f"/file/race.bin?size={SIZE}"
DATA = memoryview(payload(SIZE))
TAG = f'"rill-1-{SIZE}"'
DIGEST = hashlib.sha256(DATA).hexdigest()


class Experiments(queue.QueueTests):
    def test_deadline_prioritizes_next_slot_without_reordering_history(self):
        blocker = self.start_partial(concurrent=1)
        due = int(time.time() * 1000) + 600_000
        ordinary, = self.add("/range/normal.bin?size=1048576")
        later, = self.add("/range/later.bin?size=1048576", deadline=due + 60_000)
        urgent, = self.add("/range/first.bin?size=1048576", deadline=due)
        self.action("pause", blocker)
        self.wait_job(urgent, "downloading", min_done=1)
        self.assertEqual(self.call("target", id=ordinary)["status"], "queued")
        self.assertEqual(self.call("target", id=later)["status"], "queued")
        self.assertEqual([j["id"] for j in self.jobs()], [blocker, ordinary, later, urgent])
        self.call("deadline", job=urgent, deadline=None)
        self.completed(urgent, MIB)
        self.wait_job(later, "downloading", min_done=1)

    def race(self, mode):
        release = threading.Event()
        release_alternate = threading.Event()
        ready = threading.Event()
        self.configure(connections=2, labs={"endgame": True}, auto_mirrors=False)
        with fixture() as mirror:
            races = []

            def serve(request):
                a, b = offsets(request)
                if b - a <= 4096:
                    return False  # Probe and content verification.
                duplicate = request.server == mirror and b == SIZE // 2 - 1
                if duplicate:
                    races.append((a, b))
                    ready.set()
                    release_alternate.wait(8)
                request.close_connection = True
                request._headers(206, {
                    "Content-Range": f"bytes {a}-{b}/{SIZE}",
                    "Content-Length": b - a + 1,
                    "ETag": '"changed"' if duplicate and mode == "bad" else TAG,
                    "Connection": "close",
                })
                if a == 0:
                    # Two initial 8 MiB ranges. Stall only the final 16 KiB
                    # of the primary. A small unflushed prefix is permitted.
                    cut = b + 1 - 16 * 1024
                    request.wfile.write(DATA[a:cut])
                    release.wait(10)
                    a = cut
                request.wfile.write(DATA[a:b + 1])
                return True

            self.origin.before_request = mirror.before_request = serve
            try:
                job, = self.add(PATH, mirrors=[mirror.base_url + PATH], sha256=DIGEST)
                self.assertTrue(ready.wait(6), (self.origin.requests, mirror.requests))
                self.assertEqual(len(races), 1)
                a, b = races[0]
                self.assertLessEqual(b + 1 - a, SIZE // 100)
                if mode == "pause":
                    self.action("pause", job)
                    paused = self.wait_job(job, "paused")
                    release.set()
                    release_alternate.set()
                    time.sleep(0.2)
                    self.assertEqual(self.call("target", id=job)["done"], paused["done"])
                    self.action("resume", job)
                elif mode == "primary":
                    release.set()
                else:
                    if mode == "cap":
                        self.call("file_limit", ids=[job], limit=MIB)
                    elif mode == "off":
                        self.configure(connections=2, labs={}, auto_mirrors=False)
                    release_alternate.set()
                    if mode in ("bad", "cap", "off"):
                        time.sleep(0.2)
                        self.assertEqual(self.call("target", id=job)["status"], "downloading")
                        release.set()
                result = self.completed(job, SIZE)
                self.assertEqual(result["sha256"], DIGEST)
                self.assertEqual(len(races), 1)
            finally:
                release.set()
                release_alternate.set()

    def test_final_range_hedge_wins_and_cancels_stalled_primary(self):
        self.race("mirror")

    def test_primary_wins_while_hedge_is_waiting(self):
        self.race("primary")

    def test_changed_mirror_cannot_commit_speculative_data(self):
        self.race("bad")

    def test_pause_drops_both_requests_before_resume(self):
        self.race("pause")

    def test_file_cap_blocks_in_flight_hedge(self):
        self.race("cap")

    def test_turning_off_labs_abandons_hedge(self):
        self.race("off")

    def test_persistent_memory_warms_next_session_and_opt_out_forgets_it(self):
        self.configure(labs={"memory": True})
        self.stop()
        cache = self.state / "connection-memory.json"
        cache.write_text(json.dumps([{
            "key": hashlib.sha256(self.origin.base_url.encode("ascii")).hexdigest(),
            "at": int(time.time() * 1000),
            "ceiling": 4,
            "lanes": 4,
        }]), encoding="utf-8")
        self.start()
        with self.origin.hold_responses(4, segments=True) as ready:
            job, = self.add(f"/range/warm.bin?size={128 * MIB}")
            self.assertTrue(ready.wait(5), self.origin.requests)
            stats = self.call("snapshot")["performance"]["jobs"][job]
            self.assertEqual(stats["remembered"], 4)
            self.configure(labs={"memory": False})
            self.assertFalse(cache.exists())
            self.action("pause", job)
            self.wait_job(job, "paused")


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(Experiments(name) for name in loader.getTestCaseNames(Experiments)
                              if name in vars(Experiments))


if __name__ == "__main__":
    unittest.main(verbosity=2)
