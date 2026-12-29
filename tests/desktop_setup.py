"""Exercise browser setup in a hidden, disposable debug WebView2.

Run python -X utf8 -B tests/desktop_setup.py after building the debug desktop.
All setup, integration and clipboard requests stay inside this page.
"""

import os
import tempfile
import time
from pathlib import Path
from unittest.mock import patch

from desktop_driver import ROOT, app


FOLDER = r"C:\Rill Test\extension"
FAILURE = "The browser bridge could not be enabled."

# Wry freezes window.ipc. Intercept its WebView2 dispatch *in this document*
# and prove the whole path from ipc.postMessage before permitting any clicks.
# Never pass an app request through. Only desktop_driver's fixed quit is real.
INSTALL = r"""() => {
    const ipc = window.ipc, bridge = window.chrome.webview;
    const native = bridge.postMessage.bind(bridge);
    const token = {}, calls = [], blocked = [];
    const links = {native: false, protocol: false, connected: false, media: true, extension: null};
    let pending = null;
    function intercept(raw) {
        const message = JSON.parse(raw);
        const {cmd, id} = message;
        if (cmd === "__setup_probe__") return token;
        if (cmd === "window" && message.action === "quit")
            return native('{"cmd":"window","action":"quit"}');
        calls.push(message);
        const reply = value => queueMicrotask(() => window.rill.reply({id, value}));
        if (cmd === "integrations") return reply({...links});
        if (cmd === "integration" && ["native", "protocol"].includes(message.kind)) {
            links[message.kind] = message.enabled;
            return reply({...links});
        }
        if (cmd === "copy") return reply(null);
        if (cmd === "install_extension" && links.store) {
            if (Object.keys(message).sort().join() !== "cmd,id") throw new Error("Unexpected Store parameters");
            links.native = true;
            return reply({...links});
        }
        if (cmd === "setup_browser" && !pending && typeof message.edge === "boolean") {
            pending = message;
            return;
        }
        blocked.push(cmd);
        throw new Error("Unexpected test IPC: " + cmd);
    }
    Object.defineProperty(bridge, "postMessage", {
        value: intercept, configurable: false, writable: false,
    });
    function guard() {
        if (window.ipc !== ipc || window.chrome.webview.postMessage !== intercept ||
            ipc.postMessage('{"cmd":"__setup_probe__"}') !== token)
            throw new Error("Mock IPC unavailable. Refusing setup actions.");
    }
    guard();
    window.setupTest = {
        guard, calls, blocked,
        refresh(values) {
            guard();
            Object.assign(links, values);
            const index = calls.length;
            window.dispatchEvent(new Event("focus"));
            if (calls[index]?.cmd !== "integrations") throw new Error("Mock refresh not received");
        },
        finish(edge, error) {
            guard();
            if (pending?.edge !== edge) throw new Error("Unexpected setup target");
            const id = pending.id;
            pending = null;
            if (!error) links.native = true;
            window.rill.reply({id, value: null, error});
        },
    };
}"""


def exercise(page):
    loc = page.locator
    loc("#integrations[title]").wait_for()
    page.evaluate(INSTALL)
    page.set_viewport_size({"width": 1160, "height": 780})

    def click(selector):
        # Guard and activate the actual UI handler in the same JS task. A reload
        # or missing bridge must abort this step before any action is dispatched.
        target = loc(selector)
        target.wait_for()
        target.evaluate("el => { window.setupTest.guard(); el.click(); }")

    def refresh(**values):
        page.evaluate("v => setupTest.refresh(v)", values)

    def setup(*, edge, error=None):
        click("#setup-edge" if edge else "#setup-chrome")
        assert loc("#dialog-error").is_hidden()
        for control in ("#setup-chrome", "#setup-edge", "#bridge", "#copy-folder"):
            assert loc(control).is_disabled(), control
        page.evaluate("args => setupTest.finish(...args)", [edge, error])
        loc("#setup-chrome:enabled").wait_for()
        assert loc("#setup-edge").is_enabled() and loc("#bridge").is_enabled()
        if error:
            loc('#dialog-error[role="alert"]').wait_for()
            assert loc("#dialog-error").inner_text() == error
            assert "://extensions copied" not in loc("#setup-status").inner_text()
        else:
            expected = ("edge" if edge else "chrome") + "://extensions copied"
            loc('#setup-status[role="status"]').filter(has_text=expected).wait_for()
            loc("#bridge:checked").wait_for()
            assert loc("#dialog-error").is_hidden()

    refresh(extension=None)
    click("#integrations")
    assert loc("#dialog-title").inner_text() == "Browser extension"
    for control in ("#setup-chrome", "#setup-edge", "#copy-folder"):
        assert loc(control).is_disabled(), control
    assert "extension folder" in loc("#setup-status").inner_text()
    click("#cancel")

    refresh(extension=FOLDER, store=True)
    click("#integrations")
    assert loc("#install-extension").is_visible()
    assert not page.evaluate("setupTest.calls.some(m => m.cmd === 'install_extension')")
    click("#install-extension")
    loc("#bridge:checked").wait_for()
    assert page.evaluate("setupTest.calls.filter(m => m.cmd === 'install_extension').length") == 1
    assert loc("#setup-chrome").is_enabled() and loc("#setup-edge").is_enabled()
    assert "Add to Chrome" in loc("#setup-status").inner_text()
    click("#cancel")

    refresh(extension=FOLDER, store=True, native=False)
    click("#integrations")
    assert loc("#setup-chrome").is_enabled() and loc("#setup-edge").is_enabled()
    assert loc("#copy-folder").is_hidden()
    assert not loc("#bridge").is_checked()
    # Background WebView2 can suspend a dialog partway through its entrance animation.
    page.screenshot(path=str(ROOT / ".qa/extension-setup.png"), animations="disabled", timeout=5000)
    setup(edge=False)
    click(".manual-setup summary")
    assert loc(".manual-setup[open] .flex code").inner_text() == FOLDER
    click("#copy-folder")
    loc("#copy-folder").filter(has_text="Copied").wait_for()
    assert page.evaluate("setupTest.calls.filter(m => m.cmd === 'copy').map(m => m.text)") == [FOLDER]
    loc("#copy-folder").filter(has_text="Copy path").wait_for()
    setup(edge=True, error=FAILURE)
    setup(edge=True)

    click("#bridge")
    click("#protocol")
    assert not loc("#bridge").is_checked() and loc("#protocol").is_checked()
    assert page.evaluate("""setupTest.calls.filter(m => m.cmd === 'integration')
                          .map(m => [m.kind, m.enabled])""") == [["native", False], ["protocol", True]]
    assert page.evaluate("""setupTest.calls.filter(m => m.cmd === 'setup_browser')
                          .map(m => m.edge)""") == [False, True, True]
    refresh(native=True, connected=True)
    loc("#bridge-heading").filter(has_text="Extension detected").wait_for()
    loc("#linked").wait_for()
    click("#cancel")
    loc("#dialog").wait_for(state="hidden")
    assert page.evaluate("setupTest.blocked") == []
    assert loc(".item").count() == 0


def run():
    with tempfile.TemporaryDirectory(prefix="rill-setup-") as tmp:
        root = Path(tmp)
        profile = root / "WebView"
        with patch.dict(os.environ, {"WEBVIEW2_USER_DATA_FOLDER": str(profile)}):
            with app(root, initial="--welcome", hidden=True) as (page, errors):
                page.locator('#dialog-title').filter(has_text="Browser extension").wait_for()
                assert page.locator('#dialog').is_visible()
                page.locator('#cancel').click()
                page.evaluate("window.dispatchEvent(new Event('focus'))")
                page.wait_for_timeout(300)
                assert not page.locator('#dialog').is_visible()
                assert not errors, errors
            with app(root, hidden=True) as (page, errors):
                if page.url != "http://rill.localhost/" or not profile.is_dir():
                    raise RuntimeError("Expected the isolated debug WebView2.")
                exercise(page)
                assert not errors, errors
        time.sleep(0.5)  # Give the WebView2 subprocess time to release its temporary files.
    print("Browser setup UI passed. All setup and copy actions were mocked.")


if __name__ == "__main__":
    run()
