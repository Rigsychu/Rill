"""Simulate an in-place unpacked extension update with an empty temporary Chromium profile."""
import json
from pathlib import Path
import shutil
import tempfile

from desktop_driver import ROOT, sync_playwright


def run(*, focus=False):
    version = json.loads((ROOT/"extension/manifest.json").read_text("utf-8"))["version"]
    with tempfile.TemporaryDirectory(prefix="rill-update-", ignore_cleanup_errors=True) as tmp, sync_playwright() as pw:
        base = Path(tmp)
        extension = shutil.copytree(ROOT/"extension", base/"extension")
        file = extension/"manifest.json"
        manifest = json.loads(file.read_text("utf-8"))
        # This profile can never talk to a native Rill host. The scripted
        # response simulates a just-upgraded desktop with local files to load.
        manifest["permissions"].remove("nativeMessaging")
        manifest["version"] = "0.3.1"
        file.write_text(json.dumps(manifest),encoding="utf-8")
        popup = extension/"popup.js"
        stub = ('chrome.runtime.sendNativeMessage=async()=>({ok:true,media:true,queue:true,version:'
                + json.dumps(version) + '});\n')
        popup.write_text(stub + popup.read_text("utf-8"), encoding="utf-8")
        ctx = pw.chromium.launch_persistent_context(str(base/"browser"), channel="chromium", headless=True,
            offline=True, args=[f"--load-extension={extension}", f"--disable-extensions-except={extension}",
                                "--host-resolver-rules=MAP * ~NOTFOUND","--no-proxy-server"])
        try:
            worker = ctx.service_workers[0] if ctx.service_workers else ctx.wait_for_event("serviceworker")
            url = worker.url.rsplit("/",1)[0] + "/popup.html"
            # Mirror the user's Load unpacked setup in this disposable profile.
            # A command-line-only fixture is otherwise disabled by Chrome
            # when Reload converts it to a normal developer extension.
            manager = ctx.new_page()
            manager.goto("chrome://extensions/")
            dev_mode = manager.locator("#devMode")
            if dev_mode.get_attribute("aria-checked") != "true":
                dev_mode.click()
            manager.locator('#devMode[aria-checked="true"]').wait_for(timeout=5000)
            if not focus:
                old = ctx.new_page()
                old.set_default_timeout(6000)
                old.goto(url)
                old.locator("#connection[data-state=online]").wait_for()
                assert old.locator("#update").is_hidden()
                assert old.evaluate("chrome.runtime.getManifest().version") == "0.3.1"
            worker.evaluate("chrome.storage.local.set({capture:false,captureMinMB:5})")
            manifest["version"] = version
            file.write_text(json.dumps(manifest),encoding="utf-8")
            if focus:
                # A real window focus event should suffice without opening the toolbar.
                worker.evaluate("""async version => {
                    chrome.runtime.sendNativeMessage = async () => ({ok:true, version});
                    await chrome.windows.create({url:'about:blank', focused:true});
                }""", version)
            else:
                old.reload()
                old.locator("#connection[data-state=online]").wait_for()
                old.wait_for_timeout(1600)
                assert old.locator("#update").is_hidden()
                assert worker.evaluate("updateTarget") == version
                assert old.evaluate("chrome.runtime.getManifest().version") == "0.3.1"
                # Closing the popup must not discard a one-shot download exception.
                worker.evaluate("chrome.storage.session.set({keepNext:true})")
                old.close()
                manager.wait_for_timeout(2500)
                assert worker.evaluate("chrome.runtime.getManifest().version") == "0.3.1"
                assert worker.evaluate("chrome.storage.session.get('keepNext')") == {"keepNext":True}
                worker.evaluate("chrome.storage.session.remove('keepNext')")
            # Chrome can restart the existing worker target in place. A fresh
            # popup at the original ID must report the new runtime version.
            manager.locator("extensions-item").filter(has_text=version).wait_for(timeout=8000)
            current = ctx.new_page()
            current.goto(url)
            current.locator("#connection[data-state=online]").wait_for(timeout=6000)
            assert current.evaluate("chrome.runtime.getManifest().version") == version
            prefs = current.evaluate("chrome.storage.local.get(['capture','captureMinMB'])")
            assert prefs == {"capture":False, "captureMinMB":5}, prefs
            assert current.locator("#update").is_hidden()
            trigger = "browser focus" if focus else "popup close and one-shot exception"
            print(f"Automatic update passed on {trigger}. ID and preferences preserved.")
        finally:
            ctx.close()


if __name__ == "__main__":
    run()
    run(focus=True)
