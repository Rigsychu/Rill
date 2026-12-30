"""Exercise actual X/YouTube buttons with a registered bridge in a disposable profile.

Use after installing a release. Requires a matching debug app for the WebView2
fixture. A throttled loopback transfer holds the only slot for the whole test.
No real media, live pages, personal browser profiles or actual queue are used.
"""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from chromium_handoff import ID, KEYS, ORIGINS, present
from chromium_hover import Controls, OPTIONS, X, YOUTUBE, fixtures
from desktop_driver import ROOT, app, fixture, sync_playwright
from playwright.sync_api import Error as BrowserError


def click_media(base, mode, browser):
    state = base / "queue"
    assert (state / "instance.lock").is_file() and (state / "queue.json").is_file()
    assert base.name.startswith("rill-posts-") and state.is_relative_to(base)
    hosts = [present(k) for k in KEYS]
    assert hosts[0] and len(set(hosts)) == 1
    native = json.loads(Path(hosts[0]).read_text("utf-8"))
    assert native["allowed_origins"] == ORIGINS
    extension = Path(native["path"]).with_name("extension")
    staged = shutil.copytree(extension, base / "fixture", ignore=shutil.ignore_patterns("_metadata"))
    path = staged / "manifest.json"
    manifest = json.loads(path.read_text("utf-8"))
    assert manifest["name"] == "Rill" and "nativeMessaging" in manifest["permissions"]
    # No permission dialog in a headless profile. Both the local examples and
    # their image/video requests are intercepted by fixtures() or blocked.
    manifest["host_permissions"] = manifest["optional_host_permissions"]
    path.write_text(json.dumps(manifest), encoding="utf-8")
    if mode != "normal":
        assert (staged / "delivery.js").is_file(), "Install a receipt-capable edition first"
        fn = staged/"worker.js"
        # Drop only one native reply. Keep the real transport and Rust receipt.
        fn.write_text("""
const transport = chrome.runtime.sendNativeMessage.bind(chrome.runtime);
let once = true;
chrome.runtime.sendNativeMessage = async (host, request) => {
  if (request.action === "media" && once) {
    once = false;
    if (DROP_AFTER_WRITE) await transport(host, request);
    throw new Error("Disconnected");
  }
  return transport(host, request);
};
""".replace("DROP_AFTER_WRITE", json.dumps(mode == "lost-reply")) + fn.read_text("utf-8"), encoding="utf-8")
    env = {**os.environ, "RILL_DATA_DIR": str(state), "NO_PROXY": "127.0.0.1,localhost"}
    extra = {"channel":"chromium"}
    if browser == "helium":
        exe = Path(os.environ["LOCALAPPDATA"])/"imput/Helium/Application/chrome.exe"
        assert exe.is_file()
        extra = {"executable_path": str(exe)}
    with sync_playwright() as pw:
        ctx = pw.chromium.launch_persistent_context(str(base/"browser"), headless=True, offline=True,
                viewport={"width":880, "height":860}, accept_downloads=False,
                reduced_motion="reduce", env=env, **extra,
                args=[f"--load-extension={staged}",f"--disable-extensions-except={staged}",
                      "--headless=new","--disable-background-networking","--disable-component-update",
                      "--no-proxy-server","--host-resolver-rules=MAP * ~NOTFOUND"])
        try:
            popup = ctx.new_page()
            popup.set_default_timeout(8500)
            popup.goto(f"chrome-extension://{ID}/popup.html")
            popup.locator("#connection[data-state=online]").wait_for()
            assert (state/"browser-contact").is_file()
            popup.locator("#pageButtons:enabled").click()
            popup.locator("#scope-all:enabled").click()
            popup.locator("#scope-all[aria-pressed=true]:enabled").wait_for()
            cdp = ctx.new_cdp_session(popup)
            states = {}
            def record(event):
                for item in event["versions"]:
                    if item["scriptURL"] == f"chrome-extension://{ID}/worker.js":
                        states[item["versionId"]] = item["runningStatus"]
            cdp.on("ServiceWorker.workerVersionUpdated", record)
            cdp.send("ServiceWorker.enable")
            # Reuse the already initialized blank tab. Helium may otherwise
            # finish its opening navigation after the first fixture request.
            page = next(p for p in ctx.pages if p != popup)
            page.set_default_timeout(7500)
            fixtures(page)
            controls = Controls(page)
            for index, url in enumerate((X, YOUTUBE)):
                try:
                    page.goto(url)
                except BrowserError as error:
                    # Helium can finish an internal about:blank navigation a
                    # second time as a fresh profile initializes. No click or
                    # native message has happened at this point.
                    if browser != "helium" or index or page.url != "about:blank" or "net::ERR_ABORTED" not in str(error):
                        raise
                    page.wait_for_load_state("load")
                    page.goto(url)
                if index == 0:
                    page.reload()
                page.bring_to_front()
                label = controls.hover_video()
                if index == 1:
                    # Let a content script wake a completely stopped worker.
                    assert "running" in states.values()
                    for version, status in list(states.items()):
                        if status == "running":
                            cdp.send("ServiceWorker.stopWorker", {"versionId":version})
                    for _ in range(60):
                        if "stopped" in states.values():
                            break
                        page.wait_for_timeout(50)
                    assert "stopped" in states.values()
                point = controls.click(label)
                page.mouse.click(*point)
                controls.box("Added to queue", "trigger")
                assert OPTIONS in controls.names()
        finally:
            ctx.close()


def run(mode, browser):
    with tempfile.TemporaryDirectory(prefix="rill-posts-",ignore_cleanup_errors=True) as tmp, fixture() as server:
        base = Path(tmp)
        state = base/"queue"
        state.mkdir()
        files = base/"files"
        files.mkdir()
        (state/"queue.json").write_text(json.dumps({"jobs":[],"settings":{
            "folder":str(files),"concurrent":1,"limit":16384,"connections":1,"auto_resume":False}}),encoding="utf-8")
        with app(state) as (window,errors):
            window.locator("#new").click()
            window.locator("#urls").fill(server.base_url + "/slow/hold.bin?size=8388608&delay=100")
            window.locator("#accept").click()
            window.locator(".item[data-status=downloading]").wait_for()
            proc = subprocess.run([sys.executable,"-X","utf8","-B",str(Path(__file__).resolve()),
                                   "--child",str(base),"--mode",mode,"--browser",browser],
                                  timeout=55,creationflags=subprocess.CREATE_NO_WINDOW,
                                  capture_output=True,encoding="utf-8",errors="replace")
            assert not proc.returncode, (proc.returncode, proc.stdout, proc.stderr)
            waiting = window.locator(".item[data-status=queued]")
            waiting.nth(1).wait_for(timeout=8000)
            window.wait_for_timeout(450)
            assert waiting.count() == 2 and window.locator(".item").count() == 3
            assert waiting.filter(has_text="X clip").count() == 1
            assert waiting.filter(has_text="YouTube clip").count() == 1
            assert not errors,errors
        assert not list(files.glob("*.mp4"))
        print(f"{browser}, {mode}: X and YouTube queued exactly once, including a tab refresh, double clicks and a worker restart.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", choices=("normal","lost-reply","disconnected"),default="normal")
    parser.add_argument("--browser", choices=("chromium","helium"),default="chromium")
    parser.add_argument("--child", type=Path)
    args = parser.parse_args()
    if args.child:
        click_media(args.child, args.mode, args.browser)
    else:
        run(args.mode, args.browser)
