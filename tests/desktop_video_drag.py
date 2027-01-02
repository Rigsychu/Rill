"""Exercise trusted drag gestures in an isolated Windows WebView2 fixture.

The native handoff is intercepted. No external app, clipboard or account is used.
The actual CF_HDROP data is checked separately in desktop/video_drag.rs.
"""
import json

from desktop_driver import app, fixture
from desktop_priority import disposable_folder
from playwright.sync_api import expect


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
        with app(profile) as (page, errors):
            loc = page.locator
            page.set_viewport_size({"width": 1160, "height": 750})
            page.locator("#new").click()
            loc("#urls").fill("\n".join(server.base_url + path for path in [
                "/file/Reel.mp4?size=240025", "/file/Notes.pdf?size=80001"
            ]))
            loc("#accept").click()
            expect(loc(".item[data-status=completed]")).to_have_count(2, timeout=15000)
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
                    if (msg.cmd !== "drag_video") return post.call(bridge, raw);
                    drags.push(msg);
                };
                bridge.postMessage = mock;
                window.ipc.postMessage(JSON.stringify({cmd:"drag_video", job:"probe"}));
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
            assert request == {"cmd": "drag_video", "job": video_id, "id": request["id"]}
            # Only one native request may be outstanding. A failed handoff
            # must show the error and allow a fresh gesture from the sidebar.
            gesture(page, movie.locator(".file-name"))
            assert page.evaluate("drags.length") == 1
            page.evaluate("window.rill.reply({id:drags[0].id, error:'Video unavailable'})")
            expect(loc("#toast")).to_have_text("Video unavailable")
            gesture(page, loc("#inspect-name"))
            assert page.evaluate("drags.map(d => d.job)") == [video_id, video_id]
            page.evaluate("window.rill.reply({id:drags[1].id, value:null})")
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
    print("Video drag gestures, single-file IPC, cancellation, errors and selection passed.")


if __name__ == "__main__":
    run()
