"""Run the loopback suites with isolated queues and a snapshot of one driver.

Connectivity simulation and short torrent timeouts require debug assertions
in Rill. For an optimized test driver see docs/TRANSFER-TRIALS.md.
"""
from __future__ import annotations

import argparse
import importlib
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time
import unittest

import fixture
import test_queue
import torrent_fixture


SUITES = (
    "test_queue", "connectivity", "file_limits", "host_budget", "test_recovery",
    "adaptive_transfers", "connection_tuning", "mirrors_recovery", "mirror_selection",
    "zip_selection", "torrent_selection", "torrent_transfer", "http_labs", "smart_ranges", "fusion_transfer",
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", type=Path, default=test_queue.DRIVER,
                        help="queue driver with debug assertions to snapshot before the suites")
    args = parser.parse_args()
    if not args.driver.is_file():
        parser.error(f"Build the example driver first. Missing {args.driver}")
    # Cargo can replace or briefly lock the build output between suites.
    # Give every fixture a copy of the same build, even during a rebuild.
    with tempfile.TemporaryDirectory(prefix="rill-suite-") as temp:
        test_queue.DRIVER = shutil.copy(args.driver, Path(temp) / test_queue.DRIVER.name)
        run_suites()


def run_suites():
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
