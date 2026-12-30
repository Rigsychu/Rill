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


def check_moves(page):
    # Inspecting a row does not check it. Reordering it must retain focus so
    # the next Alt+Arrow still moves the same file, even after a DOM reorder.
    rows = page.locator("#rows > .item")
    row = rows.filter(has_text="Archive-0003.zip")
    row.locator(".file").click()
    for key, position in [("Up", 3), ("Up", 2), ("Down", 3), ("Down", 4)]:
        page.keyboard.press("Alt+Arrow" + key)
        expect(row).to_have_attribute("aria-posinset", str(position))
        expect(row).to_be_focused()
        expect(row.locator("input")).not_to_be_checked()
    page.keyboard.press("Shift+F10")
    page.keyboard.press("End")
    expect(page.locator("#menu button.remove")).to_be_focused()
    page.keyboard.press("Escape")
    expect(row).to_be_focused()


def check_compact_tabs(page):
    # Exercise all seven status tabs with three-digit counts. This synthetic
    # snapshot never starts transfers or changes the queue on disk.
    page.evaluate("""() => {
        const states = ['paused','downloading','failed','scheduled','queued','completed'];
        const jobs = Array.from({length: 1000}, (_, i) => ({
            id: 'job-' + i, name: i + '.zip', url: 'https://example.invalid/' + i,
            folder: 'C:/Temp', status: states[i % states.length], category: 'archives',
            total: 1000, done: 100, speed: 0, parts: [], created: i
        }));
        window.rill.state({revision: 100000, jobs, settings: {folder: 'C:/Temp', theme: 'dark', limit: 0}});
    }""")
    expect(page.locator('.item[data-status=scheduled] .main-action').first).to_have_accessible_name("Start now")
    expect(page.locator('.item[data-status=failed] .main-action').first).to_have_accessible_name("Retry")
    for width in [820, 961, 1101, 1160]:
        page.set_viewport_size({"width": width, "height": 560})
        expect(page.locator("#library button:visible")).to_have_count(7)
        assert page.evaluate("""() => {
            const library = document.getElementById('library');
            const sort = document.getElementById('sort');
            return library.scrollWidth <= library.clientWidth + 1 &&
                library.lastElementChild.offsetTop === library.firstElementChild.offsetTop &&
                library.lastElementChild.getBoundingClientRect().right <= sort.getBoundingClientRect().left;
        }"""), width


def check_live_sort(page):
    # A speed update can move a focused row ahead of a sibling without a
    # queue command. Keep the exact control, including a row's action button.
    loc = page.locator
    loc('[data-sort="speed"]').click()
    first = loc('#rows .item').first
    row = loc('.item[data-id="job-1"]')
    button = row.locator(".more")

    def update(index, speed):
        page.evaluate("""([index, speed]) => window.rill.state({
            revision: 100000, updates: [{id: 'job-' + index, speed}]
        })""", [index, speed])

    button.focus()
    update(1, 100)
    expect(first).to_have_attribute("data-id", "job-1")
    expect(button).to_be_focused()
    update(7, 200)
    expect(first).to_have_attribute("data-id", "job-7")
    expect(button).to_be_focused()
    row.focus()
    update(1, 300)
    expect(first).to_have_attribute("data-id", "job-1")
    expect(row).to_be_focused()
    # The row must not reclaim focus after it leaves the filtered list.
    loc('[data-view="active"]').click()
    row.focus()
    page.evaluate("""() => window.rill.state({
        revision: 100000, updates: [{id: 'job-1', status: 'paused', speed: 0}]
    })""")
    expect(row).to_have_count(0)
    expect(loc("#rows :focus")).to_have_count(0)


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
            check_moves(page)
            loc("#rows").evaluate("e => { e.scrollTop = e.scrollHeight; }")
            last = loc("#rows > .item").last
            last_id = check_row(last, 999)
            last.locator(".checkcell").click()
            expect(loc("#selected")).to_have_text("1 selected")
            page.keyboard.press("Control+a")
            expect(loc("#selected")).to_have_text("1000 selected")
            page.keyboard.press("Escape")
            loc("#search").fill("Archive-07")
            expect(loc("#count")).to_have_text("100")
            expect(loc("#rows")).to_have_js_property("scrollTop", 0)
            expect(loc("#rows .file-name").first).to_have_text("Archive-0700.zip")
            loc("#rows").evaluate("e => { e.scrollTop = e.scrollHeight; }")
            expect(loc("#rows .file-name").last).to_have_text("Archive-0799.zip")
            loc("#unsearch").click()
            assert check_start(page) == first_id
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
            page.keyboard.press("Shift+F10")
            page.get_by_role("menuitem", name="Move to top").click()
            expect(rows.first.locator(".file-name")).to_have_text("Archive-0969.zip")
            expect(rows.first).to_be_focused()
            expect(rows.first).to_be_in_viewport()
            page.keyboard.press("Escape")
            check_compact_tabs(page)
            check_live_sort(page)
            assert not errors, errors
        print("Large queue OK. Saved identities and navigation at both ends survived relaunch.")


if __name__ == "__main__":
    run()
