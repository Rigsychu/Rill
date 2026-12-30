"""Check Windows WebView2 settings, persistence, keyboard navigation and the minimum window size."""

import ctypes as ct
from ctypes import wintypes as w
import json

from desktop_driver import app, screenshot
from desktop_priority import disposable_folder
import release_desktop as win

send = win.bind(win.user, "SendMessageTimeoutW", ct.c_ssize_t, w.HWND, w.UINT, w.WPARAM,
                w.LPARAM, w.UINT, w.UINT, ct.POINTER(ct.c_size_t))


def window_icons(hwnd):
    # WM_GETICON asks the test window for its small and taskbar icons.
    assert hwnd
    handles = []
    for kind in (0, 1):
        icon = ct.c_size_t()
        assert send(hwnd, 0x007F, kind, 0, 2, 1500, ct.byref(icon)) and icon.value
        handles.append(icon.value)
    return handles

PRESETS = ("dark", "light", "system", "blurple", "harbor", "vice", "inlet",
           "ember", "paper", "obsidian", "ocean")


def appearance(page):
    page.locator("#settings").click()
    page.locator("#tab-appearance").click()
    page.locator("[data-theme-card=vice]").wait_for()
    assert page.locator("[data-theme-card]").count() == 12
    assert page.locator("[data-hex]").count() == 14
    assert page.locator("[data-color]").count() == 14
    assert page.locator(".swatches i").count() in (44, 48)


def choose(page, key):
    page.locator(f"[data-theme-card={key}]").click()
    page.locator(f"input[name=theme][value={key}]:checked").wait_for(state="attached")
    if key != "system":
        page.locator(f"html[data-theme={key}]").wait_for()


def save(page, key):
    page.locator("#accept").click()
    page.locator("#dialog").wait_for(state="hidden")
    if key != "system":
        page.locator(f"html[data-theme={key}]").wait_for()


def logo(page):
    colors = page.evaluate("""() => {
        const style = selector => getComputedStyle(document.querySelector(selector));
        return {body: style('.brand-icon rect').fill, arrow: style('.brand-icon path').fill,
                button: style('#new').backgroundColor, label: style('#new').color};
    }""")
    if page.locator("html").get_attribute("data-theme") == "obsidian":
        assert colors["body"] == "rgb(128, 100, 201)" and colors["arrow"] == colors["button"] == "rgb(255, 255, 255)", colors
    else:
        assert colors["body"] == colors["button"] and colors["arrow"] == colors["label"], colors
    assert colors["body"] != colors["arrow"], colors
    return colors["body"]


def check_bounds(page):
    overflow = page.evaluate("""() => [...document.querySelectorAll(
        '#workspace,main,#dialog,.dialog-main,.end,.settings-panel,.icon-options,.icon-choice,.theme-grid,.theme-card,.palette-grid,.palette-row'
    )].filter(e=>e.clientWidth>0 && e.scrollWidth>e.clientWidth+1)
      .map(e=>[e.className||e.id, e.scrollWidth, e.clientWidth])""")
    assert not overflow, overflow
    assert page.evaluate("""() => {
        const rect = document.querySelector('#dialog').getBoundingClientRect();
        const b = document.querySelector('#accept').getBoundingClientRect();
        return rect.top >= 0 && rect.left >= 0 && rect.right <= innerWidth + 1 &&
            rect.bottom <= innerHeight + 1 && b.bottom <= innerHeight;
    }""")


def run(state):
    files = state/"files"
    files.mkdir()
    queue = state/"queue.json"
    existing = dict(folder=str(files), connections=16, concurrent=4, limit=92160,
                    torrent_upload=False, torrent_limit=131072, tray=True, retries=4, theme="dark")
    queue.write_text(json.dumps(dict(settings=existing, jobs=[])), encoding="utf-8")
    load = lambda: json.loads(queue.read_text("utf-8"))["settings"]
    test_windows = []
    with app(state, on_ready=lambda pid: test_windows.append(win.main_window(None, pid))) as (page, errors):
        hwnd, = test_windows
        initial_icons = window_icons(hwnd)
        policy_errors = []
        page.on("console", lambda msg: policy_errors.append(msg.text) if msg.type == "error" else None)
        page.emulate_media(reduced_motion="reduce", color_scheme="dark")
        appearance(page)
        colors = set()
        marks = set()
        for theme in PRESETS:
            choose(page, theme)
            check_bounds(page)
            if theme == "light":
                page.wait_for_timeout(80)
                assert all(before != after for before, after in zip(initial_icons, window_icons(hwnd)))
            assert load()["theme"] == "dark"
            if theme != "system":
                marks.add(logo(page))
                colors.add(page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--bg').trim().toLowerCase()"))
        assert len(colors) == 10, colors
        assert len(marks) == 10, marks
        choose(page, "vice")
        page.wait_for_timeout(450)
        screenshot(page, "appearance-vice")
        page.keyboard.press("Escape")
        page.locator("html[data-theme=dark]").wait_for()
        assert logo(page) == "rgb(75, 214, 255)"
        assert load()["theme"] == "dark"

        page.set_viewport_size({"width": 820, "height": 560})
        page.locator("#settings").click()
        page.locator("#cap").fill("")
        page.locator("#tab-appearance").click()
        page.locator("#accept").click()
        page.locator("#dialog-error").wait_for()
        assert page.locator("#cap").evaluate("el => el === document.activeElement")
        assert load()["limit"] == existing["limit"]
        page.locator("#cancel").click()
        appearance(page)
        choose(page, "blurple")
        page.keyboard.press("ArrowRight")
        page.locator("html[data-theme=harbor]").wait_for()
        check_bounds(page)
        screenshot(page, "appearance-compact")
        save(page, "harbor")
        assert load()["theme"] == "harbor"

        appearance(page)
        choose(page, "system")
        for scheme in ("light", "dark"):
            page.emulate_media(color_scheme=scheme, reduced_motion="reduce")
            page.locator(f"html[data-theme={scheme}]").wait_for()
        page.locator("#cancel").click()
        page.locator("html[data-theme=harbor]").wait_for()
        appearance(page)
        choose(page, "vice")
        value = page.locator("[data-hex=accent]")
        value.fill("#fd5e94")
        value.press("Tab")
        page.locator("html[data-theme=custom]").wait_for()
        assert page.locator("#color-accent").input_value() == "#fd5e94"
        page.locator("#palette-reset").click()
        page.locator("html[data-theme=vice]").wait_for()
        value.fill("#badhex")
        value.press("Tab")
        page.locator("#tab-general").click()
        page.locator("#accept").click()
        page.locator("#dialog-error").wait_for()
        assert value.evaluate("""el => {
            const r = el.getBoundingClientRect(), panel = el.closest('.dialog-main').getBoundingClientRect();
            return document.activeElement === el && r.top >= panel.top && r.bottom <= panel.bottom;
        }""")
        assert load()["theme"] == "harbor"
        value.fill("#abc")
        value.press("Enter")
        page.locator("#dialog").wait_for(state="hidden")
        assert load()["palette"]["accent"] == "#aabbcc"
        appearance(page)
        value.fill("#Fd5E94")
        value.press("Tab")
        page.locator("#color-base").evaluate("""e => {
            e.value='#111120'; e.dispatchEvent(new Event('input', {bubbles:true}));
        }""")
        check_bounds(page)
        save(page, "custom")
        saved = load()
        assert len(saved["palette"]) == 14 and saved["palette"]["accent"] == "#fd5e94"
        assert saved["palette"]["base"] == "#111120"
        assert all(saved[k] == v for k, v in existing.items() if k != "theme")
        assert not errors and not policy_errors, (errors, policy_errors)

    with app(state) as (page, errors):
        page.locator("html[data-theme=custom]").wait_for()
        assert page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--bg').trim()") == "#111120"
        assert logo(page) == "rgb(253, 94, 148)"
        appearance(page)
        choose(page, "paper")
        save(page, "paper")
        assert load()["palette"] == saved["palette"]
        appearance(page)
        choose(page, "custom")
        assert page.locator("[data-hex=accent]").input_value().lower() == "#fd5e94"
        page.locator("#dialog-close").click()
        page.locator("html[data-theme=paper]").wait_for()
        assert load()["theme"] == "paper" and not errors, errors
    print("Themes passed in WebView2. Twelve cards, fourteen colors, keyboard, cancel, reset, live system changes, persistence and compact layout.")


if __name__ == "__main__":
    with disposable_folder() as state:
        run(state)
