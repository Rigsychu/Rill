"""Smoke-test Core and web setup in a temporary directory. --online fetches ~150 MB."""
import argparse
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import setup
from fetch_media import RELEASES


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--online", action="store_true", help="Also check the pinned upstream releases.")
    online = parser.parse_args().online
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp)
        exe = setup.build(stage, True, "/main:WebSetupSmoke", str(ROOT / "tests/WebSetupSmoke.cs"))
        args = [exe, stage / "install"]
        if online:
            args.append("--online")
        trial = subprocess.run(args, capture_output=True, timeout=1900 if online else 120,
                               creationflags=subprocess.CREATE_NO_WINDOW)
        if trial.returncode:
            raise RuntimeError(trial.stderr.decode(errors="replace") or "Web setup test failed.")
        target = stage / "install/Rill"
        assert (stage / "install/Rill.lnk").is_file()
        with zipfile.ZipFile(setup.DIST / "Rill-Core-Windows-x64.zip") as archive:
            expected = {name.removeprefix("Rill/") for name in archive.namelist()}
            for name in archive.namelist():
                assert (stage / "install" / name).read_bytes() == archive.read(name)
        if online:
            for release in RELEASES:
                for name, digest in release.outputs():
                    assert setup.digest(target / "media" / name) == digest
                    expected.add("media/" + name)
            for path in (ROOT / "media-notices").iterdir():
                assert path.read_bytes() == (target / "media-notices" / path.name).read_bytes()
                expected.add("media-notices/" + path.name)
        assert expected == {p.relative_to(target).as_posix() for p in target.rglob("*") if p.is_file()}
        print("Web setup passed cancellation, hash rejection, ZIP selection and",
              "upstream media installation." if online else "offline Core installation.")


if __name__ == "__main__":
    main()
