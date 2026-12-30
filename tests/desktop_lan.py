"""Exercise the Rill LAN menu and modal with isolated WebView2 state.

The Rust LAN tests cover real sockets. This fixture never uses the clipboard,
native pickers, network or download folder. Run after a debug desktop build.
"""
import os
from unittest.mock import patch

from desktop_driver import app
from desktop_priority import disposable_folder
from playwright.sync_api import expect


INSTALL = r"""() => {
    const bridge = window.chrome.webview;
    const send = bridge.postMessage.bind(bridge);
    const calls = [], token = {};
    const file = {name: "<img src=x onerror=unsafe()>.bin", size: 65536, sha256: "a".repeat(64)};
    const offer = {phase: "sharing", file, session: "A", invite: "private-example",
                   done: 0, expires: Date.now()/1000 + 1799};
    let state = {phase: "idle"};
    const dispatch = raw => {
        const msg = JSON.parse(raw);
        const {cmd, action, id} = msg;
        if (cmd === "__lan_test") return token;
        if (cmd === "window" && action === "quit") return send(raw);
        const reply = (value, error) => queueMicrotask(() => window.rill.reply({id, value, error}));
        if (cmd === "integrations") return reply({});
        if (cmd === "lan" && action === "status") return reply({...state});
        calls.push(msg);
        if (cmd === "pick_lan") {
            state = {phase: "selected", session: "A", name: file.name, size: file.size,
                     addresses: ["192.168.1.8", "10.0.0.2"]};
        } else if (cmd === "copy" && msg.text === offer.invite) {
            return reply(null);
        } else if (cmd === "choose_folder") {
            return reply("test-folder");
        } else if (cmd === "lan" && action === "pair") {
            if (msg.invite !== "test-invite") return reply(null, "Invalid invitation");
            state = {phase: "paired", file, session: "B"};
        } else if (cmd === "lan" && msg.session === state.session) {
            if (action === "share" && msg.address === "10.0.0.2") state = {...offer};
            else if (action === "receive" && msg.folder === "test-folder")
                state = {...state, phase: "receiving", done: 16384};
            else if (action === "pause") state.phase = "paused";
            else if (action === "resume") state.phase = "receiving";
            else if (action === "stop") state = {phase: "idle"};
            else throw Error("Unexpected LAN action");
        } else throw Error("Unexpected IPC");
        reply(null);
    };
    Object.defineProperty(bridge, "postMessage", {value: dispatch, configurable: false, writable: false});
    window.lanTest = {
        guard() {
            if (window.ipc.postMessage('{"cmd":"__lan_test"}') !== token) throw Error("Missing LAN fixture");
        },
        calls,
        claim() { state = {...state, paired: true, invite: null}; },
        finish() { state = {...state, phase: "saved", saved: "test-folder/received.bin"}; },
    };
    lanTest.guard();
}"""


def exercise(page):
    loc = page.locator
    page.evaluate(INSTALL)
    page.set_viewport_size({"width": 820, "height": 560})

    def click(selector):
        node = loc(selector)
        expect(node).to_be_visible()
        expect(node).to_be_enabled()
        node.evaluate("el => { window.lanTest.guard(); el.click(); }")

    def open_lan():
        loc("#options").click()
        loc("#menu button").filter(has_text="Rill LAN").click()
        expect(loc("#dialog-title")).to_have_text("Rill LAN")

    open_lan()
    expect(loc("#lan-pick")).to_be_visible()
    assert page.evaluate("lanTest.calls.length") == 0
    click("#lan-pick")
    expect(loc("#lan-name")).to_contain_text("<img")
    expect(loc("#lan-details img")).to_have_count(0)
    expect(loc("#lan-invitation")).to_be_hidden()
    loc("#lan-network").select_option("10.0.0.2")
    click("#lan-share")
    expect(loc("#lan-invite")).to_have_value("private-example")
    expect(loc("#lan-invite")).to_have_attribute("type", "password")
    assert not page.evaluate("lanTest.calls.some(m => m.cmd === 'copy' || 'path' in m)")
    click("#lan-copy")
    expect(loc("#lan-copy")).to_have_text("Copied")
    click("#cancel")
    open_lan()
    expect(loc("#lan-invitation")).to_be_visible()
    page.evaluate("lanTest.claim()")
    expect(loc("#lan-invite")).to_have_value("")
    expect(loc("#lan-invitation")).to_be_hidden()
    click("#lan-stop")
    loc("#lan-code").fill("wrong")
    click("#lan-pair")
    expect(loc("#dialog-error")).to_have_text("Invalid invitation")
    loc("#lan-code").fill(" test-invite ")
    click("#lan-pair")
    expect(loc("#lan-code")).to_have_value("")
    expect(loc("#lan-checksum")).to_contain_text("a" * 64)
    assert not page.evaluate("lanTest.calls.some(m => m.cmd === 'choose_folder')")
    click("#lan-action")
    expect(loc("#lan-action")).to_have_text("Pause")
    expect(loc("#lan-progress")).to_have_js_property("value", 16384)
    click("#lan-action")
    expect(loc("#lan-action")).to_have_text("Resume")
    click("#lan-action")
    expect(loc("#lan-action")).to_have_text("Pause")
    page.evaluate("lanTest.finish()")
    expect(loc("#lan-summary")).to_contain_text("SHA-256 verified")
    expect(loc("#lan-path")).to_have_text("test-folder/received.bin")
    click("#lan-stop")
    expect(loc("#lan-pick")).to_be_visible()
    click("#cancel")
    assert page.evaluate("lanTest.calls.map(m => m.action || m.cmd)") == [
        "pick_lan", "share", "copy", "stop", "pair", "pair", "choose_folder",
        "receive", "pause", "resume", "stop",
    ]


def run():
    with disposable_folder() as root:
        with patch.dict(os.environ, {"WEBVIEW2_USER_DATA_FOLDER": str(root / "WebView")}):
            with app(root / "state", hidden=True) as (page, errors):
                page.locator("#integrations[title]").wait_for()
                exercise(page)
                assert not errors, errors
    print("Rill LAN UI passed with mock pairing and file controls.")


if __name__ == "__main__":
    run()
