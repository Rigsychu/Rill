"""Native New download checks using only loopback peers, a ZIP and direct files.

Run python -B tests/desktop_selection.py with the debug desktop and example driver built.
"""
from contextlib import ExitStack
from hashlib import sha256
import json
import os
import shutil
from unittest.mock import patch
from zipfile import ZIP_DEFLATED, ZIP_STORED

from desktop_add import check_layout, start
from desktop_driver import ROOT, app
from desktop_priority import disposable_folder
from fixture import fixture, payload
from playwright.sync_api import expect
from torrent_fixture import torrent_fixture
from zip_selection import ZipSelection


def run():
    with ExitStack() as stack:
        stack.enter_context(patch.dict(os.environ, RILL_TORRENT_NO_DHT="1", NO_PROXY="*"))
        workspace = stack.enter_context(disposable_folder())
        exe = shutil.copyfile(ROOT / "target/debug/Rill.exe", workspace / "Rill.exe")
        profile, root, docs = workspace / "state", workspace / "Downloads", workspace / "Documents"
        for folder in (root, profile, docs):
            folder.mkdir()
        settings = {"folder": str(root), "rules": [
            {"category": "documents", "host": "", "folder": str(docs), "enabled": True},
        ]}
        (profile / "queue.json").write_text(json.dumps({"jobs": [], "settings": settings}), "utf8")

        archive = ZipSelection()
        stack.callback(archive.doCleanups)
        archive.setUp()
        chosen = b"Rill download selection" * 480
        archive.files([
            ("skip/ignored.bin", payload(172889), ZIP_STORED),
            ("docs/file.txt", chosen, ZIP_DEFLATED),
            ("../escape.txt", b"bad", ZIP_STORED),
        ])
        swarm = stack.enter_context(torrent_fixture(multi=True, size=1123123, delay=.003))
        origin = stack.enter_context(fixture())
        with app(profile, exe=exe) as (page, errors):
            loc = page.locator
            page.set_viewport_size({"width": 820, "height": 560})

            def submit():
                check_layout(page)
                loc("#accept").click()
                expect(loc("#dialog")).to_be_hidden(timeout=12000)

            start(page, swarm.magnet)
            expect(loc("#use-rules")).to_be_checked()
            assert not swarm.announces
            loc("#choose-files").click()
            expect(loc("#picker-item-1")).to_be_visible(timeout=20000)
            assert swarm.metadata_requests and not swarm.requests and not swarm.uploaded
            loc("#picker-item-0").uncheck()
            submit()
            expect(loc(".item[data-status=completed]")).to_have_count(1, timeout=26000)
            omitted, selected = swarm.files
            assert not (root / omitted).exists()
            assert (root / selected).read_bytes() == swarm.files[selected]

            start(page, archive.url)
            assert not archive.requests
            loc("#choose-files").click()
            expect(loc("#picker-item-1")).to_be_visible(timeout=11000)
            expect(loc(".picker-row")).to_have_count(2)
            loc("#picker-item-1").check()
            submit()
            expect(loc(".item[data-status=completed]")).to_have_count(2, timeout=18000)
            assert (docs / "file.txt").read_bytes() == chosen
            assert not (root / "file.txt").exists() and not (root / "ignored.bin").exists()

            size = 327719
            mirror = origin.base_url + f"/file/copy.pdf?size={size}"
            start(page, origin.base_url + f"/file/test.pdf?size={size}")
            loc("#extra").click()
            loc("#mirrors").fill(mirror)
            loc("#checksum").fill(sha256(payload(size)).hexdigest())
            loc("#use-rules").uncheck()
            loc("#start").select_option("paused")
            submit()
            expect(loc(".item[data-status=paused]")).to_have_count(1)
            assert not errors, errors

        # Check persisted values through the same interface a user sees.
        with app(profile, exe=exe) as (page, errors):
            loc = page.locator
            row = loc(".item[data-status=paused]")
            expect(row).to_have_count(1)
            row.locator(".file").dblclick()
            expect(loc("#dialog")).to_contain_text(str(root))
            page.keyboard.press("Escape")
            row.locator(".more").click()
            page.get_by_role("menuitem", name="Add a copy").click()
            expect(loc("#mirrors")).to_have_value(mirror)
            page.keyboard.press("Escape")
            row.locator(".main-action").click()
            expect(loc(".item[data-status=completed]")).to_have_count(3, timeout=16000)
            assert (root / "test.pdf").read_bytes() == payload(size)
            assert not (docs / "test.pdf").exists()
            assert not errors, errors
    print("Native magnet and ZIP selections, automatic folders, mirrors and manual override passed.")


if __name__ == "__main__":
    run()
