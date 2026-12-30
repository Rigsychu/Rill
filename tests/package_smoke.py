"""Validate release archives and the native messaging protocol without installing anything."""

import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]
DIST = ROOT / "dist"
ID = (ROOT / "assets/extension-id.txt").read_text("ascii")


def request(exe, state, message, extension=ID):
    body = json.dumps(message).encode("utf-8")
    result = subprocess.run(
        [exe, "chrome-extension://" + extension + "/"],
        input=struct.pack("<I", len(body)) + body, capture_output=True, check=True,
        timeout=65, env={**os.environ, "RILL_DATA_DIR":str(state)},
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    assert len(result.stdout) >= 4, result.stderr
    length, = struct.unpack_from("<I", result.stdout)
    assert length == len(result.stdout)-4
    return json.loads(result.stdout[4:])


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f,"sha256").hexdigest()


def verify():
    for doc in ("README.md", "privacy.html", "01-Download-button.png", "02-Toolbar.png"):
        assert (DIST / "Store-Kit" / doc).read_bytes() == (ROOT / "scripts/store" / doc).read_bytes()
        if doc.endswith(".png"):
            data = (DIST / "Store-Kit" / doc).read_bytes()
            assert data.startswith(b"\x89PNG\r\n\x1a\n") and struct.unpack(">IIBB", data[16:26]) == (1280,800,8,2)
    assert (DIST / "Store-Kit/icon-128.png").read_bytes() == (ROOT / "extension/icon128.png").read_bytes()
    for line in (DIST / "SHA256SUMS.txt").read_text("ascii").splitlines():
        sha, name = line.split()
        path = DIST / name
        assert digest(path) == sha
        with zipfile.ZipFile(path) as archive, tempfile.TemporaryDirectory() as temp:
            assert archive.testzip() is None
            parts = [Path(n) for n in archive.namelist()]
            assert all(not p.is_absolute() and ".." not in p.parts for p in parts)
            assert not any(set(p.parts) & {".git",".tools",".qa","target","queue.json","__pycache__","node_modules"} for p in parts)
            assert not any(p.suffix in (".pdb",".map",".d") for p in parts)
            if name == "Rill-Chrome-Web-Store.zip":
                expected = {p.name: p for p in (ROOT / "extension").iterdir() if p.name != "README.md"}
                expected["LICENSE"] = ROOT / "LICENSE"
                assert set(archive.namelist()) == set(expected)
                manifest = json.loads(archive.read("manifest.json"))
                bundled = json.loads(expected["manifest.json"].read_text("utf-8"))
                assert "key" not in manifest and manifest["version"] == bundled["version"]
                assert manifest["optional_host_permissions"] == [
                    site for site in bundled["optional_host_permissions"] if "youtube" not in site]
                assert manifest["permissions"] == bundled["permissions"]
                import sys
                sys.path.insert(0, str(ROOT / "scripts"))
                from package import store_resources, extension_files
                for key, data in store_resources(extension_files()).items():
                    assert archive.read(key) == (data if isinstance(data, bytes) else data.read_bytes()), key
                assert b"YouTube" not in archive.read("popup.html")
                assert b"youtubePlayer" not in archive.read("page-media.js")
                print("Web Store draft OK, root manifest and runtime files only",flush=True)
                continue
            if name == "Rill-Source.zip":
                assert not any(p.suffix in (".exe",".dll") for p in parts)
                for file in ("Cargo.lock","package.json","package-lock.json","scripts/minify-ui.cjs",
                             "scripts/release.ps1","tests/release_desktop.py","tests/release_privacy.py",
                             "scripts/pair_store.py","scripts/setup.py","scripts/RillSetup.cs",
                             "LICENSE","ui/app.js","extension/themes.js","extension/worker.js","extension/delivery.js"):
                    assert archive.read("Rill-Source/" + file) == (ROOT / file).read_bytes()
                print("Source archive OK",flush=True)
                continue
            archive.extractall(temp)
            root = Path(temp) / "Rill"
            state = Path(temp) / "empty-state"
            exe = root / "rill-bridge.exe"
            full = name == "Rill-Windows-x64.zip"
            for file in ("Rill.exe","rill-bridge.exe"):
                assert digest(root/file) == digest(ROOT/"target/release"/file)
            source = ROOT / "extension"
            assert {p.name for p in (root / "extension").iterdir()} == {p.name for p in source.iterdir()}
            for file in source.iterdir():
                assert (root / "extension" / file.name).read_bytes() == file.read_bytes()
            assert (root / "LICENSE").read_bytes() == (ROOT / "LICENSE").read_bytes()
            assert json.loads((root / "extension/manifest.json").read_text("utf-8"))["version"] == VERSION
            assert request(exe,state,{"action":"ping"},"a"*32)["ok"] is False
            assert request(exe,state,{"action":"ping"}) == {"ok":True,"media":full,"version":VERSION,"queue":True,
                                                       "controls":True,"review_links":True,"source_pages":True}
            if store := (ROOT / "assets/store-extension-id.txt").read_text("ascii").strip():
                assert request(exe,state,{"action":"ping"},store)["ok"]
                blocked = "https://www.youtube.com/watch?v=abcdefghijk"
                for message in (
                    {"action": "add", "url": blocked},
                    {"action": "inspect", "url": blocked},
                    {"action": "media", "url": blocked, "quality": "best"},
                    {"action": "asset", "url": "https://media.googlevideo.com/video.mp4", "kind": "video"},
                    {"action": "capture", "url": "https://example.org/movie.mp4", "original": blocked},
                ):
                    reply = request(exe, state, message, store)
                    assert reply.get("ok") is False and reply.get("keep") is True, reply
                    assert "Chrome Web Store edition" in reply["error"], reply
            assert not request(exe,state,{"action":"media","url":"file:///invalid","quality":"best"})["ok"]
            if full:
                for item in (root/"media-notices/SHA256SUMS.txt").read_text().splitlines():
                    expected, helper = item.split()
                    assert digest(root/"media"/helper) == expected
                for binary in ("ffprobe.exe","ffmpeg.exe"):
                    result = subprocess.run([root/"media"/binary,"-version"],cwd=root,
                                            check=True,capture_output=True,timeout=30,
                                            creationflags=subprocess.CREATE_NO_WINDOW)
                    assert b"version" in result.stdout
            else:
                assert not (root/"media").exists()
            print(name,"native host and bundle OK",flush=True)


if __name__ == "__main__":
    verify()
