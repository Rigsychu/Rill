"""Launch the real desktop on an isolated queue and assert a rendered IPC round trip."""
import json
from contextlib import contextmanager
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
PLATFORM = {"win32": "windows", "darwin": "macos", "linux": "linux"}[sys.platform]
BINARY = ROOT / "target/debug" / ("Rill.exe" if os.name == "nt" else "Rill")


@contextmanager
def profile():
    tmp = tempfile.TemporaryDirectory(prefix="rill-webview-")
    try:
        yield Path(tmp.name).resolve()
    finally:
        # WebView2 can flush a cache file shortly after the desktop exits.
        for attempt in range(51):
            try:
                tmp.cleanup()
                break
            except OSError as exc:
                if getattr(exc, "winerror", None) not in (5, 32, 145) or attempt == 50:
                    raise
                time.sleep(0.1)


def main():
    version = json.loads((ROOT / "extension/manifest.json").read_text(encoding="utf-8"))["version"]
    with profile() as directory:
        state = directory / "state"
        env = dict(os.environ, RILL_TEST_DESKTOP="1", RILL_DATA_DIR=str(state), RILL_TORRENT_NO_DHT="1")
        if os.name == "nt":
            env["RILL_TEST_BACKGROUND"] = "1"
        else:
            env["XDG_CONFIG_HOME"] = str(directory / "config")
            env["XDG_CACHE_HOME"] = str(directory / "cache")
            env["XDG_DATA_HOME"] = str(directory / "local")
        subprocess.run([BINARY], env=env, cwd=directory, timeout=60, check=True)
        ready = json.loads((state / "desktop-ready").read_text(encoding="utf-8"))
        assert ready == dict(platform=PLATFORM, version=version, queueRendered=True,
                             toolbarVisible=True, jobs=0, ipc=True), ready
        print("Verified desktop", ready)


if __name__ == "__main__":
    main()
