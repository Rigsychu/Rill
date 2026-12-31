"""Test updates in an isolated WebView2. Only --online checks public GitHub.
The package tests separately exercise real extraction, swap and rollback.
"""
import argparse
import json
from pathlib import Path
import tempfile
import tomllib

from desktop_driver import ROOT, app, fixture, screenshot
from playwright.sync_api import expect

VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]

# Keep changelog, queue, downloads and windowing real. Stub just the update
# transport so the UI tests can never install a package on the developer PC.
MOCK = r"""() => {
    const webview = window.chrome.webview, send = webview.postMessage.bind(webview);
    let request, pending;
    const token = '4'.repeat(64);
    const offer = {latest:'9.1.2', token, size:8*1024*1024, available:true,
        notes:'## New features\n- Faster queues\n- <img src=x onerror="window.unsafe=true">\n\n![skip](https://example.invalid/photo)'};
    const checks = [];
    Object.defineProperty(webview, 'postMessage', {value(raw) {
        const msg = JSON.parse(raw);
        if (msg.cmd === '__update_fixture') return token;
        if (msg.cmd === 'check_updates') { checks.push(msg); request = msg; return; }
        if (msg.cmd === 'open_release') {
            window.openedRelease = true;
            window.rill.reply({id:msg.id, value:null});
            return;
        }
        if (msg.cmd === 'install_update') {
            if (!msg.confirmed || msg.token !== token || pending) throw Error("Unexpected install");
            pending = msg;
            return;
        }
        if (msg.cmd === 'cancel_update') {
            window.rill.reply({id:pending.id, value:{canceled:true}});
            pending = null;
            return;
        }
        return send(raw);
    }});
    if (window.ipc.postMessage('{"cmd":"__update_fixture"}') !== token) throw Error("Missing mock");
    window.updateTest = {checks, offer,
        respond: (value, error) => window.rill.reply({id:request.id, value, error}),
        reject(error) { window.rill.reply({id:pending.id, error}); pending = null; },
        pending: () => pending,
    };
}"""


def exercise(page, online, installed_labs=False):
    loc = page.locator
    loc("#integrations[title]").wait_for()
    assert page.evaluate("Boolean(window.rillInstalledLabs)") == installed_labs
    label = f"Rill {VERSION}" + (" · Labs" if installed_labs else "")
    loc("#settings").click()
    expect(loc("#dialog .code").filter(has_text=label)).to_be_visible()
    loc("#cancel").click()
    page.set_viewport_size({"width": 820, "height": 560})
    loc("#options").click()
    loc("#menu button").filter(has_text="Changelog").click()
    expect(loc("#dialog-title")).to_have_text("Changelog")
    expect(loc("#release-history summary").first).to_have_text(f"{label} · Installed")
    expect(loc("#release-history summary").filter(has_text="Installed")).to_have_count(1)
    if installed_labs:
        expect(loc("#release-history .release-notes").first).to_contain_text("Adaptive")
    expect(loc("#release-history .release-notes").first).to_be_visible()
    expect(loc("#release-history summary").filter(has_text="Preview")).to_have_count(0)
    # A new release moves the older entries down without changing their notes.
    for version, text in [("0.7.3", "Adaptive"),
                          ("0.7.2", "Base64-encoded magnet links"), ("0.7.0", "Linux and macOS"),
                          ("0.6.3", "Internet Archive torrents"), ("0.6.2", "Adaptive connections"),
                          ("0.6.1", "Check for updates")]:
        release = loc("#release-history details").filter(has=loc("summary").filter(has_text=version)).last
        if not release.evaluate("item => item.open"):
            release.locator("summary").click()
        expect(release.locator(".release-notes")).to_be_visible()
        expect(release.locator(".release-notes")).to_contain_text(text)
    loc("#cancel").click()

    if online:
        loc("#check-updates").click()
        expect(loc("#update-headline")).to_have_text("You’re up to date", timeout=25000)
        expect(loc("#update-info")).to_contain_text(VERSION)
        expect(loc("#update-install")).to_be_hidden()
        screenshot(page, "updates-live")
        loc("#cancel").click()

    page.evaluate(MOCK)
    loc("#check-updates").click()
    expect(loc("#update-headline")).to_contain_text("Checking")
    page.evaluate("updateTest.respond(null, 'Could not reach GitHub.')")
    expect(loc("#update-retry")).to_be_visible()
    expect(loc("#update-info")).to_have_text("Could not reach GitHub.")
    loc("#update-retry").click()
    page.evaluate("updateTest.respond(updateTest.offer)")
    expect(loc("#update-headline")).to_have_text("Rill 9.1.2 is available")
    expect(loc("#update-notes h4")).to_have_text("New features")
    expect(loc("#update-notes li")).to_have_count(2)
    expect(loc("#update-notes img")).to_have_count(0)
    assert not page.evaluate("!!window.unsafe")
    expect(loc("#update-install")).to_be_enabled()
    assert not page.evaluate("!!updateTest.pending()")
    screenshot(page, "updates-available")
    loc("#update-install").click()
    assert page.evaluate("!!updateTest.pending()")
    page.evaluate("rill.updateProgress({done:19,total:100})")
    expect(loc("#update-headline")).to_contain_text("19%")
    loc("#cancel").click()
    expect(loc("#update-install")).to_be_enabled()
    loc("#update-install").click()
    page.evaluate("rill.updateProgress({installing:true})")
    expect(loc("#cancel")).to_be_disabled()
    page.keyboard.press("Escape")
    expect(loc("#dialog")).to_be_visible()
    page.evaluate("updateTest.reject('The previous version is still in place.')")
    expect(loc("#update-info")).to_contain_text("previous version")
    loc("#update-retry").click()
    page.evaluate("updateTest.respond({latest:'" + VERSION + "',available:false})")
    expect(loc("#update-headline")).to_have_text("You’re up to date")
    expect(loc("#update-info")).to_contain_text(label)
    if installed_labs:
        expect(loc("#update-info")).to_contain_text("GitHub’s latest release is " + VERSION)
    expect(loc("#release-history summary").first).to_be_visible()
    expect(loc("#update-install")).to_be_hidden()
    screenshot(page, "updates-current")
    loc("#cancel").click()

    # A system-managed installation offers the official release page and
    # never tries to replace package-manager files or request privileges.
    loc("#check-updates").click()
    page.evaluate("updateTest.respond({...updateTest.offer, token: undefined, managed:true})")
    expect(loc("#update-install")).to_have_text("Open GitHub release")
    expect(loc("#update-help")).to_contain_text("Rill-Linux-x64.deb")
    loc("#update-install").click()
    assert page.evaluate("openedRelease && !updateTest.pending()")
    loc("#cancel").click()

    # An outstanding check must never overwrite another dialog.
    loc("#check-updates").click()
    loc("#cancel").click()
    loc("#settings").click()
    page.evaluate("updateTest.respond(updateTest.offer)")
    expect(loc("#dialog")).to_have_attribute("data-modal", "settings")
    loc("#cancel").click()

    # A browser link awaiting review must survive an update download.
    loc("#check-updates").click()
    page.evaluate("updateTest.respond(updateTest.offer)")
    loc("#update-install").click()
    page.evaluate("rill.prefill('https://example.invalid/waiting.bin')")
    expect(loc("#dialog-wait")).to_be_visible()
    expect(loc("#update-install")).to_be_disabled()
    assert not page.evaluate("!!updateTest.pending()")
    loc("#cancel").click()
    expect(loc("#urls")).to_have_value("https://example.invalid/waiting.bin")
    loc("#cancel").click()


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--online", action="store_true")
    parser.add_argument("--installed-labs", type=Path, help="debug Rill built with RILL_LABS_PREVIEW=installed")
    args = parser.parse_args()
    with fixture() as server, tempfile.TemporaryDirectory(dir=ROOT / ".qa", ignore_cleanup_errors=True) as temp:
        root = Path(temp)
        (root / "queue.json").write_text(json.dumps(dict(settings=dict(folder=str(root)), jobs=[])), "utf-8")
        with app(root, exe=args.installed_labs or ROOT / "target/debug/Rill.exe") as (page, errors):
            exercise(page, args.online, args.installed_labs is not None)
            loc = page.locator
            loc("#new").click()
            loc("#urls").fill(server.base_url + "/slow/demo.bin?size=48000000&delay=50")
            loc("#accept").click()
            expect(loc(".item[data-status=downloading]")).to_have_count(1)
            loc("#check-updates").click()
            page.evaluate("updateTest.respond(updateTest.offer)")
            expect(loc("#update-install")).to_be_disabled()
            expect(loc("#update-idle")).to_be_visible()
            loc("#cancel").click()
            loc("#pause").click()
            expect(loc(".item[data-status=paused]")).to_have_count(1)
            assert not errors, errors
    print("Update dialog passed offline history, errors, retry, confirmation, cancellation, idle gating and late replies.")


if __name__ == "__main__":
    run()
