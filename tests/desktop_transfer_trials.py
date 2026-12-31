"""Opt-in WebView test of the Adaptive preset and a fluctuating transfer.

Run python -B tests/desktop_transfer_trials.py after cargo build --bins.
Only a temporary queue and a local HTTP fixture are used.
"""
import argparse
import json
import re
import tempfile
import threading
import time
from pathlib import Path

import fixture
from desktop_driver import ROOT, app, screenshot
from playwright.sync_api import expect


MIB = 1024 ** 2
SIZE = 112 * MIB
PATH = f"/range/Coastline.zip?size={SIZE}"


def check_site_sharing(preview):
    size = 5 * MIB + 17
    names = ("Morning.bin", "Evening.bin")
    with fixture.fixture() as server, tempfile.TemporaryDirectory(
            dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp:
        state = Path(tmp)
        dest = state / "files"
        dest.mkdir()
        settings = dict(folder=str(dest), connections=4, concurrent=2, retries=0,
                        auto_mirrors=False, tray=False)
        (state / "queue.json").write_text(json.dumps(dict(settings=settings, jobs=[])), "utf-8")
        with app(state, exe=preview or ROOT / "target/debug/Rill.exe") as (page, errors):
            loc = page.locator
            first, second = (loc(".item").filter(has_text=name) for name in names)
            doctor = loc("#lab-doctor")

            def inspect():
                first.click(button="right")
                page.get_by_role("menuitem", name="Download Doctor").click()

            with server.hold_responses(4, segments=True) as ready:
                loc("#new").click()
                loc("#urls").fill("\n".join(f"{server.base_url}/range/{name}?size={size}" for name in names))
                loc("#accept").click()
                expect(loc("#dialog")).to_be_hidden()
                assert ready.wait(5), server.requests
                inspect()
                expect(doctor).to_contain_text("2 / 4")
                expect(doctor).to_contain_text("Several downloads share")
                screenshot(page, "trials-sharing")
                loc("#cancel").click()
                second.locator(".main-action").click()
                expect(second).to_have_attribute("data-status", "paused")
                inspect()
                expect(doctor).to_contain_text("4 / 4")
                expect(doctor).not_to_contain_text("Several downloads share")
                loc("#cancel").click()
            expect(first).to_have_attribute("data-status", "completed", timeout=10_000)
            second.locator(".main-action").click()
            expect(second).to_have_attribute("data-status", "completed", timeout=10_000)
            for name in names:
                assert (dest / name).read_bytes() == fixture.payload(size)
            assert not errors, errors
    print("Doctor explained shared slots and cleared the hint after pause. Both files matched.")


def run(preview=None):
    check_site_sharing(preview)
    burst = threading.Event()
    started = None

    def variable_rate(request):
        nonlocal started
        if request.headers.get("Range") == "bytes=0-0":
            time.sleep(0.16)
            return False
        if burst.is_set():
            return False
        a, b = fixture._parse_range(request.headers["Range"], SIZE)
        request._headers(206, {
            "ETag": f'"rill-1-{SIZE}"', "Content-Length": b - a,
            "Content-Range": f"bytes {a}-{b-1}/{SIZE}",
        })
        # One connection alternating between 1 and 3 MiB/s every five
        # seconds. Keep the same phase across successive range requests.
        if started is None:
            started = time.monotonic()
        for chunk in fixture._chunks(a, b, 1):
            a += len(chunk)
            periods, position = divmod(a, 20 * MIB)
            seconds = min(position, 5 * MIB) / MIB + max(0, position - 5 * MIB) / (3 * MIB)
            delay = started + 10 * periods + seconds - time.monotonic()
            if delay > 0:
                burst.wait(delay)
            request.wfile.write(chunk)
        return True

    with fixture.fixture() as server, tempfile.TemporaryDirectory(
            dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp:
        server.before_request = variable_rate
        state = Path(tmp)
        dest = state / "files"
        dest.mkdir()
        settings = dict(folder=str(dest), connections=1, retries=0, auto_mirrors=False)
        if not preview:
            settings["tray"] = False
        (state / "queue.json").write_text(json.dumps(dict(settings=settings, jobs=[])), "utf-8")
        with app(state, exe=preview or ROOT / "target/debug/Rill.exe") as (page, errors):
            loc = page.locator
            if preview:
                expect(loc(".brand h1")).to_have_text("Rill Labs")
                expect(loc("#connect")).to_be_hidden()
                expect(loc("#check-updates")).to_be_hidden()
                page.keyboard.press("Control+m")
                expect(loc("#mini")).to_be_visible()
                expect(loc("#mini-grip span")).to_have_text("Rill Labs")
                expect(loc("#mini-name")).to_have_text("Open Rill Labs to add a download")
                loc("#mini-restore").click()
                expect(loc("#mini")).to_be_hidden()
                loc("#settings").click()
                expect(loc("#tray-setting")).not_to_be_checked()
                expect(loc("#panel-general")).not_to_contain_text("browser downloads")
                if loc("#tray-setting").is_enabled():
                    expect(loc("#panel-general")).to_contain_text("Keep downloads running when the window closes.")
                loc("#cancel").click()
                loc("#options").click()
                expect(page.get_by_role("menuitem", name="Quit Rill Labs")).to_be_visible()
                page.get_by_role("menuitem", name="Changelog").click()
                expect(loc("#release-history details").first).to_contain_text("Rill Labs · Preview")
                loc("#cancel").click()
                page.get_by_role("button", name="Transfer tuning").click()
                expect(page.get_by_role("radio", name="Adaptive", exact=True)).to_be_checked()
            else:
                expect(loc(".brand h1")).to_have_text("Rill")
                loc("#options").click()
                page.get_by_role("menuitem", name="Rill Labs").click()
                expect(page.get_by_role("radio", name="Standard", exact=True)).to_be_checked()
                page.get_by_role("radio", name="Adaptive", exact=True).check()
            screenshot(page, "trials-adaptive")
            loc("#accept").click()
            loc("#new").click()
            loc("#urls").fill(server.base_url + PATH)
            loc("#accept").click()
            row = loc(".item[data-status=downloading]")
            row.locator(".file").click()
            expect(loc("#inspect-time")).to_have_text(re.compile(r"\d.+–\d"), timeout=36_000)
            expect(row.locator(".time")).to_have_attribute("title", re.compile(r"At recent speeds"))
            expect(row.locator(".time")).not_to_have_text(re.compile("–"))
            screenshot(page, "trials-transfer")
            row.click(button="right")
            page.get_by_role("menuitem", name="Download Doctor").click()
            doctor = loc("#lab-doctor")
            for line in ("Active connections / limit", "1 / 1", "Time left at recent speeds", "Last resume point",
                         "Smart range size", "Up to 16 MB"):
                expect(doctor).to_contain_text(line)
            expect(doctor).not_to_contain_text("Waiting for first save")
            screenshot(page, "trials-doctor")
            loc("#cancel").click()
            row.locator(".file").dblclick()
            expect(loc("#detail-time")).to_have_text(re.compile("–"))
            loc("#cancel").click()
            loc("#inspect-action").click()
            expect(loc("#inspect-action")).to_have_text("Resume")
            expect(loc("#inspect-time")).to_have_text("—")
            expect(loc(".item .time")).to_have_attribute("title", "")
            burst.set()
            loc("#inspect-action").click()
            expect(loc(".item[data-status=completed]")).to_have_count(1, timeout=15_000)
            assert not errors, errors
            with (dest / "Coastline.zip").open("rb") as file:
                for chunk in fixture._chunks(0, SIZE, 1):
                    assert file.read(len(chunk)) == chunk
                assert not file.read(1)
    print("Adaptive preset, variable ETA, Doctor, pause, resume and final file passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--preview", type=Path, help="debug preview executable built with RILL_LABS_PREVIEW=1")
    run(parser.parse_args().preview)
