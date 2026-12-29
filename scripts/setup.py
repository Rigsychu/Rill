"""Build and self-test Rill Setup from the full ZIP, or use --web with Core."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib
import zipfile

from fetch_media import RELEASES

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "dist"
COMPILER = Path(os.environ["WINDIR"]) / "Microsoft.NET/Framework64/v4.0.30319/csc.exe"
FILE = re.compile(r"Rill/(?:(?:media|media-notices|extension)/)?[a-zA-Z0-9_-][a-zA-Z0-9_.-]*(?<!\.)")


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def web_payload(notices):
    """Pin both the original downloads and the exact files Rill accepts."""
    directory = ROOT / "media-notices"
    lines = (directory / "SHA256SUMS.txt").read_text("ascii").splitlines()
    listed = [(name, sha) for sha, name in (line.split() for line in lines if line.strip())]
    outputs = [pair for release in RELEASES for pair in release.outputs()]
    if (len(outputs) != len({name.lower() for name, _ in outputs})
            or sorted(outputs) != sorted(listed)):
        raise ValueError("The media download pins and Rill's embedded hashes disagree.")

    downloads = []
    for release in RELEASES:
        if (not re.fullmatch(r"https://github\.com/[\w.-]+/[\w.-]+/releases/download/[\w.-]+/[\w.-]+", release.url)
                or not re.fullmatch(r"[0-9a-f]{64}", release.sha256)):
            raise ValueError("Unexpected media release URL or SHA-256.")
        members = []
        for member, sha in release.members or ((release.asset, release.sha256),):
            if (not re.fullmatch(r"(?:[\w-][\w.-]*/)*[\w-][\w.-]*\.(?:dll|exe)", member)
                    or not re.fullmatch(r"[0-9a-f]{64}", sha)):
                raise ValueError("Unexpected media member or SHA-256.")
            members.append(f'new MediaFile("{member}", "{sha.upper()}")')
        downloads.append(f'new MediaRelease("{release.url}", "{release.sha256.upper()}", '
                         + ",\n".join(members) + ")")

    names = []
    with zipfile.ZipFile(notices, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(directory.iterdir()):
            name = "Rill/media-notices/" + path.name
            if not FILE.fullmatch(name) or path.suffix not in {".md", ".txt"} or path.is_symlink():
                raise ValueError(f"Unexpected media notice: {path.name}")
            archive.writestr(zipfile.ZipInfo(name), path.read_bytes().decode("utf-8"),
                             compress_type=zipfile.ZIP_DEFLATED)
            names.append(name)
    releases = ",\n".join(downloads)
    return f'''
    internal const string NoticeHash = "{digest(notices).upper()}";
    internal static readonly string[] Notices = {{ {", ".join(map(json.dumps, names))} }};
    internal static readonly MediaRelease[] Releases = {{ {releases} }};'''


def payload(package, notices=None):
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]
    sums = dict(reversed(line.split()) for line in (DIST / "SHA256SUMS.txt").read_text("ascii").splitlines())
    sha = digest(package)
    if sums.get(package.name) != sha or not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Run scripts/package.py with a release version first.")
    with zipfile.ZipFile(package) as archive:
        files = archive.namelist()
        required = {"Rill/Rill.exe", "Rill/rill-bridge.exe", "Rill/extension/manifest.json"}
        if notices is None:
            required.update({"Rill/media/ffmpeg.exe", "Rill/media/yt-dlp.exe"})
        elif any(name.startswith(("Rill/media/", "Rill/media-notices/"))
                 or (name.lower().endswith((".exe", ".dll")) and name not in required) for name in files):
            raise ValueError("Web setup requires a Core ZIP without media binaries.")
        if (len(files) != len({x.lower() for x in files}) or any(not FILE.fullmatch(x) for x in files)
                or not required.issubset(files)):
            raise ValueError("Unexpected Windows package layout.")
        if json.loads(archive.read("Rill/extension/manifest.json"))["version"] != version:
            raise ValueError("Desktop and extension versions differ.")
        for name in ("Rill.exe", "rill-bridge.exe"):
            if archive.read("Rill/" + name) != (ROOT / "target/release" / name).read_bytes():
                raise ValueError("The release executable and ZIP differ.")
    names = ",\n".join(map(json.dumps, files))
    return f'''[assembly: System.Reflection.AssemblyVersion("{version}.0")]
[assembly: System.Reflection.AssemblyFileVersion("{version}.0")]
[assembly: System.Reflection.AssemblyProduct("Rill Setup")]
[assembly: System.Reflection.AssemblyTitle("Install Rill")]
internal static class Payload {{
    internal const string Hash = "{sha.upper()}";
    internal const string Version = "{version}";
    internal static readonly string[] Files = new string[] {{ {names} }};{web_payload(notices) if notices else ""}
}}'''


def build(stage, web, *options):
    package = DIST / ("Rill-Core-Windows-x64.zip" if web else "Rill-Windows-x64.zip")
    exe = stage / ("Rill-Setup-Web.exe" if web else "Rill-Setup.exe")
    code = stage / "Payload.cs"
    notices = stage / "MediaNotices.zip" if web else None
    code.write_text(payload(package, notices), "ascii")
    extra = ["/define:WEB", f"/resource:{notices},MediaNotices.zip", str(ROOT / "scripts/RillMedia.cs")] if web else []
    subprocess.run([
        str(COMPILER), "/nologo", "/target:winexe", "/platform:x64", "/highentropyva+",
        "/optimize+", "/debug-", "/codepage:65001", "/r:System.IO.Compression.dll",
        "/r:System.Windows.Forms.dll", "/r:System.Drawing.dll", "/r:Microsoft.CSharp.dll",
        f"/win32icon:{ROOT / 'assets/rill.ico'}", f"/win32manifest:{ROOT / 'assets/rill.manifest'}",
        f"/resource:{package},Rill.zip", f"/out:{exe}", str(ROOT / "scripts/RillSetup.cs"), str(code),
        *extra, *options,
    ], cwd=ROOT, timeout=120, check=True)
    return exe


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--web", action="store_true", help="Embed Core and offer optional verified media downloads.")
    web = parser.parse_args().web
    with tempfile.TemporaryDirectory(dir=DIST) as tmp:
        exe = build(Path(tmp), web)
        trial = subprocess.run([exe, "--verify"], capture_output=True, timeout=120,
                               creationflags=subprocess.CREATE_NO_WINDOW)
        if trial.returncode:
            raise RuntimeError(trial.stderr.decode(errors="replace") or "Setup self-test failed.")
        sha = digest(exe)
        checksum = exe.with_suffix(".sha256")
        checksum.write_text(f"{sha}  {exe.name}\n", "ascii")
        exe.replace(DIST / exe.name)
        checksum.replace(DIST / checksum.name)
        print(f"{exe.name}   {(DIST / exe.name).stat().st_size:,} bytes   verified install and collision refusal")


if __name__ == "__main__":
    main()
