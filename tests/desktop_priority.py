"""Exercise queue priority, temporary limits and window close in a hidden debug app."""

import os
import re
import shutil
import subprocess
import tempfile
import threading
import time
from contextlib import contextmanager
from pathlib import Path

from desktop_driver import ROOT, app
from fixture import fixture, payload
from playwright.sync_api import expect


@contextmanager
def disposable_folder():
    state = tempfile.TemporaryDirectory(dir=ROOT / ".qa", prefix="priority-")
    try:
        yield Path(state.name)
    finally:
        # WebView2 subprocesses can retain an open cache file after Rill exits.
        for attempt in range(31):
            try:
                state.cleanup()
                break
            except OSError as exc:
                if attempt == 30 or exc.winerror not in (5, 32, 145):
                    raise
                time.sleep(0.1)


def supports_streams(folder):
    """Distinguish missing Internet marks from a volume without named streams."""
    probe = folder / "stream-probe"
    probe.touch()
    try:
        stream = Path(f"{probe}:rill-test")
        stream.write_bytes(b"probe")
        assert stream.read_bytes() == b"probe"
        return True
    except OSError as exc:
        if exc.winerror not in (1, 50, 123):  # invalid function, unsupported, invalid name
            raise
        return False
    finally:
        probe.unlink()


def run():
    with fixture() as origin, disposable_folder() as folder:
        profile = folder / "state"
        dest = folder / "downloads"
        dest.mkdir()
        streams = supports_streams(dest)
        # Avoid locking Cargo's output while the desktop test is running.
        exe = shutil.copyfile(ROOT / "target/debug/Rill.exe", folder / "Rill.exe")
        large_size = 7 * 1024**2 + 137
        small_size = 1024**2 + 193
        large = f"/slow/archive.zip?size={large_size}&delay=12"
        small = f"/slow/priority.pdf?size={small_size}&delay=16"
        forwarded = origin.base_url + "/file/forwarded.bin?size=49157"

        # Keep the priority request in flight until we observe both row states,
        # even on machines where the hidden WebView paints infrequently.
        release = threading.Event()

        def hold_priority(handler):
            if handler.path == small and handler.headers.get("If-Range"):
                release.wait(12)
            return False

        origin.before_request = hold_priority
        with app(profile, exe=exe, hidden=True) as (page, errors):
            loc = page.locator

            def accept():
                loc("#accept").click()
                loc("#dialog").wait_for(state="hidden")

            def row(name):
                return loc(".item").filter(has=page.get_by_text(name, exact=True))

            def menu(label):
                page.get_by_role("menuitem", name=label, exact=True).click()

            loc("#settings").click()
            loc("#save-to").fill(str(dest))
            loc("#concurrent").select_option("1")
            loc("#connections").select_option("1")
            loc("#retries").select_option("0")
            loc("#cap").fill("3072")
            expect(loc("#tray-setting")).to_be_checked()
            expect(loc("#keep-awake")).not_to_be_checked()
            loc("#keep-awake").check()
            accept()
            loc("#settings").click()
            expect(loc("#keep-awake")).to_be_checked()
            accept()
            expect(loc("#limit span")).to_have_text("3 MB/s")

            loc("#new").click()
            loc("#urls").fill("\n".join(origin.base_url + path for path in (large, small)))
            accept()
            archive = row("archive.zip")
            priority = row("priority.pdf")
            progress = archive.get_by_role("progressbar")
            expect(archive).to_have_attribute("data-status", "downloading")
            expect(progress).to_have_attribute("aria-valuenow", re.compile(r"^[1-9]\d?$"))
            expect(priority).to_have_attribute("data-status", "queued")
            assert not any(r["path"] == small for r in origin.requests)
            try:
                priority.locator(".more").click()
                menu("Finish this first")
                expect(loc("#priority-name")).to_be_visible()
                expect(loc("#priority-name")).to_have_text("priority.pdf")
                expect(priority).to_have_attribute("data-status", "downloading")
                expect(archive).to_have_attribute("data-status", "queued")
            finally:
                release.set()

            expect(priority).to_have_attribute("data-status", "completed", timeout=15000)
            expect(loc("#priority")).to_be_hidden()
            expect(archive).to_have_attribute("data-status", "downloading")
            assert (dest / "priority.pdf").read_bytes() == payload(small_size)
            assert not (dest / "archive.zip").exists()
            print("Priority finished first and the queue resumed automatically", flush=True)

            loc("#limit").click()
            menu("1 MB/s for 15 minutes")
            expect(loc("#limit.temporary span")).to_contain_text("1 MB/s")
            expect(loc("#limit")).to_have_attribute("title", re.compile("^Temporary limit until .+"))
            loc("#limit").click()
            menu("Restore usual speed")
            expect(loc("#limit:not(.temporary) span")).to_have_text("3 MB/s")

            # The same WebView should keep receiving progress after close. A second
            # launch should hand off a link to that instance without opening a window.
            expect(archive).to_have_attribute("data-status", "downloading")
            loc('[data-window="close"]').click()
            before = progress.get_attribute("aria-valuenow")
            expect(progress).not_to_have_attribute("aria-valuenow", before)
            subprocess.run(
                [exe, forwarded],
                cwd=folder,
                check=True,
                timeout=10,
                env={
                    **os.environ,
                    "RILL_DATA_DIR": str(profile),
                    "RILL_TEST_BACKGROUND": "1",
                    "NO_PROXY": "*",
                },
                creationflags=subprocess.CREATE_NO_WINDOW,
            )
            expect(loc("#urls")).to_have_value(forwarded)
            expect(loc("#save-to")).to_have_value(str(dest))
            accept()
            expect(archive).to_have_attribute("data-status", "completed", timeout=25000)
            expect(row("forwarded.bin")).to_have_attribute("data-status", "completed")
            expect(loc(".item")).to_have_count(3)
            assert (dest / "archive.zip").read_bytes() == payload(large_size)
            assert (dest / "forwarded.bin").read_bytes() == payload(49157)
            loc("#settings").click()
            loc("#keep-awake").uncheck()
            accept()
            assert not errors, errors

        # One connection and a file below the block threshold yield one initial
        # range and exactly one continuation. A restart at byte zero must fail.
        ranges = [r for r in origin.requests if r["if_range"]]
        assert [r["path"] for r in ranges[:3]] == [large, small, large], ranges
        first, resumed = [r for r in ranges if r["path"] == large]
        assert first["range"] == f"bytes=0-{large_size - 1}", first
        assert resumed["if_range"] == first["etag"] and resumed["status"] == 206, resumed
        start, end = map(int, resumed["range"].removeprefix("bytes=").split("-"))
        assert 0 < start <= end == large_size - 1, resumed
        if streams:
            for name in ("archive.zip", "priority.pdf", "forwarded.bin"):
                mark = Path(f"{dest / name}:Zone.Identifier").read_text(encoding="ascii")
                assert mark.splitlines() == ["[ZoneTransfer]", "ZoneId=3"], mark
        print(f"Resumed at byte {start}. Temporary limit, tray close and handoff passed.")
        print("Internet marks verified" if streams else "Named streams unsupported on test volume")


if __name__ == "__main__":
    run()
