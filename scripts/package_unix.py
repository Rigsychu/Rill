"""Build native packages with the platform toolchain. See docs/GUIDE.md."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess as sp
import sys
import tempfile
import tomllib

import package

ROOT = package.ROOT
DIST = package.DIST
BINS = ("Rill", "rill-bridge")
APP_ID = "app.rill.downloads"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]
TARGETS = {
    ("linux", "x86_64"): ("x86_64-unknown-linux-gnu", "Linux-x64"),
    ("darwin", "arm64"): ("aarch64-apple-darwin", "macOS-arm64"),
    ("darwin", "x86_64"): ("x86_64-apple-darwin", "macOS-x64"),
}


def run(*args, cwd=ROOT, **options):
    sp.run(args, cwd=cwd, check=True, **options)


def native_target():
    target = TARGETS.get((sys.platform, platform.machine()))
    if not target:
        raise SystemExit("Build on x86-64 Linux, Apple Silicon macOS or Intel macOS.")
    details = sp.check_output(["rustc", "-vV"], text=True)
    if f"host: {target[0]}" not in details.splitlines():
        raise SystemExit("Use a native Rust toolchain for this package.")
    return target


def build():
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    env = dict(os.environ, RILL_MINIFY_UI="1", MACOSX_DEPLOYMENT_TARGET="13.0")
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([
        f"--remap-path-prefix={ROOT}=/rill",
        f"--remap-path-prefix={cargo_home}=/cargo",
        "--remap-path-prefix=" + str(Path.home()) + "=/home/build",
    ])
    run("cargo", "build", "--release", "--locked", "--bins", env=env)


def populate(bin_dir, resources, target, label):
    bin_dir.mkdir(parents=True, exist_ok=True)
    resources.mkdir(parents=True, exist_ok=True)
    for name in BINS:
        binary = bin_dir / name
        shutil.copyfile(ROOT / "target/release" / name, binary)
        binary.chmod(0o755)
    sources = package.extension_files()
    if json.loads(sources["extension/manifest.json"].read_text("utf-8"))["version"] != VERSION:
        raise ValueError("The extension and app must have matching versions")
    sources.update({"LICENSE": ROOT / "LICENSE", "README.md": ROOT / "docs/GUIDE.md"})
    (resources / "extension").mkdir()
    for name, source in sources.items():
        shutil.copyfile(source, resources / name)
    notices = package.rust_notices(target, label.replace("-", " "))
    (resources / "THIRD-PARTY-NOTICES.txt").write_bytes(notices)


def mac_icon(tmp: Path, dest: Path):
    icons = tmp / "Rill.iconset"
    icons.mkdir()
    resvg = shutil.which("resvg")
    for points in (16, 32, 128, 256, 512):
        for scale in (1, 2):
            suffix = "@2x" if scale == 2 else ""
            out = icons / f"icon_{points}x{points}{suffix}.png"
            pixels = str(points * scale)
            if resvg:
                run(resvg, "-w", pixels, "-h", pixels, ROOT / "assets/rill.svg", out)
            else:
                run("rsvg-convert", "-w", pixels, "-h", pixels, "-o", out, ROOT / "assets/rill.svg")
    run("iconutil", "-c", "icns", icons, "-o", dest)


def mac_app(tmp, target, label):
    app = tmp / "Rill.app"
    contents = app / "Contents"
    bin_dir = contents / "MacOS"
    resources = contents / "Resources"
    populate(bin_dir, resources, target, label)
    mac_icon(tmp, resources / "Rill.icns")
    info = {
        "CFBundleDevelopmentRegion": "en",
        "CFBundleExecutable": "Rill",
        "CFBundleIdentifier": APP_ID,
        "CFBundleIconFile": "Rill.icns",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleName": "Rill",
        "CFBundleDisplayName": "Rill",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": VERSION,
        "CFBundleVersion": VERSION,
        "LSMinimumSystemVersion": "13.0",
        "LSApplicationCategoryType": "public.app-category.utilities",
        "NSHighResolutionCapable": True,
        "NSPrincipalClass": "NSApplication",
        "CFBundleURLTypes": [
            {"CFBundleTypeRole": "Viewer", "CFBundleURLName": APP_ID + ".link",
             "CFBundleURLSchemes": ["rill"], "LSHandlerRank": "Alternate"},
            {"CFBundleTypeRole": "Viewer", "CFBundleURLName": APP_ID + ".magnet",
             "CFBundleURLSchemes": ["magnet"], "LSHandlerRank": "Alternate"},
        ],
        "CFBundleDocumentTypes": [{
            "CFBundleTypeName": "BitTorrent file", "CFBundleTypeRole": "Viewer",
            "LSHandlerRank": "Alternate", "LSItemContentTypes": ["org.bittorrent.torrent"],
            "CFBundleTypeExtensions": ["torrent"],
        }],
        "UTImportedTypeDeclarations": [{
            "UTTypeIdentifier": "org.bittorrent.torrent",
            "UTTypeConformsTo": ["public.data"], "UTTypeDescription": "BitTorrent file",
            "UTTypeTagSpecification": {
                "public.filename-extension": ["torrent"], "public.mime-type": "application/x-bittorrent",
            },
        }],
    }
    plist = contents / "Info.plist"
    plist.write_bytes(plistlib.dumps(info))
    run("plutil", "-lint", plist)
    for name in BINS:
        deps = sp.check_output(["otool", "-L", bin_dir / name], text=True).splitlines()[1:]
        if any(not line.strip().startswith(("/usr/lib/", "/System/Library/")) for line in deps):
            raise ValueError(f"Non-system dependency in {name}: {deps}")
    # Ad hoc signatures allow local verification of the app layout. They
    # do not represent a Developer ID or Apple notarization.
    for item in (bin_dir / "rill-bridge", app):
        run("codesign", "--force", "--sign", "-", "--timestamp=none", item)
    run("codesign", "--verify", "--deep", "--strict", "--verbose=2", app)
    return app


def dmg(tmp, app, label):
    staging = tmp / "image"
    staging.mkdir()
    shutil.copytree(app, staging / app.name)
    (staging / "Applications").symlink_to("/Applications", target_is_directory=True)
    dest = tmp / f"Rill-{label}.dmg"
    run("hdiutil", "create", "-quiet", "-fs", "HFS+", "-volname", "Rill",
        "-format", "UDZO", "-srcfolder", staging, dest)
    run("hdiutil", "verify", "-quiet", dest)
    return dest.replace(DIST / dest.name)


def deb(tmp, app, label):
    package_dir = tmp / "deb"
    control = package_dir / "DEBIAN"
    control.mkdir(parents=True)
    shutil.copytree(app, package_dir / "opt/rill")
    icons = package_dir / "usr/share/icons/hicolor/scalable/apps"
    icons.mkdir(parents=True)
    shutil.copyfile(ROOT / "assets/rill.svg", icons / f"{APP_ID}.svg")
    menus = package_dir / "usr/share/applications"
    menus.mkdir(parents=True)
    entry = menus / f"{APP_ID}.desktop"
    entry.write_text(f"""[Desktop Entry]
Version=1.0
Type=Application
Name=Rill
Comment=Manage downloads and BitTorrent transfers
Exec=/opt/rill/Rill %u
Icon={APP_ID}
Terminal=false
Categories=Network;FileTransfer;
MimeType=application/x-bittorrent;x-scheme-handler/magnet;
StartupNotify=true
""", encoding="utf-8")
    run("desktop-file-validate", entry)
    doc = package_dir / "usr/share/doc/rill"
    doc.mkdir(parents=True)
    shutil.copyfile(ROOT / "LICENSE", doc / "copyright")
    # Derive the minimum shared-library versions from this actual pair of binaries.
    metadata = tmp / "debian"
    metadata.mkdir()
    (metadata / "control").write_text("Source: rill\n\nPackage: rill\nArchitecture: amd64\n", "ascii")
    deps = sp.check_output(["dpkg-shlibdeps", "-O", *(app / name for name in BINS)],
                            cwd=tmp, text=True).strip().removeprefix("shlibs:Depends=")
    if "libc6" not in deps or "\n" in deps or "libwebkit2gtk" not in deps:
        raise ValueError(f"Unexpected package dependencies: {deps}")
    size = sum(p.stat().st_size for p in package_dir.rglob("*") if p.is_file())
    (control / "control").write_text(f"""Package: rill
Version: {VERSION}
Architecture: amd64
Section: net
Priority: optional
Maintainer: Rill contributors <Rigsychu@users.noreply.github.com>
Homepage: https://github.com/Rigsychu/Rill
Installed-Size: {(size + 1023) // 1024}
Depends: {deps}, xdg-utils
Recommends: libayatana-appindicator3-1, gstreamer1.0-libav, gstreamer1.0-plugins-good
Suggests: ffmpeg, yt-dlp
Description: Rill download manager
 Manage direct, segmented and BitTorrent transfers in one queue.
 Includes an optional local browser integration.
""", encoding="utf-8")
    dest = tmp / f"Rill-{label}.deb"
    run("dpkg-deb", "--build", "--root-owner-group", package_dir, dest)
    run("dpkg-deb", "--info", dest)
    unpacked = tmp / "installed"
    run("dpkg-deb", "-x", dest, unpacked)
    for name in BINS:
        binary = unpacked / "opt/rill" / name
        if not os.access(binary, os.X_OK) or binary.read_bytes() != (app / name).read_bytes():
            raise ValueError(f"Invalid Debian executable: {name}")
    return dest.replace(DIST / dest.name)


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--skip-build", action="store_true", help="Package the existing release binaries")
    target, label = native_target()
    if not args.parse_args().skip_build:
        build()
    DIST.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=DIST) as folder:
        tmp = Path(folder)
        if sys.platform == "darwin":
            app = mac_app(tmp, target, label)
            installer = dmg(tmp, app, label)
        else:
            app = tmp / "Rill"
            populate(app, app, target, label)
            installer = deb(tmp, app, label)
        archive = package.write_zip(f"Rill-Core-{label}.zip", app.name, package.tree(app))
        for path in (installer, archive):
            print(hashlib.sha256(path.read_bytes()).hexdigest(), path.name, sep="  ", flush=True)


if __name__ == "__main__":
    main()
