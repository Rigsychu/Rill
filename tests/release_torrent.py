"""Exercise the packaged client on a separate desktop with only loopback peers.

The debug driver saves a scheduled magnet into a temporary queue and exits.
Only the shipping application exchanges metadata or file bytes.
"""
import ctypes as ct
from ctypes import wintypes as w
import os
from pathlib import Path
import sys
import time
from uuid import uuid4

import release_desktop as win
from torrent_fixture import torrent_fixture
from torrent_transfer import TorrentTransfers


def run(root):
    harness = TorrentTransfers()
    harness.setUp()
    try:
        with torrent_fixture(multi=True, private=False, request_upload=True, delay=0.007) as swarm:
            with harness.driver():
                settings = harness.settings(auto_resume=True, tray=True)
                assert not settings["torrent_upload"]
                job, = harness.call("add", input={"urls": swarm.magnet, "folder": str(harness.folder),
                                                  "scheduled": int(time.time() * 1000) + 2000})
                assert harness.call("target", id=job)["status"] == "scheduled"
            assert not swarm.announces and not swarm.requests
            name = "RillTorrent-" + uuid4().hex
            desktop = win.create_desktop(name, None, None, 0, 0x10000000, None)
            if not desktop:
                raise ct.WinError(ct.get_last_error())
            proc = win.Process()
            try:
                start = win.Startup(cb=ct.sizeof(win.Startup), desktop=name)
                env = {**os.environ, "RILL_DATA_DIR": str(harness.state), "NO_PROXY": "*",
                       "RILL_TORRENT_NO_DHT": "1"}
                block = ct.create_unicode_buffer("".join(f"{k}={v}\0" for k, v in sorted(env.items())) + "\0")
                exe = root / "Rill.exe"
                args = ct.create_unicode_buffer(f'"{exe}" --background')
                if not win.create_process(str(exe), args, None, None, False, 0x400, block, str(root),
                                          ct.byref(start), ct.byref(proc)):
                    raise ct.WinError(ct.get_last_error())
                win.close_handle(proc.thread)
                window = win.eventually(lambda: win.main_window(desktop, proc.pid), proc.process)
                win.eventually(lambda: (harness.folder / swarm.name).is_dir(), proc.process)
                swarm.assert_files(harness.folder)
                assert swarm.metadata_requests and swarm.upload_requests and not swarm.uploaded
                assert not win.visible(window) and not (harness.state / "WebView").exists()
                # Wait for the queue actor to record completion before WM_CLOSE.
                def inactive():
                    reply = win.request(root / "rill-bridge.exe", harness.state, {"action": "overview"})
                    return reply["activity"]["active"] == 0
                win.eventually(inactive, proc.process)
                assert win.post(window, 0x10, 0, 0)
                assert win.wait(proc.process, 12000) == 0
                status = w.DWORD()
                assert win.exit_code(proc.process, ct.byref(status)) and status.value == 0
            finally:
                if proc.process:
                    if win.wait(proc.process, 0) == 258:
                        win.stop(proc.process, 1)
                        win.wait(proc.process, 3000)
                    win.close_handle(proc.process)
                win.close_desktop(desktop)
            harness.check_queue(swarm)
            with harness.driver():
                saved = harness.call("target", id=job)
                assert saved["status"] == "completed" and saved["done"] == swarm.size
                assert not saved["torrent"]["private"] and saved["torrent"]["uploaded"] == 0
            print("Shipping client passed. Scheduled public-format magnet, exact folder, zero uploads, no WebView.")
    finally:
        harness.doCleanups()


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else win.ROOT / "target/release")
