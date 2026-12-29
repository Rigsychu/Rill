"""Check Rill's native tray windows on a private, never-activated Windows desktop.

Run python -B tests/desktop_tray.py [binary-folder] after building both EXEs.
The fixture holds each transfer independently. No Explorer automation is needed.
"""

from contextlib import contextmanager
import ctypes as ct
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
from unittest.mock import patch
from uuid import uuid4

import release_desktop as win
from fixture import fixture, payload
from package_smoke import ROOT, request

class_name = win.bind(win.user, "GetClassNameW", ct.c_int, w.HWND, w.LPWSTR, ct.c_int)
WM_CLOSE = 0x0010
# tray-icon 0.29, platform_impl/windows/mod.rs. The callback takes the
# button notification in lParam and identifies the icon by its own HWND.
WM_USER_TRAYICON = 6002
WM_LBUTTONDOWN = 0x0201


def tray_windows(desktop, pid):
    found = set()

    @win.enum_window
    def visit(hwnd, _):
        owner = w.DWORD()
        win.window_pid(hwnd, ct.byref(owner))
        if owner.value == pid:
            kind = ct.create_unicode_buffer(256)
            class_name(hwnd, kind, len(kind))
            if kind.value == "tray_icon_app":
                found.add(hwnd)
        return True

    if not win.enumerate_windows(desktop, visit, 0):
        raise ct.WinError(ct.get_last_error())
    return found


@contextmanager
def launch(root, name, state, background):
    exe = root / "Rill.exe"
    env = {**os.environ, "RILL_DATA_DIR": str(state)}
    env.pop("RILL_TEST_BACKGROUND", None)
    env.pop("WEBVIEW2_USER_DATA_FOLDER", None)
    block = ct.create_unicode_buffer("".join(f"{k}={v}\0" for k, v in sorted(env.items())) + "\0")
    start = win.Startup(cb=ct.sizeof(win.Startup), desktop=name)
    proc = win.Process()
    args = ct.create_unicode_buffer(f'"{exe}"' + (" --background" if background else ""))
    if not win.create_process(str(exe), args, None, None, False, 0x400, block,
                              str(root), ct.byref(start), ct.byref(proc)):
        raise ct.WinError(ct.get_last_error())
    win.close_handle(proc.thread)
    try:
        yield proc
        assert win.wait(proc.process, 12000) == 0, "Rill did not exit"
        code = w.DWORD()
        assert win.exit_code(proc.process, ct.byref(code)) and code.value == 0
    finally:
        if win.wait(proc.process, 0) == 258:  # WAIT_TIMEOUT
            win.stop(proc.process, 1)
            win.wait(proc.process, 3000)
        win.close_handle(proc.process)


def run(root):
    bridge = root / "rill-bridge.exe"
    for exe in (root / "Rill.exe", bridge):
        if not exe.is_file():
            raise FileNotFoundError(exe)

    sizes = {"first.bin": 1024 * 1024 + 7, "second.bin": 1024 * 1024 + 19}
    started = {key: threading.Event() for key in sizes}
    release = {key: threading.Event() for key in sizes}

    def hold(handler):
        # Allow both the bridge and Rill to probe. Only gate actual file data.
        if handler.headers.get("If-Range"):
            key = handler.path.split("?")[0].rsplit("/", 1)[-1]
            started[key].set()
            release[key].wait(50)
        return False

    with tempfile.TemporaryDirectory(prefix="rill-tray-", ignore_cleanup_errors=True) as temp, fixture() as origin:
        origin.before_request = hold
        state, files = Path(temp) / "state", Path(temp) / "files"
        state.mkdir()
        files.mkdir()
        # Each file can ask for two ranges. Both sets must reach the gate
        # before either response is released under the shared site budget.
        settings = {"folder": str(files), "tray": True, "concurrent": 2, "connections": 4, "retries": 0}
        (state / "queue.json").write_text(json.dumps({"settings": settings, "jobs": []}), encoding="utf-8")

        name = "RillTrayTest" + uuid4().hex
        desktop = win.create_desktop(name, None, None, 0, 0x10000000, None)
        if not desktop:
            raise ct.WinError(ct.get_last_error())
        try:
            with patch.dict(os.environ, NO_PROXY="*"), launch(root, name, state, True) as proc:
                def until(test):
                    return win.eventually(test, proc.process)

                def icons(count):
                    def matches():
                        handles = tray_windows(desktop, proc.pid)
                        return handles if len(handles) == count else None

                    try:
                        handles = until(matches)
                    except TimeoutError as error:
                        actual = len(tray_windows(desktop, proc.pid))
                        raise AssertionError(f"Expected {count} tray windows, found {actual}") from error
                    assert all(not win.visible(hwnd) for hwnd in handles)
                    return handles

                def activity(count):
                    def matches():
                        reply = request(bridge, state, {"action": "overview"})
                        assert reply.get("ok"), reply
                        return reply["activity"]["active"] == count

                    until(matches)

                window = until(lambda: win.main_window(desktop, proc.pid))
                primary = icons(1)
                assert not win.visible(window)
                for index, (key, size) in enumerate(sizes.items(), 1):
                    url = f"{origin.base_url}/file/{key}?size={size}"
                    reply = request(bridge, state, {"action": "capture", "url": url, "name": key, "size": size})
                    assert reply == {"ok": True}, reply
                    until(started[key].is_set)
                    activity(index)
                    assert primary <= icons(index), "The primary tray window was replaced"
                    assert not win.visible(window) and not (state / "WebView").exists()

                secondary, = icons(2) - primary
                if not win.post(secondary, WM_USER_TRAYICON, 0, WM_LBUTTONDOWN):
                    raise ct.WinError(ct.get_last_error())

                # Finish the first job. The remaining transfer must now use the primary icon.
                release["first.bin"].set()
                until((files / "first.bin").is_file)
                activity(1)
                assert icons(1) == primary and not (files / "second.bin").exists()

                # The library ignores a click if GetCursorPos or Shell_NotifyIconGetRect
                # fails on this non-input desktop. A second launch also reveals the queue.
                if win.visible(window):
                    print("Secondary tray click revealed Rill.")
                else:
                    print("Tray click unavailable on the private desktop. Checking second launch.")
                    with launch(root, name, state, False):
                        pass
                until(lambda: win.visible(window) and (state / "WebView").exists())
                assert win.main_window(desktop, proc.pid) == window

                release["second.bin"].set()
                until((files / "second.bin").is_file)
                activity(0)
                assert icons(1) == primary, "Idle queue lost the primary icon"
                for key, size in sizes.items():
                    assert (files / key).read_bytes() == payload(size), key
                if not win.post(window, WM_CLOSE, 0, 0):
                    raise ct.WinError(ct.get_last_error())
            assert not (state / "startup-error.txt").exists()
            print("Tray windows 1 -> 1 -> 2 -> 1 -> 1, exact downloads and clean exit passed.")
        finally:
            for gate in release.values():
                gate.set()
            win.close_desktop(desktop)


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release")
