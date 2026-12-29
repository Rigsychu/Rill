"""Check virtualized navigation and queue persistence in the isolated debug app."""

import shutil
import time

from desktop_driver import ROOT, app
from desktop_priority import disposable_folder
from playwright.sync_api import expect


def check_row(row, index):
    # The count alone says nothing about which slice of the list is rendered.
    expect(row).to_have_attribute("aria-setsize", "1000")
    expect(row).to_have_attribute("aria-posinset", str(index + 1))
    expect(row).to_have_attribute("data-status", "paused")
    expect(row.locator(".file-name")).to_have_text(f"Archive-{index:04}.zip")
    expect(row).to_be_in_viewport()
    identity = row.get_attribute("data-id")
    assert identity
    return identity


def check_start(page):
    expect(page.locator("#count")).to_have_text("1000", timeout=20000)
    expect(page.locator("#sort span")).to_have_text("Queue order")
    # Don't scroll or focus here. If a restored viewport starts midway down
    # the queue, report its actual offset rather than masking the problem.
    expect(page.locator("#rows")).to_have_js_property("scrollTop", 0)
    rows = page.locator("#rows > .item")
    identity = check_row(rows.first, 0)
    assert 0 < rows.count() < 80
    return identity


def navigate(page, key, index):
    for _ in range(30):
        page.keyboard.press(key)
    focused = page.locator("#rows > .item.chosen:focus")
    identity = check_row(focused, index)
    expect(focused.locator('input[type="checkbox"]')).to_be_checked()
    expect(page.locator("#selected")).to_have_text("1 selected")
    return identity


def run():
    with disposable_folder() as folder:
        root = folder / "state"
        exe = shutil.copyfile(ROOT / "target/debug/Rill.exe", folder / "Rill.exe")
        with app(root, exe=exe, hidden=True) as (page, errors):
            loc = page.locator
            page.set_default_timeout(20000)
            loc("#new").click()
            batch = "\n".join(f"https://example.invalid/media/Archive-{i:04}.zip" for i in range(1000))
            loc("#urls").evaluate("""(field, batch) => {
                field.value = batch;
                field.dispatchEvent(new Event('input'));
                field.blur();
            }""", batch)
            loc("#save-to").fill(str(folder / "files"))
            loc("#start").select_option("paused")
            before = time.perf_counter()
            loc("#accept").click()
            loc("#dialog").wait_for(state="hidden")
            first_id = check_start(page)
            elapsed = time.perf_counter() - before
            print("1000 paused jobs", round(elapsed * 1000), "ms", loc(".item").count(),
                  "rows", loc("*").count(), "elements", flush=True)
            loc("#rows").evaluate("e => { e.scrollTop = e.scrollHeight; }")
            last = loc("#rows > .item").last
            last_id = check_row(last, 999)
            last.locator(".checkcell").click()
            expect(loc("#selected")).to_have_text("1 selected")
            page.keyboard.press("Control+a")
            expect(loc("#selected")).to_have_text("1000 selected")
            page.keyboard.press("Escape")
            loc("#search").fill("Archive-0741")
            expect(loc("#count")).to_have_text("1")
            expect(loc("#rows .file-name")).to_have_text("Archive-0741.zip")
            loc("#search").fill("")
            assert check_start(page) == first_id
            loc("#rows > .item").first.focus()
            focused_id = navigate(page, "ArrowDown", 30)
            assert not errors, errors

        with app(root, exe=exe, hidden=True) as (page, errors):
            assert check_start(page) == first_id
            rows = page.locator("#rows > .item")
            rows.first.focus()
            assert navigate(page, "ArrowDown", 30) == focused_id
            assert navigate(page, "ArrowUp", 0) == first_id
            page.locator("#rows").evaluate("e => { e.scrollTop = e.scrollHeight; }")
            assert check_row(rows.last, 999) == last_id
            rows.last.focus()
            navigate(page, "ArrowUp", 969)
            assert rows.count() < 80
            assert not errors, errors
        print("Large queue OK. Saved identities and navigation at both ends survived relaunch.")


if __name__ == "__main__":
    run()
