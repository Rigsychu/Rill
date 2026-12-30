"""Offline source archive check. Run python -B tests/release_source.py after packaging."""

import base64
from collections import Counter
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
from zipfile import ZipFile

from release_privacy import inspect, local_rules

ROOT = Path(__file__).resolve().parents[1]
FILES = ".gitignore .gitattributes LICENSE CHANGELOG.md Cargo.toml Cargo.lock README.md build.rs package.json package-lock.json"
TREES = ".github assets docs examples extension media-notices scripts src tests ui"
EXCLUDE = {".git", ".tools", ".qa", ".cache", ".pytest_cache", "__pycache__", "node_modules", "target"}


def sources():
    files = [ROOT / name for name in FILES.split()]
    for tree in TREES.split():
        files.extend(path for path in (ROOT / tree).rglob("*") if path.is_file())
    return {
        "Rill-Source/" + path.relative_to(ROOT).as_posix(): path
        for path in files
        if not path.is_symlink()
        and not EXCLUDE.intersection(path.relative_to(ROOT).parts)
        and path.suffix.lower() not in {".pyc", ".exe", ".dll", ".pdb", ".map"}
    }


def unpack(archive, folder):
    expected = sources()
    rules = local_rules(ROOT / "target")
    with ZipFile(archive) as package:
        names = Counter(package.namelist())
        if duplicates := [name for name, count in names.items() if count != 1]:
            raise ValueError(f"Duplicate archive paths: {duplicates}")
        if differences := names.keys() ^ expected.keys():
            raise ValueError(f"Missing or extra paths: {sorted(differences)}")
        for member in package.infolist():
            source = expected[member.filename]
            if stat.S_ISLNK(member.external_attr >> 16) or member.file_size != source.stat().st_size:
                raise ValueError(f"Unexpected link or size: {member.filename}")
            data = package.read(member)
            if data != source.read_bytes() or inspect(member.filename, data, rules):
                raise ValueError(f"Content mismatch or local build path: {member.filename}")
            # Build paths from the exact local allowlist, never from ZIP path syntax.
            target = folder / "Rill-Source" / source.relative_to(ROOT)
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("xb") as output:
                output.write(data)
    print(f"Verified {len(names)} source files byte for byte.", flush=True)
    return folder / "Rill-Source"


def stage_cache(src, cache):
    """Copy only locked package blobs. npm can write logs and cache data inside the test."""
    default = Path(os.environ["LOCALAPPDATA"]) / "npm-cache" if os.name == "nt" else Path.home() / ".npm"
    original = Path(os.environ.get("npm_config_cache", default))
    lock = json.loads((src / "package-lock.json").read_bytes())
    for name, package in lock["packages"].items():
        if not name:
            continue
        algorithm, integrity = package["integrity"].split("-", 1)
        if algorithm != "sha512":
            raise ValueError(f"Expected a SHA-512 integrity entry for {name}")
        key = base64.b64decode(integrity, validate=True).hex()
        blob = Path("_cacache/content-v2/sha512") / key[:2] / key[2:4] / key[4:]
        if not (original / blob).is_file():
            return False
        (cache / blob).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(original / blob, cache / blob)
    return True


def verify(archive=ROOT / "dist/Rill-Source.zip"):
    qa = ROOT / ".qa"
    qa.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=qa, prefix="source-") as tmp:
        folder = Path(tmp)
        src = unpack(archive, folder)
        env = {k: v for k, v in os.environ.items() if not k.lower().startswith("npm_config_")}
        env.update(TEMP=tmp, TMP=tmp, TMPDIR=tmp, CARGO_HOME=str(folder / "cargo"),
                   CARGO_TARGET_DIR=str(folder / "target"))
        metadata = subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--offline", "--no-deps"],
            cwd=src, env=env, timeout=30,
        )
        assert Path(json.loads(metadata)["workspace_root"]).resolve() == src
        print("Offline Cargo metadata OK.", flush=True)

        node = shutil.which("node")
        npm = shutil.which("npm.cmd" if os.name == "nt" else "npm")
        cache = folder / "npm-cache"
        if not node or not npm or not stage_cache(src, cache):
            print("SKIP: Node, npm and a populated offline npm cache are required for UI checks.")
            return
        env.update(npm_config_cache=str(cache), npm_config_userconfig=str(folder / "npmrc"),
                   npm_config_update_notifier="false", NODE_PATH="", NODE_OPTIONS="")
        subprocess.run(
            [npm, "--offline", "ci", "--ignore-scripts", "--no-audit", "--no-fund", "--include=dev"],
            cwd=src, env=env, check=True, timeout=60,
        )
        assert (src / "node_modules/terser/package.json").is_file()
        # Mirror the relative paths expected by the existing tests. Only the
        # minified files exist in the mirror, so the originals cannot mask failures.
        mirror = folder / "minified"
        subprocess.run([node, "scripts/minify-ui.cjs", mirror / "ui"], cwd=src, env=env, check=True, timeout=30)
        assert {p.name for p in (mirror / "ui").iterdir()} == {p.name for p in (src / "ui").glob("*.js")} | {"themes.js"}
        (mirror / "extension").mkdir()
        (mirror / "ui/themes.js").rename(mirror / "extension/themes.js")
        # Check minified themes against the shipped CSS and the colors the
        # native window uses before the WebView starts.
        shutil.copyfile(src / "ui/app.css", mirror / "ui/app.css")
        (mirror / "src").mkdir()
        shutil.copyfile(src / "src/model.rs", mirror / "src/model.rs")
        (mirror / "tests").mkdir()
        tests = ["tests/ui-filter.cjs", "tests/ui-format.cjs", "tests/ui-files.cjs", "tests/themes.cjs"]
        for test in tests:
            shutil.copyfile(src / test, mirror / test)
        subprocess.run([node, "--test", *tests], cwd=mirror, env=env, check=True, timeout=30)


if __name__ == "__main__":
    verify()
