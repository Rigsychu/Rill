"""Check both Rill extension identities against one built bridge, without installation.

    python -B tests/store_pair.py --bridge target/debug/rill-bridge.exe --public-key .qa/chrome-store-public.pem

Use tests/release_chrome.py --store-public-key FILE after installation for real
Chromium Native Messaging. Both tests use the full unpacked extension and the
actual Store ZIP, overriding the latter's location with --store-zip if needed.
"""

import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile
from urllib.parse import urlsplit
from zipfile import ZipFile

from package_smoke import ID, ROOT, digest, request

sys.path.insert(0, str(ROOT / "scripts"))
from pair_store import extension_id, pair

STORE_ZIP = ROOT / "dist/Rill-Chrome-Web-Store.zip"


@dataclass(frozen=True)
class Case:
    name: str
    extension_id: str
    folder: Path
    extension: Path
    state: Path


def stage_store(archive, extension, version, key):
    """Stage the shipped files without inheriting any local extension code."""
    with ZipFile(archive) as package:
        names = package.namelist()
        # The distribution contains flat files. Reject aliases, paths and
        # duplicate Windows names before writing anything into the fixture.
        if (any(not re.fullmatch(r"[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)?", n) for n in names)
                or len({n.lower() for n in names}) != len(names)
                or sum(info.file_size for info in package.infolist()) > 32 * 1024 * 1024):
            raise ValueError("Unexpected Store extension archive layout or size")
        assert {"manifest.json", "worker.js", "popup.html", "popup.js"} <= set(names)
        manifest = json.loads(package.read("manifest.json"))
        assert manifest.get("version") == version, "Rebuild the Store ZIP for the current extension version"
        assert manifest["manifest_version"] == 3 and "nativeMessaging" in manifest["permissions"]
        assert "key" not in manifest, "The distributed Store manifest must omit the developer key"
        patterns = [value for field in ("permissions", "optional_permissions", "host_permissions",
                                        "optional_host_permissions") for value in manifest.get(field, [])]
        for section in ("content_scripts", "web_accessible_resources"):
            for resource in manifest.get(section, []):
                patterns.extend(resource.get("matches", []))
        patterns.extend(manifest.get("externally_connectable", {}).get("matches", []))
        for pattern in patterns:
            if "://" not in pattern:
                continue
            # A wildcard scheme is valid in Chrome match patterns. Preserve
            # the host while parsing it with a concrete scheme.
            host = (urlsplit("https://" + pattern.split("://", 1)[1]).hostname or "").rstrip(".")
            for site in ("youtube.com", "youtu.be", "youtube-nocookie.com"):
                assert host != site and not host.endswith("." + site), f"Store manifest grants {pattern}"
        extension.mkdir(parents=True)
        for name in names:
            if name != "manifest.json":
                (extension / name).write_bytes(package.read(name))
        # Only the disposable Chromium fixture gets the Store public key.
        (extension / "manifest.json").write_text(json.dumps({**manifest, "key": key}), "utf-8")


def check(base, bridge, source, public_key, browser=None, *, store_zip=STORE_ZIP):
    """Exercise stdio first, then optionally the real browser transport."""
    manifest_file = source / "manifest.json"
    original = manifest_file.read_bytes()
    manifest = json.loads(original)
    assert manifest["manifest_version"] == 3 and "nativeMessaging" in manifest["permissions"]
    assert extension_id(manifest["key"]) == ID, "Unpacked extension key does not match its ID"
    store = (ROOT / "assets/store-extension-id.txt").read_text("ascii").strip()
    key = public_key.read_text("ascii").strip()
    pair(key, store, store, ID)
    key = key.removeprefix("-----BEGIN PUBLIC KEY-----").removesuffix("-----END PUBLIC KEY-----")
    key = "".join(key.split())
    fingerprint = digest(bridge)
    store_digest = digest(store_zip)
    stage_store(store_zip, base / "store/extension", manifest["version"], key)
    shutil.copytree(source, base / "unpacked/extension", ignore=shutil.ignore_patterns("_metadata"))
    reports = {}
    for name, expected in (("unpacked", ID), ("store", store)):
        folder = base / name
        extension = folder / "extension"
        staged = json.loads((extension / "manifest.json").read_bytes())
        origin = extension_id(staged["key"])
        assert origin == expected
        state = folder / "state"
        state.mkdir()
        reply = request(bridge, state, {"action": "ping"}, origin)
        assert reply.get("ok") and reply.get("version") == staged["version"], (name, reply)
        assert reply.get("queue") and reply.get("controls") and not reply.get("running"), (name, reply)
        assert request(bridge, state, {"action": "queue"}, origin) == {"ok": True, "queue": None}
        assert not (state / "browser-contact").exists(), "Direct stdio must not count as browser contact"
        if browser:
            browser(Case(name, origin, folder, extension, state), reply)
        assert not (state / "queue.json").exists()
        assert not (state / "WebView").exists()
        assert digest(bridge) == fingerprint, "Bridge changed during the pairing test"
        reports[name] = origin
    # Same host, unrelated origin. A wildcard allowlist must fail this check.
    unrelated = next(c * 32 for c in "abc" if c * 32 not in reports.values())
    denied = request(bridge, base / "unrelated", {"action": "ping"}, unrelated)
    assert not denied["ok"] and "origin" in denied["error"].lower(), denied
    assert manifest_file.read_bytes() == original
    assert digest(store_zip) == store_digest, "Store archive changed during the pairing test"
    return {"version": manifest["version"], "bridge_sha256": fingerprint,
            "store_zip_sha256": store_digest, "extensions": reports,
            "transport": "Chromium and stdio" if browser else "stdio"}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", type=Path, required=True, help="Built rill-bridge.exe to check")
    parser.add_argument("--public-key", type=Path, required=True, help="Store public key in PEM or base64")
    parser.add_argument("--store-zip", type=Path, default=STORE_ZIP, help="Override dist/Rill-Chrome-Web-Store.zip")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rill-store-pair-") as tmp:
        print(json.dumps(check(Path(tmp), args.bridge.resolve(), ROOT / "extension", args.public_key,
                               store_zip=args.store_zip)))
