"""Exercise mini mode in a hidden debug WebView with a disposable queue.

Run python -B tests/desktop_mini.py after building the debug Rill binary.
"""

import ctypes as ct
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

from desktop_driver import ROOT, app
from fixture import fixture, payload
from playwright.sync_api import expect
import release_desktop as win


get_style = win.bind(win.user, "GetWindowLongW", w.LONG, w.HWND, ct.c_int)
get_rect = win.bind(win.user, "GetWindowRect", w.BOOL, w.HWND, ct.POINTER(w.RECT))
zoomed = win.bind(win.user, "IsZoomed", w.BOOL, w.HWND)
WS_EX_TOPMOST = 0x8
WS_THICKFRAME = 0x40000
WS_MAXIMIZEBOX = 0x10000


def bounds(hwnd):
    rect = w.RECT()
    assert get_rect(hwnd, ct.byref(rect))
    return rect.left, rect.top, rect.right, rect.bottom


def check_window(page, hwnd, compact):
    assert not win.visible(hwnd), "The test must stay hidden"
    assert bool(get_style(hwnd, -20) & WS_EX_TOPMOST) == compact
    style = get_style(hwnd, -16)
    assert bool(style & WS_THICKFRAME) != compact
    assert bool(style & WS_MAXIMIZEBOX) != compact
    if compact:
        page.wait_for_function("Math.abs(innerWidth - 376) <= 1 && Math.abs(innerHeight - 116) <= 1")
        assert page.evaluate("""() => {
            const grip = document.getElementById("mini-grip");
            const surface = document.getElementById("mini");
            return getComputedStyle(grip).getPropertyValue("app-region") === "drag" &&
                surface.scrollWidth <= innerWidth && surface.scrollHeight <= innerHeight &&
                [...surface.querySelectorAll("button:not([hidden])")].every(button => {
                    const r = button.getBoundingClientRect();
                    return r.left >= 0 && r.top >= 0 && r.right <= innerWidth && r.bottom <= innerHeight &&
                        getComputedStyle(button).getPropertyValue("app-region") === "no-drag";
                });
        }""")
        expect(page.locator("main")).to_be_hidden()
        expect(page.locator(".resize:visible")).to_have_count(0)
    else:
        page.wait_for_function("innerWidth >= 819 && innerHeight >= 559")
        expect(page.locator("main")).to_be_visible()


def run():
    with win.release_tempdir() as temp, fixture() as origin:
        folder = Path(temp)
        profile, files = folder / "state", folder / "files"
        profile.mkdir()
        files.mkdir()
        exe = shutil.copyfile(ROOT / "target/debug/Rill.exe", folder / "Rill.exe")
        settings = {"folder": str(files), "concurrent": 2, "connections": 1, "tray": True, "theme": "ocean"}
        (profile / "queue.json").write_text(json.dumps({"jobs": [], "settings": settings}), encoding="utf-8")
        owners = []
        with app(profile, exe=exe, on_ready=owners.append) as (page, errors):
            hwnd = win.main_window(None, owners[0])
            assert hwnd
            initial = bounds(hwnd)
            loc, press = page.locator, page.keyboard.press
            panel = loc("#mini")

            def enter():
                press("Control+m")
                expect(panel).to_be_visible()
                check_window(page, hwnd, True)

            def restored():
                expect(panel).to_be_hidden()
                check_window(page, hwnd, False)
                assert not zoomed(hwnd) and bounds(hwnd) == initial

            # The menu is available with an empty queue. Duplicate requests
            # must not overwrite the original placement with mini dimensions.
            loc("#options").click()
            page.get_by_role("menuitem", name=re.compile("Mini mode", re.I)).click()
            expect(panel).to_have_attribute("data-status", "empty")
            check_window(page, hwnd, True)
            page.evaluate("""() => {
                for (const action of ["mini", "maximize"])
                    window.ipc.postMessage(JSON.stringify({cmd:"window", action, enabled:true}));
            }""")
            press("Escape")
            restored()

            # Restore must preserve Windows' normal rectangle too, so the
            # next click on Restore doesn't uncover a mini-sized full view.
            loc("#maxbutton").click()
            expect(loc("body")).to_have_class(re.compile("maximized"))
            enter()
            press("Control+m")
            expect(loc("body")).to_have_class(re.compile("maximized"))
            assert zoomed(hwnd)
            loc("#maxbutton").click()
            expect(loc("body")).not_to_have_class(re.compile("maximized"))
            restored()

            loc("#new").click()
            press("Control+m")
            expect(loc("#dialog")).to_be_visible()
            expect(panel).to_be_hidden()
            size = 5 * 1024 * 1024 + 17
            known = f"{origin.base_url}/slow/Atlas.pdf?size={size}&delay=45"
            stream = f"{origin.base_url}/unknown/Recording.bin?size={size}&delay=47"
            loc("#urls").fill(known + "\n" + stream)
            loc("#accept").click()
            expect(loc(".item[data-status=downloading]")).to_have_count(2, timeout=12000)
            row = loc(".item").filter(has_text="Atlas.pdf")
            row.locator(".checkcell").click()
            enter()
            expect(loc("#mini-name")).to_have_text("Atlas.pdf")
            expect(loc("#mini-speed b")).to_have_text(re.compile(r"^[1-9].+/s$"))
            meter = loc("#mini-meter")
            expect(meter).to_have_attribute("aria-valuenow", re.compile(r"^[1-9]\d?$"))
            first = meter.get_attribute("aria-valuenow")
            expect(meter).not_to_have_attribute("aria-valuenow", first)
            press("Delete")
            expect(loc("#dialog")).not_to_be_visible()
            press("ArrowRight")
            expect(loc("#mini-name")).to_have_text("Recording.bin")
            expect(meter).to_have_class(re.compile("unknown"))
            assert meter.get_attribute("aria-valuenow") is None
            loc("#mini-prev").click()
            expect(loc("#mini-name")).to_have_text("Atlas.pdf")
            button = loc("#mini-action")
            expect(button).to_have_accessible_name("Pause")
            button.click()
            expect(panel).to_have_attribute("data-status", "paused")
            expect(button).to_have_accessible_name("Resume")
            button.press("Space")
            expect(panel).to_have_attribute("data-status", "downloading")
            loc("#mini-next").click()
            loc("#mini-name").click()
            restored()
            expect(loc(".item.chosen .file-name")).to_have_text("Recording.bin")
            expect(loc(".item.chosen")).to_be_focused()

            # Closing an active mini window goes to tray. A second process
            # hands its URL to this isolated instance and uses the full form.
            enter()
            loc("#mini-close").click()
            restored()
            link = origin.base_url + "/file/another.zip?size=123"
            env = {**os.environ, "RILL_DATA_DIR": str(profile), "RILL_TEST_BACKGROUND": "1", "NO_PROXY": "*"}
            subprocess.run([exe, link], env=env, cwd=folder, check=True, timeout=10,
                           creationflags=subprocess.CREATE_NO_WINDOW)
            expect(loc("#urls")).to_have_value(link)
            loc("#cancel").click()
            enter()
            expect(panel).to_have_attribute("data-status", "completed", timeout=30000)
            expect(meter).to_have_attribute("aria-valuenow", "100")
            expect(button).to_be_hidden()
            loc("#mini-restore").click()
            restored()
            expect(loc(".item[data-status=completed]")).to_have_count(2)
            for name in ("Atlas.pdf", "Recording.bin"):
                assert (files / name).read_bytes() == payload(size)

            # Exercise the virtualized list without adding history to disk.
            page.evaluate("""() => {
                const jobs = Array.from({length: 1000}, (_, i) => ({
                    id: "row-" + i, name: "Archive-" + i + ".zip", folder: "C:/Temp",
                    url: "https://example.invalid/" + i, category: "archives", status: "paused",
                    done: 0, total: 100, speed: 0, parts: [], created: i
                }));
                window.rill.state({revision: 100000, jobs, settings: {folder: "C:/Temp", theme: "paper", limit: 0}});
                window.rill.locate("row-990");
            }""")
            focussed = loc("#rows .item.chosen:focus")
            expect(focussed).to_have_attribute("data-id", "row-990")
            offset = loc("#rows").evaluate("el => el.scrollTop")
            enter()
            expect(loc("#mini-name")).to_have_text("Archive-990.zip")
            press("Escape")
            restored()
            expect(focussed).to_have_attribute("data-id", "row-990")
            expect(loc("#rows")).to_have_js_property("scrollTop", offset)
            assert not errors, errors
    print("Mini window, live progress, pause/resume, selection and tray handoff passed.")


if __name__ == "__main__":
    run()
