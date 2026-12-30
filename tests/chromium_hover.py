"""Offline one-click integration test. Run with python -B tests/chromium_hover.py.

Run first with named hosts only, then in a new profile with all hosts granted.
Use --named-only to run just the default opt-in regression.
Only the unpacked copy has preapproved hosts. It has no native messaging
permission or production extension ID, even if the mock fails to load.
"""
import argparse
import base64
import json
from pathlib import Path
import shutil
import tempfile
import time

from desktop_driver import ROOT, sync_playwright


QA = ROOT / ".qa"
OPTIONS = "Download options"
MEDIA = "[data-rill-media]"
HOVER = "[data-rill-hover]"
HOSTS = f"{MEDIA}, {HOVER}"
X = "https://x.com/home"
POST = "https://x.com/photographer/status/1234567890123456789"
PHOTO = POST + "/photo/1"
YOUTUBE = "https://www.youtube.com/watch?v=abCD12_34-x"
GALLERY = "https://example.org/gallery"
X_IMAGE = "https://pbs.twimg.com/media/RillSample?format=png&name=orig"
IMAGE = "https://cdn.example.org/landscape.png?sig=a%2Bb+c&part=1&part=2"
VIDEO = "https://cdn.example.org/landscape.mp4?part=2&sig=a%2Fb"

MOCK = """
"use strict";
globalThis.testNative = [];
globalThis.testDeliveries = [];
chrome.runtime.sendNativeMessage = async (host, message) => {
  if (host !== "com.rill.downloads") throw new Error("Unexpected host " + host);
  if (["media", "asset"].includes(message.action)) {
    const {delivery, ...request} = message;
    if (!delivery || delivery.length !== 36) throw new Error("Missing delivery ID");
    testDeliveries.push(delivery);
    message = request;
  }
  testNative.push(structuredClone(message));
  if (message.action === "ping") return {ok: true, media: true, appearance: {theme: "ember"}};
  if (message.action === "inspect")
    return {ok: true, title: "Fixture video", heights: [1080, 720, 360]};
  return {ok: true};
};
"""


def stage(tmp, named_only):
    staged = shutil.copytree(ROOT / "extension", tmp / "fixture")
    path = staged / "manifest.json"
    manifest = json.loads(path.read_text(encoding="utf-8"))
    manifest.pop("key", None)
    manifest["permissions"].remove("nativeMessaging")
    manifest["host_permissions"] = [
        origin for origin in manifest["optional_host_permissions"]
        if not named_only or "://*/" not in origin
    ]
    path.write_text(json.dumps(manifest), encoding="utf-8")
    for name in ("worker.js", "popup.js"):
        script = staged / name
        script.write_text(MOCK + script.read_text(encoding="utf-8"), encoding="utf-8")
    return staged


def fixtures(page):
    # A real, decodable PNG. No external images, video playback or codecs needed.
    png = base64.b64decode(page.evaluate("""() => {
        const c = document.createElement("canvas");
        c.width = 800; c.height = 600;
        const ctx = c.getContext("2d"), sky = ctx.createLinearGradient(0, 0, 0, 600);
        sky.addColorStop(0, "#416596"); sky.addColorStop(.7, "#f8bc94");
        sky.addColorStop(.71, "#406481"); sky.addColorStop(1, "#162a48");
        ctx.fillStyle = sky; ctx.fillRect(0, 0, 800, 600);
        ctx.fillStyle = "#fff3cb"; ctx.arc(450, 330, 55, 0, 2 * Math.PI); ctx.fill();
        return c.toDataURL().split(",")[1];
    }"""))
    style = """<!doctype html><meta charset="utf-8"><style>
      body {background:#10151e;color:#f5f5f5;font:16px system-ui;margin:60px auto;width:max-content}
      a {color:#a4caff;text-decoration:none} article {width:520px}
      [data-testid="videoPlayer"] {background:#07090d;border-radius:14px}
      video,img {display:block;object-fit:cover;border-radius:14px}
      article video,article img {width:324px;height:540px;margin:auto}
      main video,main img {width:640px;height:360px;margin-top:20px}
      </style>"""
    # Give even the site-specific players direct sources so a generic video
    # button competing with the post/watch button is observable.
    video = f'<video preload="none" src="{VIDEO}" poster="{IMAGE}"></video>'
    post = f'<article data-testid="tweet"><a href="{POST}?s=20"><time>Photographer · 5m</time></a><p>Sunset</p>'
    pages = {
        X: post + '<div data-testid="videoComponent"><div data-testid="videoPlayer">'
           + video + '</div></div></article>',
        PHOTO: post + f'<a href="{PHOTO}"><div data-testid="tweetPhoto"><img src="{X_IMAGE}"></div></a></article>',
        YOUTUBE: f'<main id="movie_player" class="html5-video-player">{video}<h2>Sunset</h2></main>',
        GALLERY: f'<main><a href="/unrelated"><img src="{IMAGE}"></a>{video}</main>',
    }

    def serve(route):
        url = route.request.url
        if url in pages:
            route.fulfill(content_type="text/html", body=style + pages[url])
        elif url in (X_IMAGE, IMAGE):
            route.fulfill(content_type="image/png", body=png)
        else:
            route.abort()

    page.route("**/*", serve)


class Controls:
    """Use actual pointer clicks on buttons inside the closed shadow roots."""

    def __init__(self, page):
        self.page = page
        self.cdp = page.context.new_cdp_session(page)

    def buttons(self):
        nodes = self.cdp.send("Accessibility.getFullAXTree")["nodes"]
        return [(n["name"]["value"], n["backendDOMNodeId"]) for n in nodes
                if not n["ignored"] and n["role"]["value"] == "button"]

    def names(self):
        return [name for name, _ in self.buttons()]

    def box(self, label, css_class=None):
        deadline = time.monotonic() + 5
        while True:
            buttons = self.buttons()
            matches = [node for name, node in buttons if name == label]
            if matches or time.monotonic() >= deadline:
                break
            self.page.wait_for_timeout(40)
        assert len(matches) == 1, (label, buttons)
        params = {"backendNodeId": matches[0]}
        if css_class:
            attrs = self.cdp.send("DOM.describeNode", params)["node"]["attributes"]
            assert css_class in dict(zip(attrs[::2], attrs[1::2])).get("class", "").split(), attrs
        quad = self.cdp.send("DOM.getBoxModel", params)["model"]["border"]
        return quad[0], quad[1], quad[4], quad[5]

    def click(self, label):
        left, top, right, bottom = self.box(label)
        point = (left + right) / 2, (top + bottom) / 2
        self.page.mouse.click(*point)
        return point

    def hover_video(self):
        self.page.locator(MEDIA).wait_for(state="attached")
        video = self.page.locator("video")
        # Opacity alone doesn't remove an accessible button from the AX tree.
        # Hit-test the expected spot from the page before and after pointer entry.
        hit = """visible => {
            const {right, top} = document.querySelector('video').getBoundingClientRect();
            return document.elementFromPoint(right - 75, top + 27)?.matches('[data-rill-media]') === visible;
        }"""
        self.page.mouse.move(2, 2)
        self.page.wait_for_function(hit, arg=False)
        video.hover()
        self.page.wait_for_function(hit, arg=True)
        x1, y1, x2, y2 = self.box(OPTIONS, "options")
        names = [n for n in self.names() if n.startswith("Download") and n != OPTIONS]
        assert len(names) == 1, self.names()
        left, top, right, bottom = self.box(names[0], "trigger")
        rect = video.bounding_box()
        assert left < right <= x1 < x2 and abs(top - y1) <= 1 and abs(bottom - y2) <= 1
        # Button boxes exclude the split control's one-pixel outer border.
        actual = (x2 - left + 2, bottom - top + 2, rect["x"] + rect["width"] - x2 - 1, top - rect["y"] - 1)
        assert all(abs(a - b) <= 1 for a, b in zip(actual, (138, 34, 10, 10))), actual
        return names[0]


def popup_qualities(popup):
    popup.bring_to_front()
    if popup.locator("#link-field").is_hidden():
        popup.locator("#switch").click()
    popup.locator("#url").fill(POST)
    quality = popup.locator("#quality")
    quality.select_option("height:144")
    for _ in range(2):
        popup.locator("#inspect").click()
        popup.locator("#inspect:enabled").wait_for()
        assert quality.input_value() == "" and popup.locator("#submit").is_disabled()
        assert "144p" in quality.evaluate("select => select.selectedOptions[0]?.textContent || ''")
        assert "isn’t available" in popup.locator("#feedback").text_content()
    quality.select_option("height:720")
    popup.locator("#submit").click()
    popup.locator("#submit[data-sent]").wait_for()
    assert popup.evaluate("testNative.slice(1)") == [
        {"action": "inspect", "url": POST}, {"action": "inspect", "url": POST},
        {"action": "media", "quality": "height:720", "url": POST},
    ]


def exercise(ctx, named_only):
    worker = ctx.service_workers[0] if ctx.service_workers else ctx.wait_for_event("serviceworker")
    popup = ctx.new_page()
    page = ctx.new_page()
    errors = []
    for tab in (popup, page):
        tab.on("pageerror", lambda error: errors.append(str(error)))
    fixtures(page)
    controls = Controls(page)
    popup.goto(worker.url.rsplit("/", 1)[0] + "/popup.html")
    popup.locator("#connection[data-state=online]").wait_for()
    popup.wait_for_function("""() => getComputedStyle(document.documentElement)
        .getPropertyValue('--button').trim() === '#ff7a1f'""")
    switch = popup.locator("#pageButtons:enabled")
    def scope():
        return popup.locator("#pageScope [aria-pressed=true]").get_attribute("id").removeprefix("scope-")
    switch.wait_for()
    assert not switch.is_checked() and scope() == "sites"
    grants = set(worker.evaluate("async () => (await chrome.permissions.getAll()).origins"))
    wildcards = {"http://*/*", "https://*/*"}
    assert (grants & wildcards) == (set() if named_only else wildcards), grants
    expected = []

    def check_messages(message=None):
        if message:
            expected.append(message)
        deadline = time.monotonic() + 5
        while True:
            actual = worker.evaluate("() => testNative.filter(m => m.action !== 'ping')")
            if len(actual) >= len(expected) or time.monotonic() >= deadline:
                break
            page.wait_for_timeout(40)
        assert actual == expected, (actual, expected)

    def setting(enabled, value=None):
        popup.bring_to_front()
        if value:
            popup.locator("#scope-" + value).click()
        else:
            switch.click()
        switch.wait_for()
        error = popup.locator("#setting-error").inner_text()
        if error or switch.is_checked() != enabled:
            origins = worker.evaluate("async () => (await chrome.permissions.getAll()).origins")
            raise AssertionError(f"Expected enabled={enabled}, scope={value or 'sites'}, grants={origins}. {error}")
        assert scope() == (value or "sites")
        scripts = worker.evaluate("() => chrome.scripting.getRegisteredContentScripts()")
        assert bool(scripts) == enabled, scripts
        if enabled:
            matches = {tuple(s["js"]): set(s["matches"]) for s in scripts}
            named = matches[("appearance.js", "page-media.js")]
            assert {"https://x.com/*", "https://www.youtube.com/*"} <= named, matches
            assert not any("://*/" in pattern for pattern in named), matches
            wanted = wildcards if value == "all" else named
            assert matches[("appearance.js", "hover.js")] == wanted and len(scripts) == 2, scripts
        page.bring_to_front()

    def visit(url):
        page.mouse.move(2, 2)
        page.goto(url)
        assert page.evaluate("() => [...document.images].every(i => i.naturalWidth > 0)")

    def inactive(url):
        visit(url)
        page.locator("video").hover()
        page.wait_for_timeout(250)
        assert page.locator(HOSTS).count() == 0 and not controls.names(), (url, controls.names())
        check_messages()

    def check_shadow(selector):
        host = page.locator(selector)
        assert host.count() == 1 and host.evaluate("el => !el.shadowRoot")
        check_messages()

    def repeat_click(point):
        # The first click was already confirmed. A quick repeat on the same
        # button must not send another request, even as a separate gesture.
        page.mouse.click(*point)
        page.wait_for_timeout(100)
        check_messages()

    def one_click(url, target, label):
        visit(url)
        trigger = controls.hover_video()
        check_shadow(MEDIA)
        page.screenshot(path=QA / f"hover-{label}.png")
        point = controls.click(trigger)
        check_messages({"action": "media", "quality": "best", "url": target})
        assert "Check qualities" not in controls.names()
        return point

    def asset(url, kind, target, label):
        visit(url)
        assert not controls.names()
        page.locator("img" if kind == "image" else "video").hover()
        name = f"Download {kind} with Rill"
        controls.box(name, "trigger")
        assert controls.names() == [name], controls.names()
        check_shadow(HOVER)
        page.screenshot(path=QA / f"hover-{label}.png")
        point = controls.click(name)
        check_messages({"action": "asset", "kind": kind, "url": target})
        assert page.url == url
        return point

    assert not worker.evaluate("() => chrome.scripting.getRegisteredContentScripts()")
    setting(False, "all")
    setting(False, "sites")
    inactive(X)
    setting(True)
    inactive(GALLERY)
    repeat_click(one_click(X, POST, "x"))
    one_click(YOUTUBE, YOUTUBE, "youtube")
    repeat_click(asset(PHOTO, "image", X_IMAGE, "x-image"))

    visit(X)
    controls.hover_video()
    controls.click(OPTIONS)
    controls.box("Check qualities")
    assert {"Best video", "Animated GIF", "Audio only"} <= set(controls.names()), controls.names()
    check_messages()
    controls.click("Check qualities")
    check_messages({"action": "inspect", "url": POST})
    controls.box("720p")
    assert {"1080p", "720p", "360p"} <= set(controls.names()), controls.names()
    page.screenshot(path=QA / "hover-options.png")
    controls.click("720p")
    check_messages({"action": "media", "quality": "height:720", "url": POST})
    for name, quality in (("Animated GIF", "gif"), ("Audio only", "audio")):
        visit(YOUTUBE)
        controls.hover_video()
        controls.click(OPTIONS)
        controls.click(name)
        check_messages({"action": "media", "quality": quality, "url": YOUTUBE})

    if not named_only:
        # A native select's change event can arrive after Chrome's transient
        # activation has expired. A button must supply its own trusted click.
        popup.locator("#scope-all").evaluate("""el => {
            el.addEventListener("click", e => {
                window.rillGesture = e.isTrusted && navigator.userActivation.isActive;
            }, {once: true});
        }""")
        setting(True, "all")
        assert popup.evaluate("window.rillGesture") is True
        popup.reload()
        switch.wait_for()
        assert switch.is_checked() and scope() == "all"
        assert popup.locator("#setting-error").inner_text() == ""
        popup.locator("footer").screenshot(path=QA / "scope-footer.png")
        # The wildcard script must not add a competing direct video button.
        one_click(X, POST, "x-all")
        one_click(YOUTUBE, YOUTUBE, "youtube-all")
        asset(GALLERY, "image", IMAGE, "image")
        asset(GALLERY, "video", VIDEO, "video")
        setting(True, "sites")
        page.locator(HOVER).wait_for(state="detached")
        inactive(GALLERY)
    visit(X)
    controls.hover_video()
    setting(False)
    page.locator(HOSTS).wait_for(state="detached")
    inactive(X)
    assert popup.evaluate("() => testNative") == [{"action": "ping"}]
    popup_qualities(popup)
    deliveries = worker.evaluate("() => testDeliveries")
    assert len(set(deliveries)) == len(deliveries) == sum(m["action"] != "inspect" for m in expected)
    assert not errors, errors
    mode = "named hosts" if named_only else "all hosts"
    print(f"Offline Chromium hover OK ({mode}): {len(expected)} exact mock requests, scope and disable verified.",
          flush=True)


def run(named_only):
    with tempfile.TemporaryDirectory(dir=QA, prefix="hover-") as directory, sync_playwright() as pw:
        tmp = Path(directory)
        staged = stage(tmp, named_only)
        ctx = pw.chromium.launch_persistent_context(
            tmp / "chromium", channel="chromium", headless=True, offline=True,
            viewport={"width": 880, "height": 860}, accept_downloads=False, reduced_motion="reduce",
            args=[f"--load-extension={staged}", f"--disable-extensions-except={staged}",
                  "--disable-background-networking", "--disable-component-update",
                  "--no-proxy-server", "--host-resolver-rules=MAP * ~NOTFOUND"],
        )
        try:
            ctx.set_default_timeout(7000)
            ctx.route("**/*", lambda route: route.continue_()
                      if route.request.url.startswith("chrome-extension://") else route.abort())
            exercise(ctx, named_only)
        finally:
            ctx.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--named-only", action="store_true", help="Pregrant just YouTube and X/Twitter.")
    args = parser.parse_args()
    run(named_only=True)
    if not args.named_only:
        run(named_only=False)
