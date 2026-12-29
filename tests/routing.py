"""Exercise folder rules in an isolated Windows debug build with a loopback origin."""

import json
from pathlib import Path
import shutil
import tempfile

from desktop_driver import ROOT, app
from fixture import fixture, payload
from playwright.sync_api import expect


def check_picker(page, folder):
    # Use the real editor with a substitute chooser so a test never opens an
    # interactive system dialog. Cancel and a late reply must preserve typing.
    result = page.evaluate("""async path => {
        const panel = document.createElement("div");
        document.body.append(panel);
        const calls = [];
        let reply;
        try {
            const editor = RillRouting.mount(panel, [{category:"video", folder:path}], {
                categories:{video:"Videos"}, show:()=>{},
                chooseFolder: current => new Promise(resolve => {calls.push(current); reply = resolve})
            });
            const input = panel.querySelector(".rule-folder");
            const browse = panel.querySelector(".rule-browse");
            browse.click();
            reply(null);
            await Promise.resolve();
            const cancelled = input.value;
            browse.click();
            reply(path + "/Selected");
            await Promise.resolve();
            const picked = input.value;
            browse.click();
            input.value = path + "/Typed";
            reply(path + "/Late");
            await Promise.resolve();
            return {calls, cancelled, picked, saved:editor.result()[0].folder};
        } finally { panel.remove() }
    }""", str(folder))
    assert result == dict(calls=[str(folder), str(folder), str(folder) + "/Selected"],
                          cancelled=str(folder), picked=str(folder) + "/Selected",
                          saved=str(folder) + "/Typed"), result


def edit_rules(page, root):
    loc = page.locator
    page.set_viewport_size({"width": 820, "height": 560})
    loc("#settings").click()
    loc("#tab-general").press("ArrowRight")
    page.keyboard.press("ArrowRight")
    expect(loc("#panel-routing")).to_be_visible()
    expect(loc("#routing-empty")).to_be_visible()
    loc("#add-rule").press("Enter")
    expect(loc(".rule-host")).to_be_focused()
    loc("#tab-general").click()
    loc("#accept").click()
    expect(loc("#dialog-error")).to_contain_text("website")
    expect(loc(".rule-host")).to_be_focused()
    loc(".rule-host").fill("https://example.test/private?key=secret")
    loc("#accept").click()
    expect(loc("#dialog-error")).to_contain_text("website name")
    assert "secret" not in loc("#dialog-error").inner_text()
    loc(".rule-host").fill("127.0.0.1")
    loc(".rule-category").select_option("documents")
    loc(".rule-folder").fill("relative/path")
    loc("#accept").click()
    expect(loc(".rule-folder")).to_be_focused()
    loc(".rule-folder").fill(str(root / "Work"))

    for category, name in [("archives", "Packages"), ("images", "Pictures")]:
        loc("#add-rule").click()
        loc(".rule-category").last.select_option(category)
        loc(".rule-folder").last.fill(str(root / name))
    loc(".rule-enabled").last.press("Space")
    loc(".rule-folder").last.press("Alt+ArrowUp")
    expect(loc(".rule-category").nth(1)).to_have_value("images")
    expect(loc(".rule-folder").nth(1)).to_be_focused()
    loc(".rule-down").nth(1).press("Enter")
    expect(loc(".rule-category").last).to_have_value("images")
    expect(loc(".rule-up").last).to_be_focused()
    expect(loc(".rule-down").last).to_be_disabled()
    assert page.evaluate("""() => [...document.querySelectorAll(
        '.dialog-main,#panel-routing,.routing-rule,.rule-fields,.rule-destination'
    )].every(el => el.scrollWidth <= el.clientWidth + 1)""")
    loc("#accept").click()
    expect(loc("#dialog")).to_be_hidden()
    assert not (root / "Work").exists()
    loc("#settings").click()
    loc("#tab-routing").click()
    loc(".rule-remove").first.click()
    expect(loc(".rule-enabled").first).to_be_focused()
    loc("#cancel").click()


def run(root, origin):
    # Keep the shared Cargo target replaceable during the two launches.
    exe = shutil.copyfile(ROOT / "target/debug/Rill.exe", root / "Rill.exe")
    state = root / "state"
    state.mkdir()
    default = root / "Default"
    queue = state / "queue.json"
    queue.write_text(json.dumps({"settings": {"folder": str(default)}, "jobs": []}), encoding="utf-8")
    with app(state, exe=exe) as (page, errors):
        check_picker(page, default)
        edit_rules(page, root)
        assert not errors, errors

    saved = json.loads(queue.read_text("utf-8"))["settings"]["rules"]
    assert saved == [
        dict(host="127.0.0.1", category="documents", folder=str(root / "Work"), enabled=True),
        dict(host="", category="archives", folder=str(root / "Packages"), enabled=True),
        dict(host="", category="images", folder=str(root / "Pictures"), enabled=False),
    ], saved

    with app(state, exe=exe) as (page, errors):
        loc = page.locator
        loc("#settings").click()
        loc("#tab-routing").click()
        expect(loc(".routing-rule")).to_have_count(3)
        expect(loc(".rule-enabled").last).not_to_be_checked()
        loc("#cancel").click()

        def download(names, count, manual=None):
            loc("#new").click()
            loc("#urls").fill("\n".join(f"{origin.base_url}/file/{name}?size=32017" for name in names))
            expect(loc("#use-rules")).to_be_checked()
            if manual == default:
                loc("#use-rules").uncheck()
            elif manual:
                loc("#save-to").fill(str(manual))
                expect(loc("#use-rules")).not_to_be_checked()
            loc("#accept").click()
            expect(loc("#dialog")).to_be_hidden()
            expect(loc(".item[data-status=completed]")).to_have_count(count, timeout=15000)

        download(["brief.pdf", "files.zip", "image.png"], 3)
        download(["ordinary.pdf"], 4, default)
        download(["manual.zip"], 5, root / "Manual")
        for relative in ("Work/brief.pdf", "Packages/files.zip", "Default/image.png",
                         "Default/ordinary.pdf", "Manual/manual.zip"):
            assert (root / relative).read_bytes() == payload(32017), relative
        assert not (root / "Pictures").exists()
        assert not errors, errors
    print("Folder rules passed in WebView2, including ordering, picker, restart, mixed batches and manual overrides.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="rill-routing-", ignore_cleanup_errors=True) as tmp, fixture() as server:
        run(Path(tmp), server)
