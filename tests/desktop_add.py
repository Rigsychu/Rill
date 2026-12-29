"""Offline New download tests. Exercise the shipped page against a recording IPC bridge."""
import re

from desktop_driver import ROOT, sync_playwright
from playwright.sync_api import expect


ZIP = "https://files.example.test/a.ZIP?token=x%2By&file=b#chapter"
LIST = "https://www.youtube.com/playlist?list=PL0123456789"
VIDEO = "https://www.youtube.com/watch?v=abCD12_34-x"
WATCH = VIDEO + "&list=PL0123456789"
MAGNET = "magnet:?xt=urn:btih:" + "a" * 40
FILES = [
    {"index": 0, "path": "docs/a.txt", "size": 123},
    {"index": 1, "path": "b.txt", "size": 0},
    {"index": 2, "path": "pictures/c.jpg", "size": 8192},
]
TORRENT = {"ticket": "t1", "magnet": False, "private": True, "size": 8315,
           "files": 3, "name": "A & B", "entries": FILES}


def load(page):
    # Load only local UI assets, in the same order as the desktop webview.
    html = (ROOT / "ui/index.html").read_text("utf8")
    page.set_content(re.sub(r'<script [^>]*></script>|<link [^>]*>', "", html))
    for name in re.findall(r'<link rel="stylesheet" href="([^"]+)"', html):
        page.add_style_tag(path=ROOT / "ui" / name)
    page.evaluate(r"""() => {
        window.state = {revision: 1, jobs: [], free: 1024, settings: {
            folder: "D:\\Downloads", theme: "dark", limit: 0, rules: [{enabled: true, category: "documents"}]
        }};
        window.calls = [];
        window.ipc = {postMessage(raw) {
            const m = JSON.parse(raw);
            calls.push(m);
            const responses = {snapshot: state, integrations: {media: true, connected: true},
                add: ["new-id"], cancel_magnet_preview: null, choose_folder: "D:\\Chosen"};
            if (m.cmd in responses) queueMicrotask(() => rill.reply({id: m.id, value: responses[m.cmd]}));
        }};
    }""")
    for name in re.findall(r'<script src="([^"]+)" defer>', html):
        root = "extension" if name in ("themes.js", "routes.js") else "ui"
        page.add_script_tag(path=ROOT / root / name)
    page.evaluate("rill.state(state)")
    page.set_default_timeout(3000)


def calls(page, cmd):
    return page.evaluate("cmd => calls.filter(c => c.cmd === cmd)", cmd)


def reply(page, cmd, value=None, error=None):
    request = calls(page, cmd)[-1]
    page.evaluate("r => rill.reply(r)", {"id": request["id"], "value": value, "error": error})


def start(page, url):
    page.locator("#new").click()
    page.locator("#urls").fill(url)


def accept(page):
    before = len(calls(page, "add"))
    page.locator("#accept").click()
    expect(page.locator("#dialog")).to_be_hidden()
    sent = calls(page, "add")
    assert len(sent) == before + 1
    return sent[-1]["input"]


def check_layout(page):
    assert page.evaluate("""() => {
        const bounds = document.getElementById('dialog').getBoundingClientRect();
        return bounds.top >= 0 && bounds.bottom <= innerHeight &&
          [...document.querySelectorAll('#dialog, .dialog-main, .picker-box, #picker-list, #source-actions, .end')]
            .every(el => el.scrollWidth <= el.clientWidth + 1);
    }""")
    expect(page.locator("#accept")).to_be_in_viewport()


def torrents(page):
    loc = page.locator
    page.evaluate("ticket => rill.torrent(ticket)", TORRENT)
    expect(loc("#picker-all")).to_be_checked()
    expect(loc("#torrent-size")).to_contain_text("Private")
    loc("#picker-item-0").focus()
    page.keyboard.press("ArrowDown")
    expect(loc("#picker-item-1")).to_be_focused()
    page.keyboard.press("Enter")
    expect(loc("#picker-item-1")).not_to_be_checked()
    expect(loc("#picker-count")).to_contain_text("2 of 3")
    loc("#start").select_option("paused")
    sent = accept(page)
    assert sent["urls"] == "" and sent["paused"] and sent["torrent_files"] == [0, 2]
    assert sent["torrent_ticket"] == "t1" and sent["torrent_upload"] is False
    page.evaluate("ticket => rill.torrent(ticket)", TORRENT)
    assert "torrent_files" not in accept(page)

    start(page, MAGNET)
    assert not calls(page, "preview_magnet")
    assert accept(page)["urls"] == MAGNET
    start(page, MAGNET)
    loc("#choose-files").click()
    expect(loc("#accept")).to_be_disabled()
    page.keyboard.press("Escape")
    assert len(calls(page, "cancel_magnet_preview")) == 1
    start(page, ZIP)
    reply(page, "preview_magnet", {**TORRENT, "magnet": True})
    expect(loc("#picker")).to_be_hidden()
    expect(loc("#urls")).to_have_value(ZIP)
    loc("#urls").fill(MAGNET)
    loc("#choose-files").click()
    loc("#cancel-lookup").click()
    reply(page, "preview_magnet", error="late error")
    expect(loc("#dialog-error")).to_be_hidden()
    loc("#choose-files").click()
    reply(page, "preview_magnet", {**TORRENT, "magnet": True})
    expect(loc("#kept")).to_be_hidden()
    loc("#picker-clear").click()
    expect(loc("#accept")).to_be_disabled()
    loc("#picker-item-0").check()
    sent = accept(page)
    assert sent["torrent_files"] == [0] and sent["torrent_ticket"] == "t1" and sent["urls"] == ""


def archives(page):
    loc = page.locator
    start(page, ZIP)
    assert not calls(page, "inspect_zip")
    loc("#filename").fill("archive.zip")
    loc("#extra").click()
    loc("#checksum").fill("a" * 64)
    loc("#mirrors").fill("https://example.test/mirror.zip")
    loc("#choose-files").click()
    assert calls(page, "inspect_zip")[-1]["url"] == ZIP
    entries = [{"index": i, "path": f"{'read' if i < 500 else 'skip'}/{i}.txt",
                "name": f"{i}.txt", "size": i, "compressed": i, "method": "Stored"} for i in range(10000)]
    reply(page, "inspect_zip", {"ticket": "z", "size": 999999, "entries": entries, "skipped": 2})
    expect(loc("#hash-block")).to_be_hidden()
    expect(loc("#custom-name")).to_be_hidden()
    expect(loc("#accept")).to_be_disabled()
    expect(loc("#picker-all")).to_be_disabled()
    assert loc(".picker-row").count() <= 100
    check_layout(page)
    loc("#picker-next").click()
    expect(loc("#picker-item-100")).to_be_focused()
    page.keyboard.press("End")
    expect(loc("#picker-item-9999")).to_be_focused()
    loc("#picker-search").fill("read/")
    loc("#picker-all").check()
    loc("#picker-search").fill("skip/500.")
    loc("#picker-search").press("Enter")
    expect(loc("#picker-item-500")).to_be_focused()
    page.keyboard.press("Space")
    expect(loc("#picker-item-500")).not_to_be_checked()
    loc("#picker-clear").click()
    loc("#picker-item-500").check()
    loc("#picker-search").fill("read/99.")
    loc("#picker-item-99").check()
    sent = accept(page)
    assert sent["zip"] == {"ticket": "z", "indices": [99, 500]} and sent["urls"] == ZIP
    assert not sent["sha256"] and not sent["filename"] and "mirrors" not in sent
    start(page, ZIP)
    loc("#choose-files").click()
    reply(page, "inspect_zip", {"ticket": "z2", "entries": entries[:3], "size": 123})
    loc("#picker-back").click()
    sent = accept(page)
    assert "zip" not in sent and sent["urls"] == ZIP


def playlist(page):
    loc = page.locator
    variants = [LIST, WATCH, "https://youtu.be/abCD12_34-x?list=PL11",
                "https://m.youtube.com/shorts/abCD12_34-x?list=PL11",
                "https://youtube-nocookie.com/embed/videoseries?list=PL11"]
    invalid = [LIST + "&list=PLx", LIST.replace("youtube.com", "youtube.com.test"),
               LIST.replace("PL0123456789", "a"), "https://example.test/playlist?list=PL11"]
    assert page.evaluate("urls => urls.every(RillPicker.isPlaylist)", variants)
    assert not page.evaluate("urls => urls.some(RillPicker.isPlaylist)", invalid)
    start(page, WATCH)
    assert accept(page)["urls"] == VIDEO
    page.evaluate("url => rill.prefill(url)", LIST)
    expect(loc("#choose-videos")).to_be_visible()
    expect(loc("#accept")).to_be_disabled()
    assert not calls(page, "playlist")
    loc("#choose-videos").click()
    videos = [{"index": n, "url": VIDEO[:-1] + token, "duration": n + 0.5,
               "title": f"<mark>Video {n}</mark>"} for n, token in enumerate("xyz", 1)]
    reply(page, "playlist", {"title": "<mark>A list</mark>", "entries": videos, "truncated": True, "skipped": 2})
    expect(loc("#picker-note")).to_contain_text("500")
    expect(loc("#picker mark")).to_have_count(0)
    loc("#picker-item-3").check()
    loc("#picker-item-1").check()
    loc("#quality").select_option("height:720")
    expect(loc("#video-edit")).to_be_hidden()
    sent = accept(page)
    assert sent["urls"] == VIDEO + "\n" + VIDEO[:-1] + "z"
    assert sent["quality"] == "height:720" and "media" not in sent
    start(page, LIST + "\n" + ZIP)
    loc("#accept").click()
    expect(loc("#dialog-error")).to_contain_text("one playlist")
    loc("#cancel").click()


def media(page):
    loc = page.locator
    start(page, WATCH)
    loc("#inspect").click()
    assert calls(page, "inspect")[-1]["url"] == VIDEO
    metadata = {
        "title": "<em>Sample title</em>", "duration": 140, "heights": [1080, 720],
        "subtitles": [{"code": "en", "name": "English", "automatic": False},
                      {"code": "en", "name": "English", "automatic": True}],
    }
    reply(page, "inspect", metadata)
    expect(loc("#media-title")).to_have_text(metadata["title"])
    expect(loc("#media-title em")).to_have_count(0)
    loc("#quality").select_option("height:720")
    loc("#video-extra").click()
    loc("#subtitle").select_option("auto:en")
    loc("#trim-start").fill("0:01:15.023")
    loc("#trim-end").fill("1:60")
    loc("#accept").click()
    expect(loc("#dialog-error")).to_contain_text("Enter seconds")
    loc("#trim-end").fill("75")
    loc("#video-extra").click()
    loc("#accept").click()
    expect(loc("#dialog-error")).to_contain_text("after")
    expect(loc("#trim-end")).to_be_focused()
    loc("#trim-end").fill("79.09")
    loc("#video-extra").click()
    check_layout(page)
    sent = accept(page)
    assert sent["urls"] == VIDEO and sent["quality"] == "height:720"
    assert sent["media"] == {"start_ms": 75023, "end_ms": 79090, "subtitle": "en", "automatic": True}
    start(page, VIDEO)
    loc("#video-extra").click()
    loc("#trim-end").fill("00:10")
    assert accept(page)["media"] == {"end_ms": 10000}
    start(page, VIDEO)
    loc("#video-extra").click()
    loc("#trim-start").fill("2")
    loc("#quality").select_option("audio")
    expect(loc("#video-edit")).to_be_hidden()
    assert "media" not in accept(page)
    start(page, VIDEO)
    loc("#inspect").click()
    loc("#urls").fill(VIDEO[:-1] + "y")
    reply(page, "inspect", metadata)
    expect(loc("#media-title")).not_to_have_text(metadata["title"])
    expect(loc("#subtitle")).to_be_disabled()
    loc("#cancel").click()


def direct(page):
    loc = page.locator
    start(page, ZIP)
    expect(loc("#use-rules")).to_be_checked()
    assert accept(page)["folder"] is None
    start(page, ZIP)
    loc("#use-rules").press("Enter")
    expect(loc("#use-rules")).not_to_be_checked()
    assert accept(page)["folder"] == r"D:\Downloads"
    start(page, ZIP)
    loc("#browse").click()
    expect(loc("#use-rules")).not_to_be_checked()
    assert accept(page)["folder"] == r"D:\Chosen"
    start(page, ZIP)
    loc("#save-to").fill(r"D:\Manual")
    expect(loc("#use-rules")).not_to_be_checked()
    loc("#extra").click()
    mirrors = [f"https://mirror.test/{i}?token=aa%2bb" for i in range(5)]
    for invalid, hint in [("\n".join(mirrors), "up to four"), (ZIP, "different link"),
                          ("http://mirror.test", "HTTPS mirrors"), (VIDEO, "direct HTTP")]:
        loc("#mirrors").fill(invalid)
        loc("#accept").click()
        expect(loc("#dialog-error")).to_contain_text(hint)
    loc("#mirrors").fill(mirrors[0])
    loc("#mirrors").press("End")
    loc("#mirrors").press("Enter")
    expect(loc("#mirrors")).to_have_value(mirrors[0] + "\n")
    loc("#mirrors").fill("\n".join(mirrors[:4]))
    loc("#checksum").fill("a" * 64)
    loc("#extra").click()
    sent = accept(page)
    assert sent["mirrors"] == mirrors[:4] and sent["folder"] == r"D:\Manual" and sent["sha256"] == "a" * 64


def handoff(page):
    loc = page.locator
    page.evaluate("raw => rill.prefill(raw)", "\n".join([ZIP, MAGNET, LIST]))
    expect(loc("#urls")).to_have_value(ZIP)
    expect(loc("#dialog-wait")).to_be_visible()
    loc("#cancel").click()
    expect(loc("#urls")).to_have_value(MAGNET)
    loc("#urls").press("Tab")
    expect(loc("#choose-files")).to_be_focused()
    page.keyboard.press("Enter")
    expect(loc("#cancel-lookup")).to_be_focused()
    previous = len(calls(page, "cancel_magnet_preview"))
    loc("#urls").fill(VIDEO)
    assert len(calls(page, "cancel_magnet_preview")) == previous + 1
    reply(page, "preview_magnet", error="late cancellation")
    expect(loc("#dialog-error")).to_be_hidden()
    loc("#cancel").click()
    expect(loc("#urls")).to_have_value(LIST)
    loc("#choose-videos").click()
    page.evaluate("url => rill.prefill(url)", ZIP)
    expect(loc("#dialog-wait")).to_be_visible()
    loc("#cancel").click()
    expect(loc("#urls")).to_have_value(ZIP)
    reply(page, "playlist", error="late playlist")
    expect(loc("#dialog-error")).to_be_hidden()
    loc("#cancel").click()


def repeat(page):
    loc = page.locator

    def again(job):
        page.evaluate("""job => {
            state.jobs = [{id: "old", status: "completed", name: "A sample", folder: state.settings.folder,
                total: 42, done: 42, speed: 0, parts: [], category: "other", ...job}];
            state.revision++;
            rill.state(state);
        }""", job)
        loc(".item .more").click()
        page.get_by_role("menuitem", name="Download again").click()

    mirrors = ["https://example.test/copy"]
    again({"url": ZIP, "mirrors": mirrors})
    expect(loc("#mirrors")).to_have_value(mirrors[0])
    assert accept(page)["mirrors"] == mirrors
    video = {"start_ms": 5500, "end_ms": 3600999, "subtitle": "en", "automatic": True}
    again({"url": VIDEO, "quality": "height:900", "media": video})
    expect(loc("#trim-start")).to_have_value("00:05.500")
    expect(loc("#trim-end")).to_have_value("1:00:00.999")
    sent = accept(page)
    assert sent["media"] == video and sent["quality"] == "height:900"
    before = len(calls(page, "inspect_zip"))
    again({"url": ZIP, "zip": {"ticket": "old", "indices": [2]}})
    expect(loc("#picker")).to_be_hidden()
    expect(loc("#choose-files")).to_be_visible()
    sent = accept(page)
    assert len(calls(page, "inspect_zip")) == before and "zip" not in sent


def run():
    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel="chromium", headless=True)
        page = browser.new_page(offline=True, viewport={"width": 820, "height": 560})
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        load(page)
        torrents(page)
        archives(page)
        playlist(page)
        page.evaluate("state.settings.theme = 'light'; rill.state({...state, revision: ++state.revision})")
        media(page)
        direct(page)
        handoff(page)
        repeat(page)
        assert not errors, errors
        browser.close()
    print("New download picker, cancellation, media, mirrors and destination rules passed offline.")


if __name__ == "__main__":
    run()
