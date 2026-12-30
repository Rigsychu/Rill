"""Test .torrent confirmation, metadata tickets and magnet UI with only loopback peers."""
import base64
import json
import os
from pathlib import Path
import tempfile
from unittest.mock import patch

from desktop_driver import ROOT, app, screenshot
from desktop_add import paste_into
from package_smoke import request
from torrent_fixture import torrent_fixture
from playwright.sync_api import expect


def run():
    with patch.dict(os.environ, RILL_TORRENT_NO_DHT="1", NO_PROXY="*"), \
            tempfile.TemporaryDirectory(dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp, \
            torrent_fixture(multi=True, delay=0.006) as swarm:
        folder = Path(tmp)
        dest = folder / "Downloads"
        dest.mkdir()
        state = folder / "state"
        state.mkdir()
        (state / "queue.json").write_text(json.dumps({"jobs": [], "settings": {"folder": str(dest)}}))
        source = swarm.write_torrent(folder)
        with app(state, str(source)) as (page, errors):
            loc = page.locator
            expect(loc("#torrent-name")).to_have_text(swarm.name)
            expect(loc("#torrent-share")).not_to_be_checked()
            expect(loc("#torrent-size")).to_contain_text(f"{len(swarm.files)} files")
            expect(loc("#torrent-options")).to_contain_text("IP address")
            expect(loc("#hash-block")).to_be_hidden()
            expect(loc("#custom-name")).to_be_hidden()
            screenshot(page, "torrent-file")
            assert not swarm.announces and not swarm.requests
            # Selection retains the inspected bytes. A later change to the
            # original path must not alter which torrent starts.
            source.unlink()
            loc("#start").select_option("paused")
            loc("#accept").click()
            expect(loc(".item")).to_have_attribute("data-status", "paused")
            expect(loc(".host")).to_have_text("BitTorrent")
            assert not swarm.announces and not swarm.requests
            assert not errors, errors
        with app(state) as (page, errors):
            loc = page.locator
            paused = loc(".item[data-status=paused]")
            expect(paused).to_have_count(1)
            paused.locator(".main-action").click()
            expect(loc(".item")).to_have_attribute("data-status", "completed", timeout=22000)
            swarm.assert_files(dest)
            assert swarm.metadata_requests == 0
            expect(loc(".main-action")).to_have_attribute("title", "Show folder")
            loc(".file").click()
            loc("#inspect-details").click()
            expect(loc("#dialog")).to_contain_text(swarm.info_hash)
            expect(loc("#verify")).to_be_hidden()
            expect(loc("#copy-link")).to_have_count(0)
            screenshot(page, "torrent-detail")
            page.keyboard.press("Escape")
            loc("#settings").click()
            loc("#torrent-upload").check()
            loc("#torrent-cap").fill("8")
            loc("#accept").click()
            expect(loc("#dialog-error")).to_contain_text("16")
            loc("#torrent-cap").fill("128")
            loc("#accept").click()
            expect(loc("#dialog")).to_be_hidden()
            loc("#settings").click()
            expect(loc("#torrent-upload")).to_be_checked()
            expect(loc("#torrent-cap")).to_have_value("128")
            loc("#torrent-upload").uncheck()
            loc("#accept").click()
            expect(loc("#dialog")).to_be_hidden()
            loc("#new").click()
            loc("#urls").fill(swarm.magnet)
            expect(loc("#torrent-options")).to_be_visible()
            expect(loc("#torrent-share")).not_to_be_checked()
            screenshot(page, "torrent-magnet")
            loc("#urls").fill("magnet:?xt=urn:btih:incomplete")
            loc("#accept").click()
            expect(loc("#dialog-error")).to_contain_text("v1")
            loc("#cancel").click()
            assert not errors, errors

    with patch.dict(os.environ, RILL_TORRENT_NO_DHT="1", NO_PROXY="*"), \
            tempfile.TemporaryDirectory(dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp, \
            torrent_fixture(size=524397, delay=0.003) as swarm:
        root = Path(tmp)
        dest = root / "Downloads"
        with app(root / "state") as (page, errors):
            loc = page.locator
            # Use the native bridge with this isolated queue, including the
            # same confirmation message sent by the Chrome context menu.
            bridge = ROOT / "target/debug/rill-bridge.exe"
            reply = request(bridge, root / "state", {"action": "add", "url": swarm.magnet})
            assert reply == {"ok": True}, reply
            expect(loc("#torrent-options")).to_be_visible()
            expect(loc("#urls")).to_have_value(swarm.magnet)
            expect(loc("#torrent-share")).not_to_be_checked()
            loc("#cancel").click()
            expect(loc(".item")).to_have_count(0)
            assert not swarm.announces and not swarm.requests
            loc("#new").click()
            loc("#urls").fill(swarm.url)
            loc("#save-to").fill(str(dest))
            loc("#accept").click()
            downloaded = loc(".item[data-status=completed]")
            expect(downloaded).to_have_count(1, timeout=12000)
            expect(downloaded.locator(".main-action")).to_have_attribute("title", "Add torrent")
            downloaded.locator(".main-action").click()
            expect(loc("#torrent-name")).to_have_text(swarm.name)
            assert not swarm.announces and not swarm.requests
            loc("#save-to").fill(str(dest))
            loc("#accept").click()
            expect(downloaded).to_have_count(2, timeout=20000)
            swarm.assert_files(dest)
            assert (dest / (swarm.name + ".torrent")).read_bytes() == swarm.torrent
            assert not errors, errors
    # An unfamiliar tracker gets no automatic public search. The user can
    # opt into it for just this magnet, even after declining the first time.
    with tempfile.TemporaryDirectory(dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp, \
            torrent_fixture(size=12345, private=False) as empty, \
            torrent_fixture(size=12345, private=False) as seed, \
            patch.dict(os.environ, RILL_TORRENT_NO_DHT="1", NO_PROXY="*",
                       RILL_TEST_PUBLIC_TRACKERS=seed.tracker, RILL_TEST_MAGNET_TIMEOUT_MS="1500"):
        empty.peers = b""
        root = Path(tmp)
        dest = root / "Downloads"
        with app(root / "state") as (page, errors):
            loc = page.locator
            loc("#new").click()
            paste_into(loc("#urls"), base64.b64encode(empty.magnet.encode()).decode())
            expect(loc("#urls")).to_have_value(empty.magnet)
            expect(loc("#torrent-options")).to_be_visible()
            assert not empty.announces and not seed.announces
            loc("#save-to").fill(str(dest))
            loc("#start").select_option("paused")
            loc("#accept").click()
            paused = loc(".item[data-status=paused]")
            for button in ("cancel", "accept"):
                paused.click(button="right")
                page.get_by_text("Retry with public trackers…", exact=True).click()
                expect(loc("#dialog")).to_contain_text("torrent ID")
                assert not seed.announces
                loc("#" + button).click()
            expect(loc(".item")).to_have_attribute("data-status", "completed", timeout=12000)
            seed.assert_files(dest)
            assert not errors, errors
    print("Local .torrent, ticket, restart, folder output, cap validation, magnet, bridge confirmation, HTTP import and tracker retry passed.")


if __name__ == "__main__":
    run()
