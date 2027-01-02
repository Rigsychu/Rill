"""Exercise trusted drag gestures in an isolated Windows WebView2 fixture.

The native handoff is intercepted. No external app, clipboard or account is used.
The actual CF_HDROP data is checked separately in desktop/media_drag.rs.
"""
import json

from desktop_driver import ROOT, app, fixture
from desktop_priority import disposable_folder
from playwright.sync_api import expect


# A looping one-pixel GIF with distinct black and white frames.
ANIMATED_GIF = bytes.fromhex(
    "474946383961 01000100 800000 000000 ffffff"
    "21ff0b 4e45545343415045322e30 0301000000"
    "21f904000a000000 2c000000000100010000 0202440100"
    "21f904000a000000 2c000000000100010000 02024c0100 3b"
)


def gesture(page, source, distance=42):
    source.scroll_into_view_if_needed()
    box = source.bounding_box()
    x = box["x"] + min(12, box["width"] / 2)
    y = box["y"] + box["height"] / 2
    page.mouse.move(x, y)
    page.mouse.down()
    try:
        page.mouse.move(x + distance, y, steps=5)
    finally:
        page.mouse.up()


def run():
    with disposable_folder() as tmp, fixture() as server:
        profile, files = tmp / "profile", tmp / "files"
        profile.mkdir()
        files.mkdir()
        settings = dict(folder=str(files), theme="obsidian", retries=0)
        (profile / "queue.json").write_text(json.dumps(dict(settings=settings, jobs=[])))
        originals = {
            "Loop.GIF": ("image/gif", ANIMATED_GIF),
            "Photo.png": ("image/png", (ROOT / "extension/icon16.png").read_bytes()),
        }

        def serve_image(handler):
            name = handler.path.split("?")[0].rsplit("/", 1)[-1]
            if name not in originals:
                return False
            mime, content = originals[name]
            handler._headers(200, {"Content-Type": mime, "Content-Length": len(content)})
            if handler.command == "GET":
                handler.wfile.write(content)
            return True

        server.before_request = serve_image
        with app(profile) as (page, errors):
            loc = page.locator
            page.set_viewport_size({"width": 1160, "height": 750})
            page.locator("#new").click()
            images = [*originals, "Still.jpg", "Motion.webp"]
            names = ["Reel.mp4", "Notes.pdf", *images]
            loc("#urls").fill("\n".join(
                f"{server.base_url}/file/{name}?size=80001" for name in names
            ))
            loc("#accept").click()
            expect(loc(".item[data-status=completed]")).to_have_count(len(names), timeout=15000)
            movie = loc(".item").filter(has_text="Reel.mp4")
            document = loc(".item").filter(has_text="Notes.pdf")
            video_id = movie.get_attribute("data-id")
            expect(movie.locator(".file")).to_have_attribute("draggable", "true")
            expect(document.locator(".file")).not_to_have_attribute("draggable", "true")
            expect(movie.locator(".file")).to_have_css("cursor", "grab")
            assert page.evaluate("""() => {
                const bridge = window.chrome.webview, post = bridge.postMessage;
                window.drags = [];
                const mock = raw => {
                    const msg = JSON.parse(raw);
                    if (msg.cmd !== "drag_media") return post.call(bridge, raw);
                    drags.push(msg);
                };
                bridge.postMessage = mock;
                window.ipc.postMessage(JSON.stringify({cmd:"drag_media", job:"probe"}));
                return bridge.postMessage === mock && drags.pop()?.job === "probe";
            }""")
            # A click and a small movement still inspect the file. Neither
            # should start a drag, nor should a scripted dragstart.
            document.locator(".file").click()
            expect(loc(".inspect-title")).not_to_have_attribute("draggable", "true")
            gesture(page, movie.locator(".file-name"), 1)
            expect(loc("#inspect-name")).to_have_text("Reel.mp4")
            expect(loc(".inspect-title")).to_have_attribute("draggable", "true")
            movie.locator(".file").dispatch_event("dragstart")
            page.keyboard.down("Control")
            try:
                gesture(page, movie.locator(".file-name"))
            finally:
                page.keyboard.up("Control")
            gesture(page, document.locator(".file-name"))
            expect(loc("#drop")).to_be_hidden()
            assert page.evaluate("drags.length") == 0
            movie.locator(".file-name").click()
            gesture(page, movie.locator(".file-badge"))
            assert page.evaluate("drags.length") == 1
            request = page.evaluate("drags[0]")
            assert request == {"cmd": "drag_media", "job": video_id, "id": request["id"]}
            # Only one native request may be outstanding. A failed handoff
            # must show the error and allow a fresh gesture from the sidebar.
            gesture(page, movie.locator(".file-name"))
            assert page.evaluate("drags.length") == 1
            page.evaluate("window.rill.reply({id:drags[0].id, error:'Video unavailable'})")
            expect(loc("#toast")).to_have_text("Video unavailable")
            gesture(page, loc("#inspect-name"))
            assert page.evaluate("drags.map(d => d.job)") == [video_id, video_id]
            page.evaluate("window.rill.reply({id:drags[1].id, value:null})")
            # Switching the inspected image must immediately update the ID,
            # including between two files of the same category.
            for name in images:
                image = loc(".item").filter(has_text=name)
                file_id = image.get_attribute("data-id")
                expect(image.locator(".file")).to_have_css("cursor", "grab")
                image.locator(".file-name").click()
                expect(loc("#inspect-name")).to_have_text(name)
                expect(loc(".inspect-title")).to_have_attribute("draggable", "true")
                for source in [image.locator(".file-name"), loc("#inspect-icon")]:
                    page.evaluate("drags.length = 0")
                    gesture(page, source)
                    calls = page.evaluate("drags")
                    assert len(calls) == 1, (name, calls)
                    msg = calls[0]
                    assert msg == {"cmd": "drag_media", "job": file_id, "id": msg["id"]}
                    page.evaluate("window.rill.reply({id:drags[0].id, value:null})")
                if name in originals:
                    assert (files / name).read_bytes() == originals[name][1]
            document.locator(".file-name").click()
            expect(loc(".inspect-title")).not_to_have_attribute("draggable", "true")
            expect(loc("#dialog")).to_be_hidden()
            # A file dropped back onto Rill may also carry plain text. Do
            # not open Add for that data, but keep incoming link drops working.
            page.evaluate("""() => {
                window.dropFixture = file => {
                    const dataTransfer = new DataTransfer();
                    dataTransfer.setData("text/plain", "https://example.org/next");
                    if (file) dataTransfer.items.add(new File(["test"], "Reel.mp4"));
                    for (const type of ["dragover", "drop"])
                        document.dispatchEvent(new DragEvent(type, { dataTransfer, cancelable: true }));
                };
                dropFixture(true);
            }""")
            expect(loc("#dialog")).to_be_hidden()
            page.evaluate("dropFixture(false)")
            expect(loc("#urls")).to_have_value("https://example.org/next")
            assert not errors, errors
    print("Video, GIF, PNG, JPEG and WebP drag gestures, single-file IPC and selection passed.")


if __name__ == "__main__":
    run()
