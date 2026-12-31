"""Run the shipping app and bridge with a temporary queue on a separate Windows desktop.

Test only. No debug port, WebView automation, live sites, or registry changes.
The test desktop is never switched to the user's screen. Pass a package folder
as the first argument, or use the local release build. For the standalone Labs
executable use the preview build folder containing the test bridge, followed
by --preview and the path of the exact executable to check.
"""

import ctypes as ct
from ctypes import wintypes as w
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from uuid import uuid4

from fixture import fixture, payload
from package_smoke import ROOT, request

kernel = ct.WinDLL("kernel32", use_last_error=True)
user = ct.WinDLL("user32", use_last_error=True)
enum_window = ct.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)


class Startup(ct.Structure):
    _fields_ = [
        ("cb", w.DWORD), ("reserved", w.LPWSTR), ("desktop", w.LPWSTR), ("title", w.LPWSTR),
        ("position_size_and_flags", w.DWORD * 8), ("show_window", w.WORD),
        ("reserved_size", w.WORD), ("reserved_buffer", ct.c_void_p), ("streams", w.HANDLE * 3),
    ]


class Process(ct.Structure):
    _fields_ = [("process", w.HANDLE), ("thread", w.HANDLE), ("pid", w.DWORD), ("tid", w.DWORD)]


def bind(lib, name, result, *args):
    f = getattr(lib, name)
    f.argtypes = args
    f.restype = result
    return f


create_desktop = bind(user, "CreateDesktopW", w.HANDLE, w.LPCWSTR, w.LPCWSTR, ct.c_void_p,
                      w.DWORD, w.DWORD, ct.c_void_p)
close_desktop = bind(user, "CloseDesktop", w.BOOL, w.HANDLE)
enumerate_windows = bind(user, "EnumDesktopWindows", w.BOOL, w.HANDLE, enum_window, w.LPARAM)
window_pid = bind(user, "GetWindowThreadProcessId", w.DWORD, w.HWND, ct.POINTER(w.DWORD))
visible = bind(user, "IsWindowVisible", w.BOOL, w.HWND)
window_title = bind(user, "GetWindowTextW", ct.c_int, w.HWND, w.LPWSTR, ct.c_int)
post = bind(user, "PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
create_process = bind(kernel, "CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR, ct.c_void_p, ct.c_void_p,
                      w.BOOL, w.DWORD, ct.c_void_p, w.LPCWSTR, ct.POINTER(Startup), ct.POINTER(Process))
wait = bind(kernel, "WaitForSingleObject", w.DWORD, w.HANDLE, w.DWORD)
exit_code = bind(kernel, "GetExitCodeProcess", w.BOOL, w.HANDLE, ct.POINTER(w.DWORD))
close_handle = bind(kernel, "CloseHandle", w.BOOL, w.HANDLE)
stop = bind(kernel, "TerminateProcess", w.BOOL, w.HANDLE, w.UINT)


def main_window(desktop, pid, title="Rill"):
    matches = []

    @enum_window
    def find(hwnd, _):
        owner = w.DWORD()
        window_pid(hwnd, ct.byref(owner))
        if owner.value == pid:
            name = ct.create_unicode_buffer(256)
            window_title(hwnd, name, len(name))
            if name.value == title:
                matches.append(hwnd)
        return True

    enumerate_windows(desktop, find, 0)
    return matches[0] if matches else None


def eventually(test, process):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        value = test()
        if value:
            return value
        if wait(process, 50) != 258:  # WAIT_TIMEOUT
            raise RuntimeError("Rill exited before the check completed")
    raise TimeoutError("Timed out waiting for the release desktop")


def rill_request():
    """Check only Rill, without logging other programs or changing any power settings."""
    result = subprocess.run(
        [Path(os.environ["SystemRoot"]) / "System32/powercfg.exe", "/requests"],
        capture_output=True, creationflags=subprocess.CREATE_NO_WINDOW, timeout=6,
    )
    if result.returncode == 0:
        return b"rill.exe" in result.stdout.replace(b"\0", b"").lower()
    return None  # Reading the power report requires extra rights on some systems.


@contextmanager
def release_tempdir():
    # WebView's network process may release its last temporary file after
    # the parent window exits. Retry only the directory created by this test.
    temp = tempfile.TemporaryDirectory(prefix="rill-release-")
    try:
        yield temp.name
    finally:
        for attempt in range(30):
            try:
                temp.cleanup()
                break
            except OSError as error:
                # The last WebView process can create a file after the
                # directory was enumerated (ERROR_DIR_NOT_EMPTY).
                if attempt == 29 or getattr(error, "winerror", None) not in {5, 32, 33, 145}:
                    raise
                time.sleep(0.1)


def run(root, background=False, preview=None):
    with release_tempdir() as temp, fixture() as server:
        base = Path(temp)
        state, files = base / "state", base / "files"
        state.mkdir()
        files.mkdir()
        queue = state / "queue.json"
        queue.write_text(json.dumps({"settings": {"tray": background, "folder": str(files), "keep_awake": background}, "jobs": []}))
        name = "RillTest" + uuid4().hex
        desktop = create_desktop(name, None, None, 0, 0x10000000, None)
        if not desktop:
            raise ct.WinError(ct.get_last_error())
        start = Startup(cb=ct.sizeof(Startup), desktop=name)
        proc = Process()
        hold = threading.Event()
        check_awake = background and rill_request() is False
        if check_awake:
            def wait_for_power_check(handler):
                if handler.headers.get("If-Range"):
                    hold.wait(8)
                return False
            server.before_request = wait_for_power_check
        try:
            # All descendants receive this synthetic state. No real queue is opened.
            env = {**os.environ, "RILL_DATA_DIR": str(state), "NO_PROXY": "*"}
            block = ct.create_unicode_buffer("".join(f"{k}={v}\0" for k, v in sorted(env.items())) + "\0")
            def start_app(process, quiet):
                exe = preview or root / "Rill.exe"
                extra = " --background" if quiet else ""
                args = ct.create_unicode_buffer(f'"{exe}"{extra}')
                if not create_process(str(exe), args, None, None, False, 0x400, block,
                                      str(root), ct.byref(start), ct.byref(process)):
                    raise ct.WinError(ct.get_last_error())
                close_handle(process.thread)

            start_app(proc, background)
            title = "Rill Labs" if preview else "Rill"
            window = eventually(lambda: main_window(desktop, proc.pid, title), proc.process)
            length = 4 * 1024 * 1024 + 9
            link = f"{server.base_url}/slow/shipping.zip?size={length}&delay=5"
            result = request(root / "rill-bridge.exe", state,
                             {"action": "capture", "url": link, "name": "shipping.zip", "size": length})
            assert result == {"ok": True}, result
            if check_awake:
                try:
                    eventually(rill_request, proc.process)
                finally:
                    hold.set()
            file = files / "shipping.zip"
            def published():
                # Windows may expose the final name before the publishing
                # handle is released. Only retry a missing or locked file.
                try:
                    return file.read_bytes()
                except (FileNotFoundError, PermissionError):
                    return None
            assert eventually(published, proc.process) == payload(length)
            assert len([r for r in server.requests if r["if_range"]]) == 8
            if background:
                if check_awake:
                    eventually(lambda: rill_request() is False, proc.process)
                    print("Windows power request appeared during the transfer and cleared on completion.")
                assert not visible(window), "The browser handoff showed a window"
                assert not (state / "WebView").exists(), "A WebView profile was created in tray mode"
                second = Process()
                start_app(second, False)
                try:
                    assert wait(second.process, 6000) == 0
                    eventually(lambda: visible(window) and (state / "WebView").exists(), proc.process)
                finally:
                    close_handle(second.process)
                print("Tray transfer used no WebView. A second launch opened the original instance.")
            else:
                eventually(lambda: visible(window) and (state / "WebView").exists(), proc.process)
            assert post(window, 0x10, 0, 0)  # WM_CLOSE
            assert wait(proc.process, 12000) == 0, "Release app did not close"
            status = w.DWORD()
            assert exit_code(proc.process, ct.byref(status)) and status.value == 0
            assert "shipping.zip" not in queue.read_text()
            assert isinstance(json.loads(queue.read_text())["jobs"], str)
            assert list(files.iterdir()) == [file]
            assert not (state / "startup-error.txt").exists()
            print("Release app and native host passed. 8 ranges, exact bytes, protected queue, clean exit.")
        finally:
            hold.set()
            if proc.process:
                if wait(proc.process, 0) == 258:
                    stop(proc.process, 1)
                    wait(proc.process, 3000)
                close_handle(proc.process)
            close_desktop(desktop)


if __name__ == "__main__":
    folder = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release"
    if len(sys.argv) == 4 and sys.argv[2] == "--preview":
        run(folder, preview=Path(sys.argv[3]).resolve(strict=True))
    else:
        run(folder, background=True)
        run(folder)
