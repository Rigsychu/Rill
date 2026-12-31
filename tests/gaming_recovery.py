"""Loopback Gaming regression. Build the debug driver, then run python -B tests/gaming_recovery.py."""

import threading
import unittest

if __package__:
    from . import labs_soak
else:
    import labs_soak


class GamingRecovery(labs_soak.CombinedLabs):
    def test_recovers_while_the_server_stays_slow(self):
        size = 192 * labs_soak.MIB
        path = f"/range/latency-shift.bin?size={size}"
        delayed = threading.Event()
        settings = dict(connections=1, auto_mirrors=False, limit=10 * labs_soak.MIB)
        file_limit = 9 * labs_soak.MIB
        self.configure(**settings, labs={"gaming_ms": 100})
        self.paced(size, 12 * labs_soak.MIB, self.origin, delayed)
        key, = self.add(path, speed_limit=file_limit)
        self.wait_job(key, "downloading", min_done=labs_soak.MIB)
        # The first range has already established a baseline. Keep the extra
        # 240 ms on every subsequent range, including during recovery.
        delayed.set()
        _, first, _ = self.observe(key, lambda j, p, m: p["gaming_limit"] > 0)
        self.assertGreater(first["delay"], 100)
        at_recovery, recovered, _ = self.observe(
            key, lambda j, p, m: p["gaming_limit"] > 0 and p["delay"] <= 100,
        )
        # Require a sustained climb past the first cut, not a single small
        # adjustment or an idle timeout that simply removed the limiter.
        in_ramp, ramp, _ = self.observe(
            key, lambda j, p, m: p["gaming_limit"] > recovered["gaming_limit"] and p["delay"] <= 100,
        )
        self.assertGreater(in_ramp["done"], at_recovery["done"])
        later, rising, _ = self.observe(
            key, lambda j, p, m: p["gaming_limit"] > first["gaming_limit"] and p["delay"] <= 100,
        )
        self.assertGreater(rising["gaming_limit"], ramp["gaming_limit"])
        self.assertGreater(later["done"], in_ramp["done"])
        print("Gaming cap at first cut, adjusted baseline and recovery:",
              first["gaming_limit"], recovered["gaming_limit"], rising["gaming_limit"], flush=True)

        self.configure(**settings, labs={})
        snap = self.call("snapshot")
        self.assertEqual(snap["performance"]["gaming_limit"], 0)
        self.assertIsNone(snap["performance"]["delay"])
        self.assertEqual(snap["effective_limit"], settings["limit"])
        self.assertEqual(snap["jobs"][0]["speed_limit"], file_limit)
        self.verify_output(key, size)

        # One ordinary range capability check followed by exactly one copy
        # of each file byte. Gaming must not issue extra measurement requests.
        probe, *segments = self.origin.requests
        self.assertEqual(probe["range"], "bytes=0-0")
        offset = 0
        for request in segments:
            self.assertEqual(request["path"], path)
            self.assertEqual(request["status"], 206)
            start, end = map(int, request["range"].removeprefix("bytes=").split("-"))
            self.assertEqual(start, offset)
            offset = end + 1
        self.assertEqual(offset, size)


def load_tests(loader, tests, pattern):
    return unittest.TestSuite(GamingRecovery(name) for name in loader.getTestCaseNames(GamingRecovery)
                              if name in vars(GamingRecovery))


if __name__ == "__main__":
    unittest.main(verbosity=2)
