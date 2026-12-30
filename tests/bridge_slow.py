"""Windows integration test for slow capture and a desktop that starts draining late.

Uses copied debug executables, a temporary queue, a private Windows desktop and
a loopback server. Run with python -B tests/bridge_slow.py.
"""

from concurrent.futures import ThreadPoolExecutor
import json
import msvcrt
import os
from pathlib import Path
import shutil
import tempfile
import threading
import time
from unittest.mock import patch

from bridge_assets import private_queue
from fixture import fixture, payload
from package_smoke import ROOT, request


def run():
    with tempfile.TemporaryDirectory(prefix="rill-slow-") as tmp, fixture() as origin, \
            patch.dict(os.environ, NO_PROXY="*"):
        root = Path(tmp)
        for name in ("Rill.exe", "rill-bridge.exe"):
            shutil.copyfile(ROOT / "target/debug" / name, root / name)
        bridge = root / "rill-bridge.exe"
        state, files = root / "state", root / "files"
        state.mkdir()
        files.mkdir()
        settings = {"folder": str(files), "tray": True, "retries": 0,
                    "notifications": False, "keep_awake": False}
        (state / "queue.json").write_text(json.dumps({"settings": settings, "jobs": []}), encoding="utf8")
        size = 1024 * 1024 + 1
        slow = f"/file/startup.zip?size={size}&key=fixture%2Bvalue+2"
        blocked = f"/file/browser.zip?size={size}&key=fixture%2Bvalue+2"
        release = threading.Event()

        def serve(handler):
            if handler.path == slow and not origin.requests:
                time.sleep(3)
            if handler.path == blocked:
                release.wait(12)
            return False

        origin.before_request = serve

        def capture(path):
            return request(bridge, state, {"action": "capture", "url": origin.base_url + path, "size": size})

        # A cold desktop acquires the instance lock before opening its queue.
        # Hold that same byte range while the real bridge publishes its ticket.
        with ThreadPoolExecutor(max_workers=1) as pool:
            with (state / "instance.lock").open("w+b") as lock:
                msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
                start = time.monotonic()
                pending = pool.submit(capture, slow)
                inbox = state / "browser"
                while not list(inbox.glob("*.json")):
                    assert not pending.done(), "Bridge gave up before publishing the capture"
                    assert time.monotonic() - start < 8, "Capture was never published"
                    time.sleep(0.025)
                time.sleep(5)
                assert not pending.done(), "Bridge withdrew its ticket during startup"
                assert len(list(inbox.glob("*.json"))) == 1
            with private_queue(root, state) as (_, check_hidden):
                assert pending.result(timeout=6) == {"ok": True}
                assert 8 <= time.monotonic() - start < 18
                output = files / "startup.zip"
                deadline = time.monotonic() + 8
                while not output.is_file():
                    assert time.monotonic() < deadline, "The accepted capture did not complete"
                    time.sleep(0.05)
                assert output.read_bytes() == payload(size)
                check_hidden()

                start = time.monotonic()
                try:
                    reply = capture(blocked)
                finally:
                    release.set()
                assert 5.5 <= time.monotonic() - start < 10
                assert reply.get("ok") is False and reply.get("keep") is True
                assert reply["code"] == "capture-timeout"
                assert all(value not in json.dumps(reply) for value in ("127.0.0.1", "fixture", "browser.zip"))
                assert request(bridge, state, {"action": "queue"})["queue"]["items"] == []
                assert list(files.iterdir()) == [output]
                assert not list(inbox.iterdir())
        print("Slow capture passed. Three-second headers, five-second startup, one file and private fallback.")


if __name__ == "__main__":
    run()
