"""Play a synthetic silent H.264 clip in Rill's isolated debug WebView2."""

import json
import re
import shutil
import subprocess
from urllib.parse import urlsplit

from desktop_driver import ROOT, app
from desktop_priority import disposable_folder
from fixture import fixture
from playwright.sync_api import expect

MEDIA = ROOT / ".tools/media"
CLIP = "/file/silent.mp4"
CHUNK = 2 * 1024**2


def synthetic_clip(folder):
    """Pick a real keyframe whose byte offset lies outside the first preview chunk."""
    path = folder / "source.mp4"
    subprocess.run(
        [
            MEDIA / "ffmpeg.exe", "-v", "error", "-nostdin",
            "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=12",
            "-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo:d=12",
            "-c:v", "libopenh264", "-pix_fmt", "yuv420p", "-threads", "2",
            "-g", "24", "-b:v", "3800k", "-rc_mode", "bitrate",
            "-c:a", "aac", "-b:a", "64k", "-movflags", "+faststart", path,
        ],
        check=True, timeout=45, cwd=folder, creationflags=subprocess.CREATE_NO_WINDOW,
    )
    info = subprocess.check_output(
        [
            MEDIA / "ffprobe.exe", "-v", "error", "-select_streams", "v:0",
            "-show_packets", "-show_entries", "packet=pos,pts_time,flags", "-of", "json", path,
        ],
        timeout=15, cwd=folder, creationflags=subprocess.CREATE_NO_WINDOW,
    )
    keyframes = [
        (float(packet["pts_time"]), int(packet["pos"]))
        for packet in json.loads(info)["packets"] if "K" in packet["flags"]
    ]
    target, offset = max(pair for pair in keyframes if pair[0] <= 9.0)
    assert offset > CHUNK, keyframes
    clip = path.read_bytes()
    print(f"Generated {len(clip):,} bytes. Seek to {target}s at byte {offset:,}.", flush=True)
    return clip, target, offset


def playback(page, movie, slow, target, offset, size):
    responses = []

    def observe(response):
        if urlsplit(response.url).path.startswith("/play/"):
            responses.append((response.status, response.headers.get("content-range")))

    page.on("response", observe)
    progress = slow.locator(".indicator")
    before = int(progress.get_attribute("aria-valuenow"))
    movie.get_by_role("button", name="Play in Rill", exact=True).click()
    video = page.locator("video#player")
    player = video.element_handle()
    try:
        def verify_time(seconds):
            page.wait_for_function(
                """seconds => {
                    const v = document.querySelector('video#player');
                    return !!v.error || (!v.paused && !v.seeking && v.readyState >= 2
                        && v.currentTime >= seconds && v.videoWidth > 0);
                }""",
                arg=seconds, polling=80, timeout=10000,
            )
            assert not video.evaluate("v => !!v.error")
            expect(page.locator("#play-error")).to_be_hidden()

        verify_time(0.4)
        expect(video).to_have_attribute("src", "/play/" + movie.get_attribute("data-id"))
        assert video.evaluate("v => v.videoWidth === 960 && v.videoHeight === 540")
        frames = video.evaluate("v => v.webkitDecodedFrameCount")
        video.evaluate("(v, target) => { v.currentTime = target; }", target)
        verify_time(target + 0.4)
        assert video.evaluate("v => v.webkitDecodedFrameCount") > frames
        assert int(progress.get_attribute("aria-valuenow")) > before
        expect(slow).to_have_attribute("data-status", "downloading")
        served_target = False
        for status, value in responses:
            span = re.fullmatch(r"bytes (\d+)-(\d+)/(\d+)", value or "")
            assert status == 206 and span, responses
            start, end, total = map(int, span.groups())
            assert total == size and 0 < end - start + 1 <= CHUNK, responses
            served_target |= start <= offset <= end
        assert served_target, responses
        print("Playing after seek. Preview responses:", responses, flush=True)
    except Exception:
        print("WebView player diagnostic:", player.evaluate("""v => ({
            src:v.currentSrc, error:v.error?.message, code:v.error?.code,
            ready:v.readyState, network:v.networkState, paused:v.paused,
            hidden:document.hidden, clock:v.currentTime, width:v.videoWidth,
            frames:v.getVideoPlaybackQuality().totalVideoFrames
        })"""), responses, flush=True)
        raise
    finally:
        page.remove_listener("response", observe)
    page.locator("#cancel").click()
    expect(page.locator("#player")).to_have_count(0)
    # WebView2 can retain the last currentSrc string even after unloading the bytes.
    page.wait_for_function(
        """v => !v.isConnected && v.paused && !v.hasAttribute('src') && !v.onerror
            && v.networkState === v.NETWORK_EMPTY && v.readyState === v.HAVE_NOTHING
            && v.buffered.length === 0 && v.currentTime === 0""", arg=player, polling=80,
    )
    player.dispose()


def mock_open(page, movie, slow):
    """Intercept the WebView transport. Never ask the OS to open a file or chooser."""
    installed = page.evaluate("""() => {
        const bridge = window.chrome.webview, original = bridge.postMessage;
        const calls = [];
        function mock(message) {
            const request = JSON.parse(message);
            if (request.cmd === 'snapshot' || (request.cmd === 'window' && request.action === 'quit'))
                return original.call(bridge, message);
            if (request.cmd === 'open_app') {
                queueMicrotask(() => window.rill.reply({id:request.id, value:{mpcHc:true}}));
                return;
            }
            calls.push(request);
        }
        if (!Reflect.set(bridge, 'postMessage', mock) || bridge.postMessage !== mock) return false;
        window.openFixture = {
            calls,
            active: () => window.chrome.webview.postMessage === mock,
            reject: error => window.rill.reply({id:calls.at(-1).id, error}),
            finish: value => window.rill.reply({id:calls.at(-1).id, value}),
            restore() { bridge.postMessage = original; delete window.openFixture; }
        };
        window.ipc.postMessage(JSON.stringify({cmd:'test_probe'}));
        return calls.length === 1 && calls.pop().cmd === 'test_probe';
    }""")
    if not installed:
        raise RuntimeError("Refusing to test Open file without a verified IPC mock")
    loc = page.locator

    def open_menu():
        movie.locator(".more").click()
        page.get_by_role("menuitem", name="Open file", exact=True).click()

    def accept(count, choose):
        if not page.evaluate("openFixture.active()"):
            raise RuntimeError("Open file mock detached")
        loc("#accept").click()
        expect(loc("#dialog")).to_be_hidden()
        calls = page.evaluate("openFixture.calls")
        assert len(calls) == count, calls
        request = calls[-1]
        assert request["cmd"] == "open" and request["confirmed"] is True, request
        assert request["job"] == movie.get_attribute("data-id") and request["choose"] is choose
        assert request.get("mpcHc", False) is not choose, request

    try:
        open_menu()
        expect(loc("#dialog-title")).to_have_text("Open downloaded file")
        expect(loc(".confirm")).to_contain_text("silent.mp4")
        expect(loc(".confirm")).to_contain_text("MPC-HC")
        loc("#cancel").click()
        assert not page.evaluate("openFixture.calls")
        open_menu()
        accept(1, False)
        open_menu()
        expect(loc("#dialog-title")).to_have_text("Waiting for Windows")
        expect(loc(".confirm")).to_contain_text("may still open")
        loc("#cancel").click()
        assert len(page.evaluate("openFixture.calls")) == 1
        # A pending Open must not lock the rest of the app or stop transfers.
        progress = slow.locator(".indicator")
        before = progress.get_attribute("aria-valuenow")
        loc("#settings").click()
        expect(loc("#dialog-title")).to_have_text("Settings")
        expect(progress).not_to_have_attribute("aria-valuenow", before)
        loc("#cancel").click()
        expect(loc("#toast")).to_contain_text("Waiting for Windows", timeout=8000)
        expect(slow).to_have_attribute("data-status", "downloading")
        # The chooser is a separate, explicitly confirmed request even if
        # the first Shell call never returns. No automatic retry is allowed.
        assert len(page.evaluate("openFixture.calls")) == 1
        movie.locator(".file").click(button="right")
        page.get_by_role("menuitem", name="Open with…", exact=True).click()
        expect(loc("#accept")).to_have_text("Choose app")
        accept(2, True)
        page.evaluate("openFixture.finish(null)")
        page.evaluate("window.rill.reply({id:openFixture.calls[0].id,value:{missingHandler:true}})")
        expect(loc("#dialog")).to_be_hidden()
        open_menu()
        accept(3, False)
        page.evaluate("openFixture.finish({missingHandler:true})")
        expect(loc("#dialog-title")).to_contain_text("open this file")
        expect(loc("#accept")).to_have_text("Choose app")
        accept(4, True)
        page.evaluate("openFixture.reject('Simulated chooser failure')")
        expect(loc("#toast.error")).to_have_text("Simulated chooser failure")
        expect(loc("#dialog")).to_be_hidden()
        # A later failure must not overwrite another dialog.
        open_menu()
        accept(5, False)
        loc("#settings").click()
        page.evaluate("openFixture.reject('Simulated late failure')")
        expect(loc("#dialog-error")).to_have_text("Simulated late failure")
        expect(loc("#dialog-title")).to_have_text("Settings")
        loc("#cancel").click()
        open_menu()
        accept(6, False)
        page.evaluate("openFixture.reject('The downloaded file is missing')")
        expect(loc("#toast.error")).to_have_text("The downloaded file is missing")
        expect(loc("#dialog")).to_be_hidden()
        open_menu()
        accept(7, False)
        page.evaluate("openFixture.finish(null)")
        expect(loc("#dialog")).to_be_hidden()
        print("Mocked Open file cancellation, pending state and failure handling passed.", flush=True)
    finally:
        page.evaluate("openFixture.restore()")


def run():
    with disposable_folder() as folder, fixture() as origin:
        clip, target, offset = synthetic_clip(folder)
        dest = folder / "downloads"
        dest.mkdir()
        exe = shutil.copyfile(ROOT / "target/debug/Rill.exe", folder / "Rill.exe")

        def serve_clip(handler):
            if handler.path != CLIP:
                return False
            handler._headers(200, {"Content-Length": len(clip), "Content-Type": "video/mp4"})
            handler.wfile.write(clip)
            return True

        origin.before_request = serve_clip
        with app(folder / "state", exe=exe, hidden=True) as (page, errors):
            loc = page.locator
            loc("#settings").click()
            loc("#save-to").fill(str(dest))
            loc("#concurrent").select_option("2")
            loc("#connections").select_option("1")
            loc("#accept").click()
            loc("#dialog").wait_for(state="hidden")
            loc("#new").click()
            loc("#urls").fill("\n".join(origin.base_url + path for path in (
                CLIP, "/slow/other.bin?size=16777216&delay=20",
            )))
            expect(loc("#save-to")).to_have_value(str(dest))
            loc("#accept").click()
            loc("#dialog").wait_for(state="hidden")
            movie = loc(".item").filter(has_text="silent.mp4")
            slow = loc(".item").filter(has_text="other.bin")
            expect(movie).to_have_attribute("data-status", "completed", timeout=15000)
            expect(slow).to_have_attribute("data-status", "downloading")
            expect(slow.locator(".indicator")).to_have_attribute("aria-valuenow", re.compile("^[1-9]"))
            saved = dest / "silent.mp4"
            assert saved.read_bytes() == clip
            playback(page, movie, slow, target, offset, len(clip))
            assert len([r for r in origin.requests if r["path"] == CLIP]) == 1
            # Verify file handles were released and leave no file at the
            # application's saved path for the subsequent mock-only test.
            saved.rename(folder / "closed.mp4")
            mock_open(page, movie, slow)
            assert not errors, errors
            assert len(page.context.pages) == 1
            print("Preview closed and download continued", flush=True)


if __name__ == "__main__":
    run()
