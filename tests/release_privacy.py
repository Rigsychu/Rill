"""Fail if release executables or archives contain build-machine paths or debug records.

    python tests/release_privacy.py                    # release executables in target,
                                                       # or in CARGO_TARGET_DIR if set
    python tests/release_privacy.py --target-dir DIR   # DIR/release executables
    python tests/release_privacy.py dist/*.zip         # files, folders or .zip archives

Run it on the machine that made the build. Values taken from that machine (user
profile, user name, checkout, Cargo home, Rust toolchain, temp and target
folders) must not occur in any checked file. Rill.exe and rill-bridge.exe must
also be free of any user-profile, default Cargo or rustup path, registry source
path that scripts/release.ps1 did not rename, absolute PDB path and PDB
reference. They must keep what users and Windows rely on: version resource,
application manifest, memory protections, panic locations and the safety marking
for downloads.
"""

from __future__ import annotations

import argparse
import glob
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
EXECUTABLES = ("Rill.exe", "rill-bridge.exe")
IMAGES = (*EXECUTABLES, "Rill-Setup.exe", "Rill-Setup-Web.exe")
# Account names that identify nobody and occur in ordinary text.
COMMON_NAMES = {"user", "users", "admin", "administrator", "runner", "runneradmin", "build",
                "builder", "root", "default", "public", "guest", "owner", "test", "dev", "rill"}
# Rust stores string literals back to back, so a path can directly follow other text
# such as "https://". The rules therefore avoid judging a path by what precedes it.
# scripts/release.ps1 renames the Cargo home to /cargo, the only registry prefix allowed.
BUILD_PATHS = {
    "Windows user profile": r"[A-Za-z]:[\\/]+Users[\\/]+[^\\/\s]",
    "Unix home folder": r"(?<![\w.])/(?:home|Users)/[\w.-]+/",
    "default Cargo or rustup folder": r"[\\/]\.(?:cargo[\\/]+(?:registry|git)|rustup[\\/]+toolchains)[\\/]",
    "Cargo registry path outside /cargo": r"(?<!/cargo[\\/])registry[\\/]+src[\\/]+index\.crates\.io-",
    "absolute PDB path": r"[A-Za-z]:[\\/][^\s\"<>|*?:]*\.pdb\b",
}
# Label, pattern and the executables that must contain it.
KEPT = (
    ("version resource", re.escape("FileDescription".encode("utf-16-le")), IMAGES),
    ("application manifest", rb"requestedExecutionLevel", IMAGES),
    ("panic locations", rb"[\\/][a-z0-9_]+\.rs", EXECUTABLES),
    ("safety marking for downloads", rb"ZoneId=3", ("Rill.exe",)),
)
# Each text encoding with the byte that follows an ASCII character in it.
ENCODINGS = (("utf-8", b""), ("utf-16-le", rb"\x00"))


def folder_patterns(folder: str) -> list[re.Pattern[bytes]]:
    """A folder path with either slash, repeated separators and any letter case."""
    parts = [part for part in re.split(r"[\\/]+", folder) if part]
    return [re.compile((rb"(?:[\\/]" + nul + rb")+").join(re.escape(part.encode(encoding)) for part in parts), re.I)
            for encoding, nul in ENCODINGS]


def name_patterns(name: str, as_folder: bool) -> list[re.Pattern[bytes]]:
    """A name as a folder in a path, or as a whole word anywhere."""
    patterns = []
    for encoding, nul in ENCODINGS:
        before = rb"[\\/]" + nul if as_folder else rb"(?<![A-Za-z0-9]" + nul + rb")"
        after = rb"(?![A-Za-z0-9]" + nul + rb")"
        patterns.append(re.compile(before + re.escape(name.encode(encoding)) + after, re.I))
    return patterns


def local_rules(target: Path) -> list[tuple[str, list[re.Pattern[bytes]], bool]]:
    """Label, patterns and "executables only" for each private value of this machine."""
    home = Path.home()
    folders = {
        "user profile": home,
        "checkout": ROOT,
        "Cargo home": os.environ.get("CARGO_HOME") or home / ".cargo",
        "rustup home": os.environ.get("RUSTUP_HOME") or home / ".rustup",
        "temp folder": tempfile.gettempdir(),
        "target folder": target,
    }
    if rustc := shutil.which("rustc"):
        try:
            folders["Rust toolchain"] = subprocess.run(
                [rustc, "--print", "sysroot"], capture_output=True, text=True, timeout=30, check=True
            ).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            pass
    rules = []
    for label, folder in folders.items():
        text = str(folder).rstrip("\\/")
        if len(text) >= 5:  # A bare drive is not a private location.
            rules.append((label, folder_patterns(text), False))
    name = (os.environ.get("USERNAME") or home.name).strip()
    if len(name) >= 3 and name.lower() not in COMMON_NAMES:
        rules.append(("user name", name_patterns(name, True), False))
        if len(name) >= 5:  # A longer name is also unlikely to be an ordinary word.
            rules.append(("user name", name_patterns(name, False), True))
    return rules


def strings(blob: bytes):
    """Printable runs, as a normal strings tool would list them."""
    for match in re.finditer(rb"[\x20-\x7e]{6,}", blob):
        yield match.group().decode("ascii")
    for match in re.finditer(rb"(?:[\x20-\x7e]\x00){6,}", blob):
        yield match.group().decode("utf-16-le")


def excerpt(blob: bytes, start: int, end: int) -> str:
    """The printable text around a match, shortened for a report."""
    wide = blob[start + 1:start + 2] == b"\0"
    step, keep = (2, rb"[\x20-\x7e]\x00") if wide else (1, rb"[\x20-\x7e]")
    left = start
    while left - step >= max(0, start - 40 * step) and re.fullmatch(keep, blob[left - step:left]):
        left -= step
    right = end
    while right + step <= min(len(blob), end + 90 * step) and re.fullmatch(keep, blob[right:right + step]):
        right += step
    return blob[left:right].decode("utf-16-le" if wide else "ascii", "replace")


def image_problems(blob: bytes) -> list[str]:
    """PDB references, debug sections and missing memory protections of a PE image."""
    found = []
    try:
        pe = struct.unpack_from("<I", blob, 0x3C)[0]
        if blob[:2] != b"MZ" or blob[pe:pe + 4] != b"PE\0\0":
            return ["not a Windows executable"]
        sections, = struct.unpack_from("<H", blob, pe + 6)
        optional_size, = struct.unpack_from("<H", blob, pe + 20)
        optional = pe + 24
        wide = struct.unpack_from("<H", blob, optional)[0] == 0x20B  # 64-bit
        flags, = struct.unpack_from("<H", blob, optional + 70)
        wanted = 0x0160 if wide else 0x0140  # High-entropy ASLR (64-bit), ASLR, DEP
        if flags & wanted != wanted:
            found.append(f"missing memory protection flags (has {flags:#06x}, needs {wanted:#06x})")
        directories = optional + (112 if wide else 96)
        layout = []
        for index in range(sections):
            name, size, address, raw_size, raw = struct.unpack_from("<8sIIII", blob, optional + optional_size + 40 * index)
            layout.append((address, max(size, raw_size), raw))
            name = name.rstrip(b"\0").decode("latin-1")
            if name.startswith((".debug", ".zdebug", "/")):
                found.append("debug section " + name)
        if struct.unpack_from("<I", blob, directories - 4)[0] > 6:
            address, size = struct.unpack_from("<II", blob, directories + 8 * 6)
            start = next((raw + address - base for base, span, raw in layout if base <= address < base + span), None)
            for entry in range(start or 0, (start or 0) + (size if start else 0), 28):
                kind, length, _, data = struct.unpack_from("<IIII", blob, entry + 12)
                if kind == 2:  # CodeView, the link from an executable to its PDB
                    record = blob[data:data + length]
                    path = record[24:] if record[:4] == b"RSDS" else record[16:]
                    found.append("PDB reference " + path.split(b"\0")[0].decode("utf-8", "replace"))
    except struct.error:
        found.append("damaged Windows executable")
    return found


def inspect(name: str, blob: bytes, rules) -> list[str]:
    """Problems in one file. Build-path and image rules apply to the Rill executables."""
    executable = Path(name).name in IMAGES
    problems = []
    hits = sorted((match.start(), match.end(), label) for label, patterns, narrow in rules if executable or not narrow
                  for pattern in patterns for match in pattern.finditer(blob))
    if hits:
        # Nested values such as the checkout inside the user profile count once.
        spans, labels = [], []
        for start, end, label in hits:
            if spans and start < spans[-1][1]:
                spans[-1][1] = max(spans[-1][1], end)
            else:
                spans.append([start, end])
            if label not in labels:
                labels.append(label)
        problems.append(f"{len(spans)} local values ({', '.join(labels)}), such as: {excerpt(blob, *spans[0])}")
    if executable:
        counts, example = {}, ""
        for text in strings(blob):
            for label, pattern in BUILD_PATHS.items():
                if matches := list(re.finditer(pattern, text)):
                    counts[label] = counts.get(label, 0) + len(matches)
                    example = example or text[max(0, matches[0].start() - 20):matches[0].end() + 90]
        if counts:
            listed = ", ".join(f"{label} x{count}" for label, count in counts.items())
            problems.append(f"build paths ({listed}), such as: {example}")
        problems += image_problems(blob)
        problems += [f"missing {label}" for label, pattern, names in KEPT
                     if Path(name).name in names and not re.search(pattern, blob)]
    return problems


def inputs(paths: list[Path]):
    """Yield a display name and the bytes of every file, folder entry or archive member."""
    for path in paths:
        if path.is_dir():
            yield from inputs(sorted(p for p in path.rglob("*") if p.is_file()))
        elif path.suffix.lower() == ".zip":
            with zipfile.ZipFile(path) as archive:
                for member in archive.infolist():
                    if not member.is_dir():
                        yield f"{path.name}!{member.filename}", archive.read(member)
        else:
            yield str(path), path.read_bytes()


def self_check(rules):
    """A scanner that cannot see a planted value would pass every build."""
    home = str(Path.home())
    for sample in (home + "\\x", home.replace("\\", "/") + "/x"):
        for encoding, _ in ENCODINGS:
            assert inspect("sample", b"lib.rs" + sample.encode(encoding), rules), "A local value was not detected"
    planted = "src\\lib.rsC:\\Users\\someone\\.cargo\\registry\\src\\index.crates.io-1\\a\\src\\lib.rs D:\\b\\a.pdb"
    renamed = "rill://localhost//cargo\\registry\\src\\index.crates.io-1\\a\\src\\lib.rs~\\b\\src\\lib.rs"
    for encoding, _ in ENCODINGS:
        report = inspect("Rill.exe", planted.encode(encoding), [])[0]
        missed = [label for label in BUILD_PATHS if label not in report and label != "Unix home folder"]
        assert not missed, f"Not detected: {missed}"
        clean = inspect("Rill.exe", renamed.encode(encoding), [])
        assert not any(problem.startswith("build paths") for problem in clean), clean


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="*", help="Files, folders or .zip archives to check. Wildcards are expanded.")
    parser.add_argument("--target-dir", type=Path, default=os.environ.get("CARGO_TARGET_DIR") or "target",
                        help="Cargo target directory. A relative path starts at the checkout.")
    args = parser.parse_args()
    target = (ROOT / args.target_dir).resolve()
    paths = [Path(found) for item in args.paths for found in (sorted(glob.glob(item)) or [item])]
    paths = paths or [target / "release" / exe for exe in EXECUTABLES]
    missing = [str(p) for p in paths if not p.exists()]
    if missing:
        print("Not found: " + ", ".join(missing), file=sys.stderr)
        return 2
    rules = local_rules(target)
    self_check(rules)
    failed = checked = 0
    for name, blob in inputs(paths):
        checked += 1
        problems = inspect(name, blob, rules)
        if problems:
            failed += 1
            print(f"LEAK {name} ({len(blob):,} bytes)")
            for problem in problems:
                print("     " + problem[:300])
        elif Path(name).name in IMAGES:
            print(f"OK   {name} ({len(blob):,} bytes)")
    labels = list(dict.fromkeys(label for label, _, _ in rules))
    print(f"{checked} files checked, {failed} with problems. Local values: {', '.join(labels)}.")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
