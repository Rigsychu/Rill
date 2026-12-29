"""Exercise hover downloads against a loopback origin and a private Rill queue.

Run python -B tests/bridge_assets.py [binary-folder] after building both EXEs.
Defaults to target/release. No browser, registration or media tools are needed.
"""

import base64
from contextlib import contextmanager
import ctypes as ct
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
from unittest.mock import patch
from urllib.parse import unquote
from uuid import uuid4

import release_desktop as win
from fixture import fixture, payload
from package_smoke import ROOT, request

class_name = win.bind(win.user, "GetClassNameW", ct.c_int, w.HWND, w.LPWSTR, ct.c_int)

PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
)
# Synthetic MP4 boxes for a multi-buffer byte transfer. No codec or playback required.
MP4 = (b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isommp42"
       + struct.pack(">I4s", 65537 + 8, b"mdat") + payload(65537))
HTML = b"<!doctype html><title>Sign in</title>"

# The last field is the required saved extension, or None for a rejected response.
# Even the rejected paths look like direct files, so the host must inspect the MIME.
CASES = {
    "/": ("image", "image/png", PNG, ".png"),
    "/cover.jpg": ("image", "image/png", PNG, ".png"),
    "/preview.png": ("video", "video/mp4", MP4, ".mp4"),
    "/clip.mp4": ("video", "video/mp4", MP4, ".mp4"),
    "/clip-raw.mp4": ("video", "application/octet-stream", MP4, ".mp4"),
    "/photo_2026.12.28": ("image", "binary/octet-stream", PNG, ".png"),
    "/unknown.png": ("image", None, PNG, ".png"),
    "/sign-in.mp4": ("video", "application/octet-stream", HTML, None),
    "/raw-wrong.png": ("image", "application/octet-stream", MP4, None),
    "/ranged.mp4": ("video", "application/octet-stream", MP4, ".mp4"),
    "/wrong.png": ("image", "video/mp4", MP4, None),
    "/wrong.mp4": ("video", "image/png", PNG, None),
    "/login.png": ("image", "text/html; charset=utf-8", HTML, None),
    "/login.mp4": ("video", "text/html; charset=utf-8", HTML, None),
    "/playlist.mp4": ("video", "application/vnd.apple.mpegurl", b"#EXTM3U\n#EXT-X-ENDLIST\n", None),
    "/stream.mp4": ("video", "application/dash+xml", b'<?xml version="1.0"?><MPD/>', None),
}


def visible_windows(desktop, pid):
    """Include a separate native prompt even if the main queue stays hidden."""
    found = []

    @win.enum_window
    def visit(hwnd, _):
        owner = w.DWORD()
        win.window_pid(hwnd, ct.byref(owner))
        if owner.value == pid and win.visible(hwnd):
            # Tao creates a zero-area message target with WS_VISIBLE.
            # The app window and native prompts are separate windows.
            kind = ct.create_unicode_buffer(256)
            class_name(hwnd, kind, len(kind))
            if kind.value != "Tao Thread Event Target":
                found.append(hwnd)
        return True

    if not win.enumerate_windows(desktop, visit, 0):
        raise ct.WinError(ct.get_last_error())
    return found


@contextmanager
def private_queue(root, state):
    """Start the only app instance before sending any native messages."""
    name = "RillTest" + uuid4().hex
    desktop = win.create_desktop(name, None, None, 0, 0x10000000, None)
    if not desktop:
        raise ct.WinError(ct.get_last_error())
    proc = win.Process()
    try:
        exe = root / "Rill.exe"
        start = win.Startup(cb=ct.sizeof(win.Startup), desktop=name)
        args = ct.create_unicode_buffer(f'"{exe}" --background')
        env = {**os.environ, "RILL_DATA_DIR": str(state)}
        block = ct.create_unicode_buffer("".join(f"{k}={v}\0" for k, v in sorted(env.items())) + "\0")
        if not win.create_process(str(exe), args, None, None, False, 0x400, block,
                                  str(root), ct.byref(start), ct.byref(proc)):
            raise ct.WinError(ct.get_last_error())
        win.close_handle(proc.thread)
        lock = state / "instance.lock"
        window = win.eventually(lambda: lock.exists() and win.main_window(desktop, proc.pid), proc.process)

        def check_hidden():
            if win.wait(proc.process, 0) != 258 or not lock.exists():
                raise RuntimeError("The private Rill instance is no longer running")
            assert win.main_window(desktop, proc.pid) == window, "Lost the original queue window"
            assert not visible_windows(desktop, proc.pid), "An asset request showed a queue or prompt"
            assert not (state / "WebView").exists(), "An asset request opened the WebView"

        check_hidden()
        yield proc.process, check_hidden
        check_hidden()
        if not win.post(window, 0x10, 0, 0):  # WM_CLOSE
            raise ct.WinError(ct.get_last_error())
        assert win.wait(proc.process, 12000) == 0, "Private queue did not close"
        status = w.DWORD()
        assert win.exit_code(proc.process, ct.byref(status)) and status.value == 0
    finally:
        if proc.process:
            if win.wait(proc.process, 0) == 258:  # WAIT_TIMEOUT
                win.stop(proc.process, 1)
                win.wait(proc.process, 3000)
            win.close_handle(proc.process)
        win.close_desktop(desktop)


def run(root):
    bridge = root / "rill-bridge.exe"
    for exe in (root / "Rill.exe", bridge):
        if not exe.is_file():
            raise FileNotFoundError(exe)

    token = uuid4().hex
    routes = {f"{path}?asset={token}": case for path, case in CASES.items()}

    def serve(handler):
        if handler.path not in routes:
            handler._empty(404)
            return True
        _, mime, data, _ = routes[handler.path]
        headers = {"Content-Length": len(data)}
        if mime:
            headers["Content-Type"] = mime
        if handler.path.startswith("/ranged.") and handler.headers.get("Range") == "bytes=0-0":
            headers["Content-Length"] = 1
            headers["Content-Range"] = f"bytes 0-0/{len(data)}"
            handler._headers(206, headers)
            if handler.command == "GET":
                handler.wfile.write(data[:1])
            return True
        handler._headers(200, headers)
        if handler.command == "GET":
            handler.wfile.write(data)
        return True

    with tempfile.TemporaryDirectory(prefix="rill-assets-") as temp, fixture() as origin:
        origin.before_request = serve
        state, files = Path(temp) / "state", Path(temp) / "files"
        state.mkdir()
        files.mkdir()
        settings = {"folder": str(files), "tray": True, "keep_awake": False, "retries": 0}
        queue = state / "queue.json"
        queue.write_text(json.dumps({"settings": settings, "jobs": []}), encoding="utf-8")
        # Rill chooses a free name for a collision. Never count the original as a download.
        original = files / "clip.mp4"
        original.write_bytes(b"keep this file")
        saved = {original: original.read_bytes()}

        with patch.dict(os.environ, NO_PROXY="*"):
            os.environ.pop("RILL_TEST_PORT", None)
            os.environ.pop("RILL_TEST_BACKGROUND", None)
            with private_queue(root, state) as (process, check_hidden):
                def new_file():
                    check_hidden()
                    return next((p for p in files.iterdir() if p not in saved and p.is_file()), None)

                for path, (kind, mime, data, suffix) in routes.items():
                    label = f"{kind} {path.split('?')[0]} ({mime})"
                    check_hidden()
                    message = {"action": "asset", "kind": kind, "url": origin.base_url + path}
                    key = str(uuid4())
                    receipt = {"action": "receipt", "delivery": key}
                    if suffix is not None:
                        message["delivery"] = key
                        assert request(bridge, state, receipt) == {"ok": True, "received": False}
                    reply = request(bridge, state, message)
                    check_hidden()
                    assert any(r["path"] == path and r["status"] == 200 for r in origin.requests), label
                    if suffix is None:
                        assert reply.get("ok") is False, f"Accepted {label}"
                        error = unquote(json.dumps(reply)).casefold()
                        for part in ("://", "127.0.0.1", token):
                            assert part not in error, f"URL leaked for {label}"
                        assert set(files.iterdir()) == saved.keys(), f"Unexpected output for {label}"
                        continue

                    assert reply.get("ok") is True, f"Rejected {label}"
                    assert request(bridge, state, receipt) == {"ok": True, "received": True}
                    assert request(bridge, state, message) == {"ok": True}
                    output = win.eventually(new_file, process)
                    assert output.suffix.lower() == suffix, (label, output.name)
                    if path.startswith("/photo_"):
                        assert output.name == "photo_2026.12.28.png"
                    assert output.read_bytes() == data, f"Wrong bytes for {label}"
                    saved[output] = data
                    win.eventually(lambda: set(files.iterdir()) == saved.keys(), process)

        assert set(files.iterdir()) == saved.keys(), "Unexpected files or unfinished transfers"
        for path, data in saved.items():
            assert path.read_bytes() == data, f"Changed contents of {path.name}"
        assert not (state / "startup-error.txt").exists()
        assert not (state / "browser-contact").exists(), "CLI checks are not browser contact"
        print("Asset bridge passed. Exact PNG and MP4 bytes, safe suffixes, hidden queue and private errors.")


if __name__ == "__main__":
    folder = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release"
    run(folder)
