"""Run each loopback suite with its own driver and queue in one test process."""
from __future__ import annotations

import importlib
import os
import sys
import time
import unittest

import fixture
import torrent_fixture


SUITES = (
    "test_queue", "connectivity", "file_limits", "host_budget", "test_recovery",
    "adaptive_transfers", "connection_tuning", "mirrors_recovery", "mirror_selection",
    "zip_selection", "torrent_selection", "torrent_transfer", "http_labs", "fusion_transfer",
)


def main():
    fixture._self_test()
    torrent_fixture.self_test()
    failures = []
    total = skipped = 0
    for name in SUITES:
        print(("::group::" if "GITHUB_ACTIONS" in os.environ else "") + name, flush=True)
        start = time.monotonic()
        suite = unittest.defaultTestLoader.loadTestsFromModule(importlib.import_module(name))
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        if not result.wasSuccessful() or not result.testsRun:
            failures.append(name)
        total += result.testsRun
        skipped += len(result.skipped)
        if "GITHUB_ACTIONS" in os.environ:
            print("::endgroup::")
        print(f"{name} took {time.monotonic() - start:.1f}s", flush=True)
    print(f"Transfer suites ran {total} tests with {skipped} platform skips")
    if failures:
        sys.exit("Failed suites: " + ", ".join(failures))


if __name__ == "__main__":
    main()
