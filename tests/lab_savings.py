"""Count loopback requests and bytes for Fusion and ZIP without timing them.

python -B tests/lab_savings.py --baseline old/driver.exe --candidate new/driver.exe
"""
import argparse
import json
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

if __package__:
    from . import fusion_transfer as fusion, lab_trials, test_queue, torrent_transfer, zip_selection
else:
    import fusion_transfer as fusion
    import lab_trials
    import test_queue
    import torrent_transfer
    import zip_selection


@contextmanager
def isolated(case, module, driver):
    try:
        with patch.object(module, "DRIVER", driver):
            case.setUp()
        yield case
    finally:
        case.doCleanups()


def repeated_blocks(driver):
    data = fusion.repeated_file()
    with isolated(fusion.FusionTransfers(), torrent_transfer, driver) as q:
        with fusion.fixture() as server, q.driver():
            q.settings(connections=16)
            seen = q.source(server, data)
            job = q.wait(q.add(server, data), "completed")
            q.assertEqual(job["sha256"], fusion.digest(data))
            q.assertEqual((q.folder / job["name"]).read_bytes(), data)
            return dict(file_bytes=len(data), requests=len(seen), sha256=job["sha256"],
                        requested_bytes=sum(end + 1 - start for _, start, end in seen))


def selected_files(driver):
    entries, selected = zip_selection.compact_selection()
    with isolated(zip_selection.ZipSelection(), zip_selection, driver) as q:
        q.files(entries)
        with q.running():
            preview = q.preview()
            probes = len(q.requests)
            jobs = q.add(preview, selected, batch_limit=1)
            q.assertEqual(len(jobs), len(selected))
            for job, i in zip(jobs, selected):
                q.completed(job, entries[i][1])
            q.assertEqual(len(list(q.folder.iterdir())), len(selected))
            return dict(files=len(jobs), requests=len(q.requests), preview_requests=probes,
                        requested_bytes=sum(end - start for start, end, _ in q.requests))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, default=test_queue.DRIVER)
    args = parser.parse_args()
    report = {}
    for label, driver in vars(args).items():
        if not driver.is_file():
            parser.error(f"Missing {label} driver at {driver}")
        report[label] = dict(sha256=lab_trials.sha256(driver),
                             fusion=repeated_blocks(driver), zip=selected_files(driver))
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
