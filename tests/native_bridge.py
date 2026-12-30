"""Unix native messaging with a disposable HOME and loopback-only fixtures.

Run with no argument for the debug desktop lifecycle test. Pass a directory
containing Rill and rill-bridge for registration and packaged host checks.
Append --desktop to exercise cold start and downloading in the packaged app.
"""

import base64
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from fixture import fixture, payload


ROOT = Path(__file__).resolve().parents[1]
EXTENSION = (ROOT / "assets/extension-id.txt").read_text("ascii").strip()
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
)


def request(bridge, env, message, extension=EXTENSION):
    data = json.dumps(message).encode()
    result = subprocess.run(
        [bridge, f"chrome-extension://{extension}/"], cwd=bridge.parent, env=env,
        input=struct.pack("=I", len(data)) + data, capture_output=True, check=True, timeout=23,
    )
    assert len(result.stdout) >= 4, result.stderr
    size, = struct.unpack_from("=I", result.stdout)
    assert size == len(result.stdout) - 4
    return json.loads(result.stdout[4:])


def eventually(check, seconds=10):
    deadline = time.monotonic() + seconds
    while not check():
        assert time.monotonic() < deadline, "Timed out waiting for the private Rill instance"
        time.sleep(0.05)


def launcher():
    # Stand in for the sibling executable only long enough to simulate a slow
    # startup. Own the real desktop child until shutdown, without reading PIDs
    # from files or touching any Rill instance outside this test.
    state = Path(os.environ["RILL_DATA_DIR"])
    with (state / "launches").open("a", encoding="utf-8") as trace:
        trace.write(json.dumps(sys.argv[2:]) + "\n")
    stop = state / "stop"
    try:
        assert sys.argv[2:] == ["--background"]
        time.sleep(5)
        if stop.exists():
            return
        with (state / "desktop.log").open("wb") as log, subprocess.Popen(
            [os.environ["RILL_FIXTURE_APP"], "--background"], cwd=state, stdin=subprocess.DEVNULL,
            stdout=log, stderr=log,
        ) as app:
            try:
                eventually(lambda: stop.exists() or app.poll() is not None, 60)
            finally:
                if app.poll() is None:
                    app.terminate()
                    try:
                        app.wait(timeout=6)
                    except subprocess.TimeoutExpired:
                        app.kill()
    finally:
        (state / "closed").touch()


def registration(folder, env, config):
    bridge, desktop = folder / "rill-bridge", folder / "Rill"
    assert os.access(bridge, os.X_OK) and os.access(desktop, os.X_OK)
    browsers = (["Google/Chrome", "Chromium", "Microsoft Edge"] if sys.platform == "darwin"
                else ["google-chrome", "chromium", "microsoft-edge"])
    browsers.append("BraveSoftware/Brave-Browser")
    (config / browsers[-1]).mkdir(parents=True)
    paths = [config / name / "NativeMessagingHosts/com.rill.downloads.json" for name in browsers]
    state = Path(env["RILL_DATA_DIR"])
    version = json.loads((ROOT / "extension/manifest.json").read_text("utf-8"))["version"]
    assert not request(bridge, env, {"action": "ping"}, "a" * 32)["ok"]
    assert request(bridge, env, {"action": "queue"}) == {"ok": True, "queue": None}
    assert not (state / "browser-contact").exists()
    assert not any(p.exists() for p in paths)
    for action in ("--enable-browser", "--enable-browser"):
        subprocess.run([desktop, action], cwd=state, env=env, timeout=15, check=True)
    for path in paths:
        manifest = json.loads(path.read_text("utf-8"))
        assert manifest["name"] == "com.rill.downloads" and manifest["type"] == "stdio"
        assert manifest["path"] == str(bridge)
        assert manifest["allowed_origins"][0] == f"chrome-extension://{EXTENSION}/"
        assert path.stat().st_mode & 0o077 == 0
    ping = request(bridge, env, {"action": "ping"})
    assert ping["version"] == version and not ping.get("running")
    assert all(ping[key] is True for key in ("ok", "queue", "controls", "review_links", "source_pages"))
    assert (state / "browser-contact").is_file()
    paths[-1].write_bytes(b"other")
    subprocess.run([desktop, "--disable-browser"], cwd=state, env=env, timeout=15, check=True)
    assert paths[-1].read_bytes() == b"other" and not any(p.exists() for p in paths[:-1])
    assert not (state / "instance.lock").exists()
    print("Verified private browser registration, upgrade, host ping and cleanup", version)


def handoff(root, env, origin, binaries):
    state = Path(env["RILL_DATA_DIR"])
    files = root / "downloads"
    files.mkdir()
    # A release build must create the WebView even when started by the bridge.
    settings = dict(folder=str(files), retries=0, tray=False, keep_awake=False, notifications=False)
    queue = state / "queue.json"
    queue.write_text(json.dumps({"settings": settings, "jobs": []}), "utf-8")
    folder = root / "slow startup"
    folder.mkdir()
    bridge = shutil.copy2(binaries / "rill-bridge", folder / "rill-bridge")
    env.update(RILL_FIXTURE_APP=str(binaries / "Rill"), RILL_FIXTURE_PYTHON=sys.executable,
               RILL_FIXTURE_SCRIPT=str(Path(__file__).resolve()))
    sibling = folder / "Rill"
    sibling.write_text('#!/bin/sh\nexec "$RILL_FIXTURE_PYTHON" -B "$RILL_FIXTURE_SCRIPT" --launch "$@"\n',
                       encoding="utf-8", newline="\n")
    sibling.chmod(0o700)
    n = 1024 * 1024 + 1
    token = uuid4().hex
    path = f"/file/slow.zip?size={n}&sig={token}%2Bvalue+2"
    image = f"/sample.png?sig={token}"
    delivery = str(uuid4())
    receipt = dict(action="receipt", delivery=delivery)

    def serve(handler):
        if handler.path == path and not origin.requests:
            time.sleep(3)
        if handler.path != image:
            return False
        handler._headers(200, {"Content-Type": "image/png", "Content-Length": len(PNG)})
        if handler.command == "GET":
            handler.wfile.write(PNG)
        return True

    origin.before_request = serve
    assert request(bridge, env, receipt) == {"ok": True, "received": False}
    assert not (state / "launches").exists()
    try:
        start = time.monotonic()
        reply = request(bridge, env, dict(action="capture", url=origin.base_url + path, size=n))
        assert reply == {"ok": True}, reply
        assert 8 <= time.monotonic() - start < 18
        eventually(lambda: (files / "slow.zip").is_file())
        assert (files / "slow.zip").read_bytes() == payload(n)
        asset = dict(action="asset", kind="image", url=origin.base_url + image, delivery=delivery)
        assert request(bridge, env, asset) == {"ok": True}
        assert request(bridge, env, receipt) == {"ok": True, "received": True}
        assert request(bridge, env, asset) == {"ok": True}
        eventually(lambda: (files / "sample.png").is_file())
        assert (files / "sample.png").read_bytes() == PNG
        assert set(p.name for p in files.iterdir()) == {"sample.png", "slow.zip"}
        # A reply must be observable only after the corresponding request has
        # been consumed. Check immediately on repeated reads without a grace period.
        for _ in range(6):
            assert request(bridge, env, {"action": "queue"})["queue"]["items"] == []
            remaining = [p.suffix for p in (state / "browser").iterdir()]
            assert not remaining, remaining
        for private in ("browser", "instance-mailbox", "instance.lock", "queue.key"):
            assert (state / private).stat().st_mode & 0o077 == 0, private
        assert token not in queue.read_text("utf-8")
        assert (state / "launches").read_text("utf-8").splitlines() == ['["--background"]']
        print("Verified cold start, slow capture, replay receipt, exact files and private IPC")
    finally:
        (state / "stop").touch()
        if (state / "launches").exists():
            eventually(lambda: (state / "closed").exists(), 15)
        for name in ("startup-error.txt", "desktop.log"):
            if (state / name).is_file():
                print((state / name).read_text("utf-8", errors="replace")[-1200:], file=sys.stderr)


def main():
    if sys.platform not in ("darwin", "linux"):
        raise SystemExit("Run native_bridge.py on macOS or Linux")
    if sys.argv[1:2] == ["--launch"]:
        return launcher()
    debug = len(sys.argv) == 1
    folder = ROOT / "target/debug" if debug else Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="rill-bridge-") as tmp:
        root = Path(tmp).resolve()
        home, config, state = root / "home", root / "config", root / "state"
        home.mkdir(mode=0o700)
        state.mkdir(mode=0o700)
        env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(config),
                   XDG_DATA_HOME=str(root / "data"), XDG_CACHE_HOME=str(root / "cache"),
                   RILL_DATA_DIR=str(state), RILL_TORRENT_NO_DHT="1", RILL_TEST_BACKGROUND="1",
                   NO_PROXY="*", no_proxy="*")
        env.pop("RILL_TEST_DESKTOP", None)
        if sys.platform == "darwin":
            config = home / "Library/Application Support"
        registration(folder, env, config)
        if debug or sys.argv[2:] == ["--desktop"]:
            with fixture() as origin:
                handoff(root, env, origin, folder)


if __name__ == "__main__":
    main()
