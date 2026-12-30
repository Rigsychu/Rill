"""Inspect and run the packaged desktop, bridge and update transaction on the build OS."""
from __future__ import annotations

import json
import os
from pathlib import Path
import plistlib
import stat
import subprocess as sp
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from package_unix import APP_ID, BINS, DIST, VERSION, native_target  # noqa: E402


def run(*args, **kw):
    sp.run(args, cwd=ROOT, check=True, **kw)


def verify_zip(archive, mac):
    files = (ROOT / "assets/core-files.txt").read_text("ascii").splitlines()
    resources = {name for name in files if not name.endswith(".exe")}
    if mac:
        prefix = "Rill.app/Contents/"
        expected = ({"MacOS/" + name for name in BINS} | {"Resources/" + name for name in resources}
                    | {"_CodeSignature/CodeResources", "Info.plist", "Resources/Rill.icns"})
    else:
        prefix = "Rill/"
        expected = set(BINS) | resources
    with zipfile.ZipFile(archive) as package:
        assert not package.testzip()
        assert sorted(package.namelist()) == sorted(prefix + name for name in expected)
        for name in BINS:
            path = prefix + ("MacOS/" if mac else "") + name
            mode = package.getinfo(path).external_attr >> 16
            assert stat.S_ISREG(mode) and mode & 0o111 and not mode & 0o022, oct(mode)
        for name in resources:
            data = package.read(prefix + ("Resources/" if mac else "") + name)
            if name == "THIRD-PARTY-NOTICES.txt":
                assert b"Rust dependencies" in data and b"librqbit" in data
            else:
                source = ROOT / ("docs/GUIDE.md" if name == "README.md" else name)
                assert data == source.read_bytes(), name
        if mac:
            info = plistlib.loads(package.read(prefix + "Info.plist"))
            assert info["CFBundleShortVersionString"] == VERSION and info["CFBundleIdentifier"] == APP_ID
            assert {s for item in info["CFBundleURLTypes"] for s in item["CFBundleURLSchemes"]} == {"rill", "magnet"}


def main():
    target, label = native_target()
    mac = sys.platform == "darwin"
    archive = DIST / f"Rill-Core-{label}.zip"
    verify_zip(archive, mac)
    with tempfile.TemporaryDirectory(prefix="Rill release test ") as directory:
        root = Path(directory).resolve()
        run("unzip", "-q", archive, "-d", root)
        if mac:
            app = root / "Rill.app"
            bins = app / "Contents/MacOS"
            run("codesign", "--verify", "--deep", "--strict", app)
            for name in BINS:
                expected = "arm64" if target.startswith("aarch64") else "x86_64"
                assert sp.check_output(["lipo", "-archs", bins / name], text=True).strip() == expected
            run("hdiutil", "verify", "-quiet", DIST / f"Rill-{label}.dmg")
        else:
            bins = root / "Rill"
            installer = DIST / f"Rill-{label}.deb"
            run("dpkg-deb", "--extract", installer, root / "deb")
            installed = root / "deb/opt/rill"
            for name in BINS:
                assert (installed / name).read_bytes() == (bins / name).read_bytes()
                assert "not found" not in sp.check_output(["ldd", installed / name], text=True)
            run(sys.executable, "tests/native_bridge.py", installed)
        # A display is optional when verifying archives on a headless builder.
        desktop = ["--desktop"] if sys.argv[1:] == ["--desktop"] else []
        run(sys.executable, "tests/native_bridge.py", bins, *desktop)
        ext = (app / "Contents/Resources" if mac else bins) / "extension/manifest.json"
        assert json.loads(ext.read_text("utf-8"))["version"] == VERSION
    run("cargo", "test", "--locked", "--lib", "update::tests::local_release_matches_updater",
        "--", "--ignored", "--exact", env=dict(os.environ, RILL_TEST_CORE=str(archive)))
    print(f"Verified native {label} archive, installer, browser host and rollback", flush=True)


if __name__ == "__main__":
    main()
