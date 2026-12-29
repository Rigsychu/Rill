"""Exercise a cold handoff with the registered release and a throwaway Chromium.

Run after installation with Python Playwright and Chromium for Testing available.
No registry writes, existing Chrome profiles, or application data are used.

Pass --store-public-key FILE for a separate, offline dual-origin handshake test.
Optionally pass --expected-bridge FILE to require an exact match to a build.
The Store case uses dist/Rill-Chrome-Web-Store.zip unless --store-zip is set.
"""
import argparse
import ctypes as ct
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from uuid import uuid4

import release_desktop as win
from bridge_assets import MP4, PNG
from chromium_handoff import ID, KEYS, ORIGINS, download, native, present, wait
from desktop_driver import ROOT, sync_playwright
from fixture import fixture, payload
from package_smoke import digest
import store_pair

thread_id = win.bind(win.kernel, "GetCurrentThreadId", w.DWORD)
thread_desktop = win.bind(win.user, "GetThreadDesktop", w.HANDLE, w.DWORD)
object_info = win.bind(win.user, "GetUserObjectInformationW", w.BOOL, w.HANDLE, ct.c_int,
                       ct.c_void_p, w.DWORD, ct.POINTER(w.DWORD))
open_process = win.bind(win.kernel, "OpenProcess", w.HANDLE, w.DWORD, w.BOOL, w.DWORD)
process_path = win.bind(win.kernel, "QueryFullProcessImageNameW", w.BOOL, w.HANDLE,
                        w.DWORD, w.LPWSTR, ct.POINTER(w.DWORD))


def find_rill(desktop, exe):
    matches = []

    @win.enum_window
    def find(hwnd, _):
        title = ct.create_unicode_buffer(256)
        if win.window_title(hwnd, title, len(title)) and title.value == "Rill":
            pid = w.DWORD()
            win.window_pid(hwnd, ct.byref(pid))
            handle = open_process(0x1000, False, pid.value)  # PROCESS_QUERY_LIMITED_INFORMATION
            if handle:
                try:
                    path = ct.create_unicode_buffer(32768)
                    if process_path(handle, 0, path, ct.byref(w.DWORD(len(path)))) and Path(path.value) == exe:
                        matches.append(hwnd)
                finally:
                    win.close_handle(handle)
        return True

    win.enumerate_windows(desktop, find, 0)
    assert len(matches) <= 1
    return matches[0] if matches else None


def browser_handshake(pw, case, expected):
    """Each ID gets its own offline Chromium profile and an empty Rill state."""
    env = {**os.environ, "RILL_DATA_DIR": str(case.state), "NO_PROXY": "*",
           "RILL_TORRENT_NO_DHT": "1", "TEMP": str(case.folder), "TMP": str(case.folder)}
    for key in ("RILL_TEST_BACKGROUND", "RILL_TEST_PORT"):
        env.pop(key, None)
    context = pw.chromium.launch_persistent_context(
        str(case.folder / "chromium"), channel="chromium", headless=True, env=env,
        offline=True, accept_downloads=False, downloads_path=case.folder / "downloads",
        args=[f"--load-extension={case.extension}", f"--disable-extensions-except={case.extension}",
              "--disable-background-networking", "--disable-component-update",
              "--no-proxy-server", "--host-resolver-rules=MAP * ~NOTFOUND"],
    )
    try:
        origin = f"chrome-extension://{case.extension_id}/"
        worker = context.service_workers[0] if context.service_workers else context.wait_for_event(
            "serviceworker", timeout=9000)
        assert worker.url == origin + "worker.js", (case.name, worker.url)
        assert worker.evaluate("() => chrome.runtime.id") == case.extension_id
        assert worker.evaluate("() => chrome.runtime.getManifest().version") == expected["version"]
        assert native(worker, {"action": "ping"}) == expected, case.name
        assert (case.state / "browser-contact").is_file(), "Expected a real browser handshake"
        assert native(worker, {"action": "queue"}) == {"ok": True, "queue": None}
        popup = context.new_page()
        popup.set_default_timeout(9000)
        popup.goto(origin + "popup.html")
        status = popup.locator("#connection[data-state=online]")
        status.wait_for()
        assert status.get_attribute("title") == "Rill " + expected["version"]
        assert popup.locator("#queue-toggle").is_visible()
        assert not download(worker)
    finally:
        context.close()


def isolated(base, name, store_public_key=None, expected_bridge=None, store_zip=None):
    desktop = thread_desktop(thread_id())
    label = ct.create_unicode_buffer(256)
    assert object_info(desktop, 2, label, ct.sizeof(label), None)
    if not name.startswith("RillTest") or label.value != name:
        raise RuntimeError("Use a separate, non-interactive Rill test desktop")
    manifests = [present(k) for k in KEYS]
    assert manifests[0] and len(set(manifests)) == 1, "Install Rill with the browser bridge first"
    manifest = json.loads(Path(manifests[0]).read_text(encoding="utf-8"))
    if manifest["allowed_origins"] != ORIGINS:
        raise RuntimeError("The registered bridge does not list the current Rill extension IDs")
    bridge = Path(manifest["path"])
    assert bridge.name == "rill-bridge.exe" and bridge.is_file()
    exe = bridge.with_name("Rill.exe")
    extension = bridge.with_name("extension")
    if bridge.parent == ROOT / "target/debug":
        extension = ROOT / "extension"
    assert exe.is_file() and (extension / "manifest.json").is_file()
    assert not find_rill(desktop, exe)
    if store_public_key:
        if expected_bridge and digest(expected_bridge) != digest(bridge):
            raise RuntimeError("The registered bridge differs from the expected build")
        with sync_playwright() as pw:
            report = store_pair.check(base, bridge, extension, store_public_key,
                                      lambda case, reply: browser_handshake(pw, case, reply),
                                      store_zip=store_zip or store_pair.STORE_ZIP)
        assert [present(k) for k in KEYS] == manifests
        assert json.loads(Path(manifests[0]).read_text("utf-8")) == manifest
        assert not find_rill(desktop, exe)
        return report
    files, state = base / "files", base / "state"
    files.mkdir()
    state.mkdir()
    queue = state / "queue.json"
    queue.write_text(json.dumps({"jobs": [], "settings": {"folder": str(files), "theme": "vice"}}))
    env = {**os.environ, "RILL_DATA_DIR": str(state), "NO_PROXY": "*", "RILL_TORRENT_NO_DHT": "1"}
    for key in ("RILL_TEST_BACKGROUND", "RILL_TEST_PORT"):
        env.pop(key, None)
    with fixture() as server, sync_playwright() as pw:
        context = pw.chromium.launch_persistent_context(
            str(base / "chromium"), channel="chromium", headless=True, env=env,
            args=[f"--load-extension={extension}", f"--disable-extensions-except={extension}"],
            downloads_path=base / "downloads", accept_downloads=True,
        )
        try:
            worker = context.service_workers[0] if context.service_workers else context.wait_for_event("serviceworker", timeout=8000)
            assert worker.url == f"chrome-extension://{ID}/worker.js"
            result = native(worker, {"action": "ping"})
            assert result.get("ok"), result
            assert (state / "browser-contact").is_file(), "Rill did not detect the real browser handshake"
            page = context.new_page()
            page.goto(server.base_url + "/requests")
            size = 4 * 1024 * 1024 + 53
            link = f"{server.base_url}/slow/registered.zip?size={size}&delay=14"
            page.evaluate("""url => {
                const a = document.createElement("a");
                a.href = url; a.download = ""; a.textContent = "Get file";
                document.body.replaceChildren(a);
            }""", link)
            started = time.monotonic()
            with page.expect_download(timeout=8000) as pending:
                page.get_by_text("Get file").click()
            output = files / "registered.zip"
            assert wait(output.is_file, 15), download(worker)
            elapsed = time.monotonic() - started
            assert output.read_bytes() == payload(size)
            assert pending.value.failure() and download(worker)[0]["state"] == "interrupted"
            assert len([r for r in server.requests if r["if_range"]]) == 8
            assert wait(lambda: list(files.iterdir()) == [output])
            assert isinstance(json.loads(queue.read_text())["jobs"], str)
            hwnd = wait(lambda: find_rill(desktop, exe))
            assert hwnd and not win.visible(hwnd)
            assert not (state / "WebView").exists()
            # Exercise the extension's real native transport for both hover
            # media types, with a local fixture and no site permissions.
            images = {"/picture.png": ("image/png", PNG), "/clip.mp4": ("video/mp4", MP4)}

            def asset_response(handler):
                if handler.path not in images:
                    return False
                mime, data = images[handler.path]
                handler._headers(200, {"Content-Type": mime, "Content-Length": len(data)})
                if handler.command == "GET":
                    handler.wfile.write(data)
                return True

            server.before_request = asset_response
            for path, (mime, data) in images.items():
                reply = native(worker, {"action": "asset", "kind": mime.split("/")[0],
                                        "url": server.base_url + path})
                assert reply == {"ok": True}, reply
                destination = files / path[1:]
                assert wait(destination.is_file) and destination.read_bytes() == data
            assert not win.visible(hwnd) and not (state / "WebView").exists()
            # Keep another download active while the real popup opens. This
            # also checks that a status read never wakes the WebView.
            gate = threading.Event()
            entered = threading.Event()
            def hold_download(handler):
                if "summary.zip" in handler.path and handler.headers.get("If-Range"):
                    entered.set()
                    gate.wait(14)
                return False
            server.before_request = hold_download
            second = f"{server.base_url}/file/summary.zip?size=1048576"
            try:
                assert native(worker, {"action": "capture", "url": second,
                                       "name": "summary.zip", "size": 1048576})["ok"]
                assert entered.wait(5)
                overview = native(worker, {"action": "overview"})
                assert set(overview["activity"]) == {"active", "speed", "percent"}
                assert overview["activity"]["active"] == 1
                popup = context.new_page()
                popup.set_viewport_size({"width": 368, "height": 540})
                popup.goto(f"chrome-extension://{ID}/popup.html")
                popup.locator("#activity").wait_for(timeout=8500)
                assert popup.locator("#active-count").inner_text() == "1 active download"
                assert not win.visible(hwnd) and not (state / "WebView").exists()
                assert popup.evaluate("document.body.scrollWidth <= innerWidth")
                assert native(worker, {"action": "ping"})["appearance"] == {"theme": "vice"}
                popup.wait_for_function("""() => getComputedStyle(document.documentElement)
                    .getPropertyValue('--button').trim() === '#ff4f93'""", timeout=5000)
                popup.screenshot(path=str(ROOT / ".qa" / "queue-popup.png"))
            finally:
                gate.set()
            assert wait(lambda: (files / "summary.zip").is_file())
            assert (files / "summary.zip").read_bytes() == payload(1048576)
            popup.locator("#activity").wait_for(state="hidden", timeout=8500)
            popup.locator("#open-queue").click()
            assert wait(lambda: win.visible(hwnd) and (state / "WebView").is_dir(), 12)
            assert find_rill(desktop, exe) == hwnd
            magnet = "magnet:?xt=urn:btih:" + "01" * 20 + "&tr=" + server.base_url + "/announce"
            assert native(worker, {"action": "add", "url": magnet}) == {"ok": True}
            assert native(worker, {"action": "overview"})["activity"]["active"] == 0
            assert not any("/announce" in r["path"] for r in server.requests)
            return {"media": result["media"], "assets": len(images), "magnet": "confirmed by bridge", "size": size,
                    "seconds": round(elapsed, 3), "exe": str(exe)}
        finally:
            # Limit the close request to our own randomly named desktop and executable.
            try:
                hwnd = find_rill(desktop, exe)
                if hwnd:
                    assert win.post(hwnd, 0x10, 0, 0)
                    assert wait(lambda: not find_rill(desktop, exe), 12)
            finally:
                context.close()


def run(store_public_key=None, expected_bridge=None, store_zip=None):
    with tempfile.TemporaryDirectory(prefix="rill-browser-", ignore_cleanup_errors=True) as tmp:
        name = "RillTest" + uuid4().hex
        desktop = win.create_desktop(name, None, None, 0, 0x10000000, None)
        if not desktop:
            raise ct.WinError(ct.get_last_error())
        proc = win.Process()
        try:
            start = win.Startup(cb=ct.sizeof(win.Startup), desktop=name)
            argv = [sys.executable, "-B", str(Path(__file__).resolve()), "--isolated", name, tmp]
            if store_public_key:
                argv.extend(["--store-public-key", str(store_public_key.resolve(strict=True))])
            if expected_bridge:
                argv.extend(["--expected-bridge", str(expected_bridge.resolve(strict=True))])
            if store_zip:
                argv.extend(["--store-zip", str(store_zip.resolve(strict=True))])
            args = ct.create_unicode_buffer(subprocess.list2cmdline(argv))
            if not win.create_process(sys.executable, args, None, None, False, 0x08000000, None,
                                      str(ROOT), ct.byref(start), ct.byref(proc)):
                raise ct.WinError(ct.get_last_error())
            win.close_handle(proc.thread)
            if win.wait(proc.process, 75000) != 0:
                win.stop(proc.process, 1)
                raise TimeoutError("Chromium handoff timed out")
            report = (Path(tmp) / "result.txt").read_text(encoding="utf-8")
            code = w.DWORD()
            assert win.exit_code(proc.process, ct.byref(code)) and code.value == 0, report
            if store_public_key:
                print("Chromium accepted both extension IDs with one registered bridge.", report)
            else:
                print("Cold Chrome handoff passed with the registered bridge. Eight ranges and exact bytes.", report)
        finally:
            if proc.process:
                win.close_handle(proc.process)
            win.close_desktop(desktop)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--store-public-key", type=Path, help="Test both extension IDs using the public key in PEM or base64")
    parser.add_argument("--expected-bridge", type=Path, help="Require the registered bridge to match this executable")
    parser.add_argument("--store-zip", type=Path, help="Override dist/Rill-Chrome-Web-Store.zip")
    parser.add_argument("--isolated", nargs=2, help=argparse.SUPPRESS)
    options = parser.parse_args()
    if (options.expected_bridge or options.store_zip) and not options.store_public_key:
        parser.error("--expected-bridge and --store-zip require --store-public-key")
    if options.isolated:
        name, directory = options.isolated
        folder = Path(directory)
        report = folder / "result.txt"
        try:
            result = isolated(folder, name, options.store_public_key, options.expected_bridge, options.store_zip)
        except Exception:
            report.write_text(traceback.format_exc(), encoding="utf-8")
            raise
        report.write_text(json.dumps(result), encoding="utf-8")
    else:
        run(options.store_public_key, options.expected_bridge, options.store_zip)
