"""Run the real isolated-world selector against local HTML in disposable Chromium."""
import json
from pathlib import Path
import subprocess
import tempfile

from chromium_hover import MOCK, QA, stage
from desktop_driver import ROOT, sync_playwright


INDEX = "https://example.org/one/page.html"
SIGNED = "https://files.test/file?a=1&b=x%2By+b&part=2&part=1"
HTML = """<!doctype html><base href="/assets/">
<a href="/outside.pdf">Before</a>
<main>
  <a href="first.pdf"><b>First</b> <i>file</i></a>
  <p>https://files.test/<b>second</b>.jpg</p>
  <a href="../third.zip">https://label-only.test/</a>
  <a href="first.pdf#page">Repeated</a>
  <a href="javascript:void(0)">Unsupported</a>
  <a href="image.png"><svg width="20" height="20"></svg></a>
  <a href="https://files.test/file?a=1&amp;b=x%2By+b&amp;part=2&amp;part=1">Signed</a>
  <div hidden>https://hidden.test/</div>
  <a href="/hidden" style="display:none">Hidden</a>
  <div style="opacity:0"><a href="/faded">Invisible alternate link</a></div>
  <script type="text/plain">https://script.test/</script>
</main>
<a href="/outside2.pdf">After</a>
<aside>https://text.test/a https://text.test/b https://text.test/c</aside>
<footer><a href="https://youtu.be/abCD12_34-x">Video</a> <a href="/last.zip">Last</a></footer>
<section><div><p>https://text.test/one</p><span>https://text.test/two</span></div>https://text.test/<b style="display:contents">three</b><br>https://text.test/four</section>
"""


def run(store=False):
    with tempfile.TemporaryDirectory(dir=QA, ignore_cleanup_errors=True) as tmp, sync_playwright() as pw:
        # Chromium's headless context-menu fixture has no activeTab gesture.
        # Pregrant only this synthetic host. The test extension has no real ID
        # or native messaging permission and records handoffs in memory.
        ext = stage(Path(tmp), named_only=True)
        manifest = ext / "manifest.json"
        config = json.loads(manifest.read_text("utf8"))
        if store:
            files = json.loads(subprocess.check_output(["node", "scripts/build-store.cjs"], cwd=ROOT))
            config["optional_host_permissions"] = json.loads(files.pop("manifest.json"))["optional_host_permissions"]
            for name, source in files.items():
                prefix = MOCK if name in ("worker.js", "popup.js") else ""
                (ext / name).write_text(prefix + source, encoding="utf8")
        config["host_permissions"] = ["https://example.org/*"]
        manifest.write_text(json.dumps(config), encoding="utf8")
        context = pw.chromium.launch_persistent_context(
            str(Path(tmp) / "profile"), channel="chromium", headless=True,
            args=[f"--disable-extensions-except={ext}", f"--load-extension={ext}"],
        )
        try:
            worker = context.service_workers[0] if context.service_workers else context.wait_for_event(
                "serviceworker", timeout=7000)
            page = context.new_page()
            requests = []

            def serve(route):
                requests.append(route.request.url)
                if route.request.url == INDEX:
                    route.fulfill(content_type="text/html", body=HTML)
                else:
                    route.abort()

            page.route("**/*", serve)
            page.goto(INDEX)

            def select(selector, start=0, end=None):
                page.evaluate("""([selector, start, end]) => {
                    const element = document.querySelector(selector), range = new Range();
                    if (end == null) range.selectNodeContents(element);
                    else {
                        range.setStart(element.firstChild, start);
                        range.setEnd(element.firstChild, end);
                    }
                    const selection = getSelection();
                    selection.removeAllRanges();
                    selection.addRange(range);
                }""", [selector, start, end])

            def messages():
                return worker.evaluate("() => testNative.filter(m => m.action !== 'ping')")

            def send():
                worker.evaluate("""async pageUrl => {
                    const [tab] = await chrome.tabs.query({url: pageUrl});
                    await reviewSelection({menuItemId: "selection", pageUrl}, tab);
                }""", INDEX)

            select("main")
            assert messages() == []
            send()
            assert messages() == [{
                "action": "review_links", "duplicates": 1, "unsupported": 1,
                "urls": ["https://example.org/assets/first.pdf", "https://files.test/second.jpg",
                         "https://example.org/third.zip", "https://example.org/assets/image.png", SIGNED],
            }], messages()
            select("b", 1, 3)
            send()
            assert messages()[-1] == {"action": "review_links", "urls": ["https://example.org/assets/first.pdf"]}
            select("aside", len("https://text.test/a "), len("https://text.test/a https://text.test/b"))
            send()
            assert messages()[-1] == {"action": "review_links", "urls": ["https://text.test/b"]}
            select("footer")
            send()
            expected = {"action": "review_links", "urls": ["https://example.org/last.zip"]}
            if store:
                expected["unsupported"] = 1
            else:
                expected["urls"].insert(0, "https://youtu.be/abCD12_34-x")
            assert messages()[-1] == expected, messages()
            # Even without spaces in the HTML, closing a block separates
            # visible lines. Inline formatting must not split a single URL.
            select("section")
            send()
            assert messages()[-1] == {"action": "review_links", "urls": [
                "https://text.test/one", "https://text.test/two",
                "https://text.test/three", "https://text.test/four",
            ]}, messages()
            assert len(messages()) == 5
            assert requests == [INDEX], requests
            print("Store" if store else "Bundled",
                  "selection sent five unique links in order, with skipped counts and no download requests.")
        finally:
            context.close()


if __name__ == "__main__":
    run()
    run(store=True)
