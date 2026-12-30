"""Decode and seek across a real gap in a still-downloading synthetic clip."""

import hashlib
import json
import os
import re
import shutil
from threading import Event
from unittest.mock import patch
from urllib.parse import urlsplit

from desktop_driver import ROOT, app
from desktop_playback import CLIP, synthetic_clip
from desktop_priority import disposable_folder
from fixture import fixture, _parse_range
from playwright.sync_api import expect
from torrent_fixture import bencode, torrent_fixture


def run(binary=ROOT / "target/debug/Rill.exe"):
    with disposable_folder() as folder, fixture() as origin:
        clip, target, offset = synthetic_clip(folder)
        size = len(clip)
        gap = 1536 * 1024
        middle = (size + 1) // 2
        assert gap < middle < offset
        dest = folder / "downloads"
        dest.mkdir()
        exe = shutil.copyfile(binary, folder / "Rill.exe")
        resume, blocked, tail_ready = Event(), Event(), Event()

        def serve_clip(handler):
            if handler.path != CLIP:
                return False
            interval = handler.headers.get("Range")
            a, b = _parse_range(interval, size) if interval else (0, size)
            fields = {"Content-Length": b - a, "Content-Type": "video/mp4",
                      "ETag": '"fixture-v1"', "Accept-Ranges": "bytes"}
            if interval:
                fields["Content-Range"] = f"bytes {a}-{b - 1}/{size}"
            handler._headers(206 if interval else 200, fields)
            if a < middle and b > gap:
                if a < gap:
                    handler.wfile.write(clip[a:gap])
                    a = gap
                blocked.set()
                resume.wait(30)
            handler.wfile.write(clip[a:b])
            if a <= offset < b:
                tail_ready.set()
            return True

        origin.before_request = serve_clip
        with app(folder / "state", exe=exe, hidden=True) as (page, errors):
            loc = page.locator
            loc("#settings").click()
            loc("#save-to").fill(str(dest))
            loc("#connections").select_option("2")
            loc("#accept").click()
            loc("#dialog").wait_for(state="hidden")
            loc("#new").click()
            loc("#urls").fill(origin.base_url + CLIP)
            loc("#accept").click()
            loc("#dialog").wait_for(state="hidden")
            movie = loc(".item").filter(has_text="silent.mp4")
            responses = []

            def record(response):
                if urlsplit(response.url).path.startswith("/play/"):
                    responses.append((response.status, response.headers.get("content-range")))

            page.on("response", record)
            try:
                expect(movie).to_have_attribute("data-status", "downloading")
                assert blocked.wait(5) and tail_ready.wait(5)
                movie.locator(".more").click()
                page.get_by_role("menuitem", name="Instant Play", exact=True).click()
                video = loc("video#player")
                expect(video).to_be_visible()
                expect(loc("#external-open")).to_have_count(0)
                expect(loc("#reveal")).to_have_count(0)

                def decoded(seconds):
                    page.wait_for_function("""seconds => {
                        const v = document.getElementById('player');
                        return !!v.error || (!v.paused && !v.seeking && v.readyState >= 2 &&
                            v.currentTime >= seconds && v.videoWidth === 960);
                    }""", arg=seconds, polling=60, timeout=8000)
                    assert not video.evaluate("v => !!v.error"), responses

                decoded(0.25)
                video.evaluate("(v, t) => v.currentTime = t", target)
                decoded(target + 0.25)
                expect(movie).to_have_attribute("data-status", "downloading")
                assert not (dest / "silent.mp4").exists()
                seek = False
                for status, value in responses:
                    span = re.fullmatch(r"bytes (\d+)-(\d+)/(\d+)", value or "")
                    assert status == 206 and span, responses
                    start, end, total = map(int, span.groups())
                    assert total == size and (end < gap or start >= middle), responses
                    seek |= start <= offset <= end
                assert seek, responses
                print("Decoded before completion and after seeking across an unwritten gap.", responses)
            finally:
                resume.set()

            expect(movie).to_have_attribute("data-status", "completed", timeout=15000)
            expect(loc("#play-state")).to_have_text("Download complete")
            assert (dest / "silent.mp4").read_bytes() == clip
            # The same player can now seek back into the previously blocked region.
            video.evaluate("v => { v.currentTime = 4; v.play(); }")
            decoded(4.25)
            assert video.evaluate("v => v.currentTime < 6")
            loc("#cancel").click()
            expect(video).to_have_count(0)
            assert not errors, errors
            print("The active player survived final publication. Every byte matched.")
        verify_torrent(folder, exe, clip)


def verify_torrent(folder, exe, clip):
    with patch.dict(os.environ, RILL_TORRENT_NO_DHT="1"), \
            torrent_fixture(size=len(clip), delay=0.04) as swarm:
        swarm.name = "stream.mp4"
        swarm.data = clip
        swarm.files = {swarm.name: clip}
        info = {b"name": swarm.name.encode(), b"length": len(clip), b"private": 1,
                b"piece length": swarm.piece_size,
                b"pieces": b"".join(hashlib.sha1(swarm.piece(i)).digest() for i in range(swarm.count))}
        swarm.info = bencode(info)
        swarm.info_hash = hashlib.sha1(swarm.info).hexdigest()
        swarm.torrent = bencode({b"announce": swarm.tracker.encode(), b"info": info})
        state = folder / "torrent-state"
        dest = folder / "torrents"
        state.mkdir()
        dest.mkdir()
        (state / "queue.json").write_text(json.dumps({"jobs": [], "settings": {"folder": str(dest)}}))
        with app(state, str(swarm.write_torrent(folder)), exe=exe, hidden=True) as (page, errors):
            loc = page.locator
            expect(loc("#torrent-name")).to_have_text(swarm.name)
            expect(loc("#torrent-share")).not_to_be_checked()
            loc("#accept").click()
            expect(loc(".item")).to_have_attribute("data-status", "downloading", timeout=10000)
            loc(".file").click()
            loc("#inspect-details").click()
            loc("#instant-play").click(timeout=10000)
            video = loc("video#player")
            expect(video).to_be_visible()
            page.wait_for_function("""() => {
                const v = document.getElementById('player');
                return v.error || (v.currentTime >= 0.25 && v.videoWidth === 960);
            }""", polling=60, timeout=10000)
            assert not video.evaluate("v => !!v.error")
            expect(loc(".item")).to_have_attribute("data-status", "downloading")
            assert not (dest / swarm.name).exists()
            swarm.delay = 0
            expect(loc(".item")).to_have_attribute("data-status", "completed", timeout=18000)
            expect(loc("#play-state")).to_have_text("Download complete")
            swarm.assert_files(dest)
            assert not swarm.uploaded and not errors, (swarm.uploaded, errors)
            print("Played from a private loopback torrent before publication. Every byte matched.")


if __name__ == "__main__":
    run()
