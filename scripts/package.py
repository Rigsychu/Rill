"""Build self-contained portable archives from a locked Windows release build."""

from __future__ import annotations
import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
import subprocess
import tempfile
import zipfile

from fetch_media import DEST, RELEASES, check, sha256
from pair_store import PAIR, extension_id

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "dist"
TARGET = "x86_64-pc-windows-msvc"
LICENSE_DIR = ROOT / "assets" / "licenses"
LICENSE_NAMES = ("LICENSE", "LICENCE", "COPYING", "UNLICENSE")

# These releases omit the license from their crate tarballs. The originals are
# from the repository roots at the commits recorded in .cargo_vcs_info.json.
# Match exact releases so a new crate or version cannot inherit an attribution.
LICENSE_FALLBACKS = {
    # OpenByteDev/dlopen2 @ cc80e4a0a90d499b677fdf7743699b4b3a43a989 / LICENSE
    "dlopen2 0.8.2": "dlopen2.txt",
    "dlopen2_derive 0.4.3": "dlopen2.txt",
    # tauri-apps/libappindicator-rs @ d9cfa26a20f9f1f91869d0253acd7d5adeda9999 / LICENSE-MIT
    "libappindicator-sys 0.10.0": "libappindicator.txt",
    # madsmtm/objc2 / LICENSE.md is identical at the locked upstream commits.
    **{key: "objc2.txt" for key in (
        "block2 0.6.2", "dispatch2 0.3.1", "objc2 0.6.5", "objc2-encode 4.1.0",
        "objc2-exception-helper 0.1.1", "objc2-app-kit 0.3.2", "objc2-foundation 0.3.2",
        "objc2-core-foundation 0.3.2", "objc2-core-graphics 0.3.2", "objc2-io-surface 0.3.2",
        "objc2-uniform-type-identifiers 0.3.2", "objc2-web-kit 0.3.2",
    )},
    # rodrimati1992/assert_cfg @ 4799cdc4e5e1a94ef6bdb24d8c5e7a71c72e2601 / LICENSE-ZLIB.md
    "assert_cfg 0.1.0": "assert_cfg.txt",
    "clipboard-win 5.5.1": "clipboard-win.txt",
    # boinkor-net/governor @ 9f3a79dd47dd32acd589c562b8d4fefe99b93372 / LICENSE
    "governor 0.10.4": "governor.txt",
    "webview2-com 0.39.1": "webview2-rs.txt",
    "webview2-com-macros 0.8.1": "webview2-rs.txt",
    "webview2-com-sys 0.39.1": "webview2-rs.txt",
    # ikatson/rqbit @ 4309d38769ef93f6ee4f01a1ab147009a197fa8f / LICENSE
    **{f"{name} 9.1.0": "librqbit.txt" for name in (
        "librqbit", "librqbit-bencode", "librqbit-buffers", "librqbit-clone-to-owned",
        "librqbit-core", "librqbit-dht", "librqbit-lsd", "librqbit-peer-protocol",
        "librqbit-sha1-wrapper", "librqbit-tracker-comms", "librqbit-upnp",
    )},
}


def crate_notices(package, key):
    directory = Path(package["manifest_path"]).parent
    # Include vendored code's notices, but only use crate-relative names in the output.
    files = {f.relative_to(directory).as_posix(): f for f in directory.rglob("*")
             if f.name.upper().startswith(LICENSE_NAMES + ("NOTICE", "COPYRIGHT")) and f.is_file()}
    if declared := package.get("license_file"):
        path = (directory / declared).resolve()
        files[path.relative_to(directory.resolve()).as_posix()] = path
    elif not any(f.parent == directory and f.name.upper().startswith(LICENSE_NAMES) for f in files.values()):
        # A nested license or a copyright notice alone does not cover the crate.
        fallback = LICENSE_FALLBACKS.get(key)
        if not fallback:
            raise ValueError(f"Missing license text for {key}")
        files[fallback] = LICENSE_DIR / fallback
    # The rqbit repositories supply short notices linking to the full terms.
    # https://www.apache.org/licenses/LICENSE-2.0.txt
    if package["name"].startswith("librqbit") and package["license"] == "Apache-2.0":
        files["Apache-2.0.txt"] = LICENSE_DIR / "Apache-2.0.txt"
    for name, path in sorted(files.items()):
        notice = path.read_text("utf-8-sig").strip()
        if not notice:
            raise ValueError(f"Missing license text for {key} ({name})")
        yield name, notice


def rust_notices(target=TARGET, platform="Windows x64", *, http3=False):
    args = ["cargo", "metadata", "--locked", "--offline", "--format-version", "1", "--filter-platform", target]
    if http3:
        args.extend(["--features", "http3"])
    packages = json.loads(subprocess.check_output(args, cwd=ROOT))["packages"]
    groups = defaultdict(list)
    lines = [f"Rill — Rust dependencies for {platform}",
             "Licenses and notices from crates and their upstream projects are grouped by identical text.", ""]
    for p in sorted(packages, key=lambda e: (e["name"], e["version"])):
        if p["source"] is None:
            continue
        crate = p["name"]
        key = f"{crate} {p['version']}"
        source = f"https://crates.io/crates/{crate}/{p['version']}"
        lines.append(f"{key} | {p['license']} | {source}")
        if p["license"] == "MPL-2.0":
            lines.append(f"Unmodified source: https://crates.io/api/v1/crates/{crate}/{p['version']}/download")
        for name, notice in crate_notices(p, key):
            groups[notice].append(f"{key} ({name})")
    for notice, keys in groups.items():
        lines.extend(["", "=" * 72, *keys, "", notice])
    return ("\n".join(lines) + "\n").encode("utf-8")


def tree(root: Path):
    return {p.relative_to(root).as_posix(): p for p in sorted(root.rglob("*"))
            if p.is_file() and not p.is_symlink() and "__pycache__" not in p.parts and p.suffix != ".pyc"}


def directory_files(name: str):
    return {name + "/" + base: src for base, src in tree(ROOT / name).items()}


def write_zip(name, prefix, members):
    # Build and validate a new file before replacing an earlier successful package.
    with tempfile.TemporaryDirectory(dir=DIST) as tmp:
        temp = Path(tmp) / name
        with zipfile.ZipFile(temp, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as archive:
            for relative, data in sorted(members.items()):
                key = prefix + "/" + relative if prefix else relative
                if isinstance(data, bytes):
                    # Generated notices and the key-free manifest don't have
                    # a file mtime. Repacking the same inputs must retain the
                    # full ZIP digest used by the installer.
                    archive.writestr(zipfile.ZipInfo(key), data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=6)
                else:
                    archive.write(data, key)
        with zipfile.ZipFile(temp) as archive:
            invalid = archive.testzip()
            if invalid or len(archive.namelist()) != len(members):
                raise ValueError(f"Incomplete package or bad CRC in {invalid}")
        path = DIST / name
        temp.replace(path)
    print(f"{name}   {path.stat().st_size:,} bytes   {len(members)} files", flush=True)
    return path


def extension_files():
    files = directory_files("extension")
    manifest = json.loads((ROOT/"extension"/"manifest.json").read_text("utf-8"))
    identity = extension_id(manifest["key"])
    if (ROOT/"assets"/"extension-id.txt").read_text("ascii") != identity:
        raise ValueError("Extension key and native allowlist disagree")
    paired = PAIR.read_text("ascii").strip()
    if paired and (not re.fullmatch("[a-p]{32}", paired) or paired == identity):
        raise ValueError("Invalid Web Store pairing")
    required = {f for f in (ROOT/"assets/core-files.txt").read_text("ascii").splitlines()
                if f.startswith("extension/")}
    if set(files) != required:
        raise ValueError("Unexpected or missing extension resource")
    return files


def store_resources(files):
    # The Web Store creates its own public identity. Keep the development key
    # in the bundled directory so unpacked installations retain their settings.
    resources = {name.removeprefix("extension/"): path for name, path in files.items()
                 if name != "extension/README.md"}
    overrides = json.loads(subprocess.check_output(
        ["node", "scripts/build-store.cjs"], cwd=ROOT, timeout=45))
    if not overrides.keys() <= resources.keys() or not {"manifest.json", "popup.html"} <= overrides.keys():
        raise ValueError("Unexpected Store resources")
    resources.update({name: source.encode("utf-8") for name, source in overrides.items()})
    resources["LICENSE"] = ROOT / "LICENSE"
    return resources


def web_store(files):
    return write_zip("Rill-Chrome-Web-Store.zip", "", store_resources(files))


def media_files():
    files = directory_files("media-notices")
    pins = {(filename, checksum) for release in RELEASES for filename, checksum in release.outputs()}
    checksums = (ROOT/"media-notices"/"SHA256SUMS.txt").read_text("utf-8").splitlines()
    listed = {(filename, sha) for sha, filename in (line.split() for line in checksums if line.strip())}
    if pins != listed:
        raise ValueError("The pinned builds and media notices disagree")
    for filename, checksum in pins:
        path = DEST / filename
        check(path, checksum)
        files["media/" + filename] = path
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core-only", action="store_true", help="Skip the optional media helpers.")
    parser.add_argument("--http3", action="store_true", help="Include dependency notices for a build made with --features http3.")
    args = parser.parse_args()
    DIST.mkdir(exist_ok=True)
    core = {f: ROOT / "target/release" / f for f in ("Rill.exe","rill-bridge.exe")}
    extension = extension_files()
    core.update(extension)
    core["THIRD-PARTY-NOTICES.txt"] = rust_notices(http3=args.http3)
    core["README.md"] = ROOT / "docs" / "GUIDE.md"
    core["LICENSE"] = ROOT / "LICENSE"
    if set(core) != set((ROOT/"assets/core-files.txt").read_text("ascii").splitlines()):
        raise ValueError("Core package and the in-app updater disagree on the file list")
    outputs = [write_zip("Rill-Core-Windows-x64.zip","Rill",core)]
    if not args.core_only:
        outputs.append(write_zip("Rill-Windows-x64.zip","Rill",{**core, **media_files()}))
    outputs.append(web_store(extension))
    kit = DIST / "Store-Kit"
    kit.mkdir(exist_ok=True)
    for doc in ("README.md", "privacy.html", "01-Download-button.png", "02-Toolbar.png"):
        (kit / doc).write_bytes((ROOT / "scripts/store" / doc).read_bytes())
    (kit / "icon-128.png").write_bytes(extension["extension/icon128.png"].read_bytes())
    sources = {f: ROOT / f for f in (".gitignore",".gitattributes","LICENSE","CHANGELOG.md","Cargo.toml","Cargo.lock","README.md","build.rs","package.json","package-lock.json")}
    for name in (".github","assets","docs","examples","extension","media-notices","scripts","src","tests","ui"):
        sources.update(directory_files(name))
    outputs.append(write_zip("Rill-Source.zip","Rill-Source",sources))
    (DIST/"SHA256SUMS.txt").write_text("".join(f"{sha256(p)}  {p.name}\n" for p in outputs),"ascii")


if __name__ == "__main__":
    main()
