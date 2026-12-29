"""Fetch Rill's pinned Windows x64 media helpers. Requires only Python 3.9+.

Run without options to populate .tools/media, or use --verify for an offline
check. No helper is executed. See media-notices/README.md for provenance.
"""

import argparse
import hashlib
import http.client
import shutil
import sys
import tempfile
import urllib.request
import zipfile
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Optional


DEST = Path(__file__).resolve().parents[1] / ".tools" / "media"
BLOCK = 1024 * 1024


@dataclass(frozen=True)
class Release:
    repo: str
    tag: str
    asset: str
    sha256: str  # Published checksum of the entire download, before extraction.
    members: tuple[tuple[str, str], ...] = ()  # ZIP member and extracted SHA-256.

    @property
    def url(self) -> str:
        return f"https://github.com/{self.repo}/releases/download/{self.tag}/{self.asset}"

    def outputs(self) -> Iterator[tuple[str, str]]:
        for member, digest in self.members or ((self.asset, self.sha256),):
            yield Path(member).name, digest


FFMPEG = "ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1"
RELEASES = (
    # SHA2-256SUMS. This standalone build includes yt-dlp-ejs 0.9.0.
    Release(
        "yt-dlp/yt-dlp", "2026.12.12", "yt-dlp.exe",
        "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6",
    ),
    # deno-x86_64-pc-windows-msvc.zip.sha256sum
    Release(
        "denoland/deno", "v2.9.10", "deno-x86_64-pc-windows-msvc.zip",
        "a450f28de01bcad49005eb4a1963883e871c19a0a1f642292882e5d079f3482d",
        (("deno.exe", "428008ea031e5de664a50d321e1f628bde45d6d40d333e861868b1af412340b2"),),
    ),
    # checksums.sha256. Shared LGPL release branch, retained month-end build.
    # Install the DLLs before switching either static executable to the shared build.
    Release(
        "FFmpeg-Builds/FFmpeg-Builds", "autobuild-2026-11-30-12-45", f"{FFMPEG}.zip",
        "6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7",
        (
            (f"{FFMPEG}/bin/avcodec-63.dll", "5d63eaf7bf12296f446f312941913a77ca8b8d70e306a2fdeeddac1a44d9c901"),
            (f"{FFMPEG}/bin/avdevice-63.dll", "4fe17f51949dbde9fc08e3d8c695e0fa3429c260241e3aae51a16d2295ac4390"),
            (f"{FFMPEG}/bin/avfilter-12.dll", "28b43e91112e5b1ecbb158cdcefa680b29f349686dad907ff1b94ee8b870d854"),
            (f"{FFMPEG}/bin/avformat-63.dll", "f77d4dd6336ff681dc06dc59fb2614ab509b74ad7868fccd7d29f04c1fbd28c9"),
            (f"{FFMPEG}/bin/avutil-61.dll", "fba5a5e5ece08519a1b6709e91684752a42d360fcca48c0d32b232a65c7d6622"),
            (f"{FFMPEG}/bin/swresample-7.dll", "58e17294bf566bb83948688b8209432c0a6f1c6a79d11cf51c11f7b648872159"),
            (f"{FFMPEG}/bin/swscale-10.dll", "061ea3bb6bdcb01349e38f4040a9539585102bc629d76f480bf4989e8658fa27"),
            (f"{FFMPEG}/bin/ffmpeg.exe", "dad2a1d12c583d300302b7ae800b18c862272023e1e8e1530df9e9ed02191a44"),
            (f"{FFMPEG}/bin/ffprobe.exe", "5197b2ea04338057856e05115f3a2a4f50d598bc860beb488baef559bc4f224e"),
        ),
    ),
)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(BLOCK), b""):
            digest.update(block)
    return digest.hexdigest()


def check(path: Path, expected: str) -> None:
    actual = sha256(path)
    if actual != expected:
        raise ValueError(f"SHA-256 mismatch for {path.name}: expected {expected}, got {actual}")


def stage(release: Release, work: Path, source: Optional[Path]) -> None:
    asset = work / release.asset
    if source is None:
        print(f"Downloading {release.url}", flush=True)
        with urllib.request.urlopen(release.url, timeout=90) as response, asset.open("xb") as out:
            shutil.copyfileobj(response, out, BLOCK)
    else:
        shutil.copyfile(source / release.asset, asset)
    check(asset, release.sha256)
    if release.members:
        with zipfile.ZipFile(asset) as archive:
            for member, digest in release.members:
                target = work / Path(member).name
                with archive.open(member) as src, target.open("xb") as out:
                    shutil.copyfileobj(src, out, BLOCK)
                check(target, digest)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--verify", action="store_true", help="only check installed hashes, offline")
    mode.add_argument("--from-dir", type=Path, help="use original release assets in this directory, offline")
    args = parser.parse_args()
    if args.verify:
        for release in RELEASES:
            for name, digest in release.outputs():
                check(DEST / name, digest)
                print(f"{digest}  {name}")
        return

    DEST.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=DEST, prefix=".fetch-") as tmp:
        work = Path(tmp)
        pending = []
        for release in RELEASES:
            missing = [
                name for name, digest in release.outputs()
                if not (DEST / name).is_file() or sha256(DEST / name) != digest
            ]
            if missing:
                stage(release, work, args.from_dir)
                pending.extend(missing)
        # A failed download or hash check leaves the installed set untouched.
        for name in pending:
            (work / name).replace(DEST / name)
    print(f"Verified Windows x64 media helpers and DLLs in {DEST} ({len(pending)} installed)")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, zipfile.BadZipFile, http.client.HTTPException) as exc:
        sys.exit(f"fetch_media: {exc}")
