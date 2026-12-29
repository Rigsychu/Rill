"""Exercise the statistics dialog with synthetic, local snapshots and no transfers."""

import shutil

from desktop_driver import ROOT, app
from desktop_priority import disposable_folder
from playwright.sync_api import expect


def snapshot(page, jobs, theme="dark"):
    # Keep the fixture independent of the user's timezone and the test window's empty engine.
    page.evaluate("""({jobs, theme}) => {
        const now = Date.now();
        const rows = jobs.map(({age = 0, ...fields}, i) => ({
            id: "job-" + i, name: "item-" + i + ".pdf", folder: "C:/Downloads",
            url: "https://example.test/file", status: "completed", category: "documents",
            done: 1024, total: 1024, speed: 0, parts: [], connections: 0, created: now,
            finished: new Date(now).setDate(new Date(now).getDate() - age), ...fields
        }));
        window.rill.state({jobs: rows, revision: 10000, free: 1024, version: "0.0.0",
            settings: {folder: "C:/Downloads", theme, palette: {}, limit: 0}});
    }""", {"jobs": jobs, "theme": theme})


def exercise(page):
    loc = page.locator
    page.emulate_media(reduced_motion="reduce")

    def open_stats():
        loc("#options").click()
        page.get_by_role("menuitem", name="Download statistics", exact=True).click()
        expect(loc("#dialog")).to_have_attribute("data-modal", "stats")

    snapshot(page, [])
    open_stats()
    expect(loc("#stats-empty")).to_be_visible()
    expect(loc("#cancel")).to_be_focused()
    page.keyboard.press("Escape")
    expect(loc("#options")).to_be_focused()

    jobs = [
        {"url": "https://name:token@cdn.example.test:8443/private?secret=key"},
        {"age": 6, "done": 2048, "total": 2048, "category": "archives"},
        {"age": 29}, {"age": 89}, {"age": 90},
        {"status": "downloading", "finished": None, "done": 600},
    ]
    snapshot(page, jobs)
    loc("#search").fill("item-0")
    expect(loc("#count")).to_have_text("1")
    open_stats()
    expect(loc("#stats-list")).to_have_text("6 downloads in your list")
    expect(loc("#stats-count")).to_have_text("3")
    expect(loc("#stats-size")).to_have_text("4 KB")
    expect(loc("#stats-sources")).to_contain_text("cdn.example.test")
    assert all(word not in loc("#dialog").inner_html() for word in ("token", "private", "secret", "8443"))
    expect(page.get_by_role("radio", name="30 days")).to_be_focused()
    page.keyboard.press("ArrowLeft")
    expect(loc("#stats-count")).to_have_text("2")
    expect(loc("#stats-size")).to_have_text("3 KB")
    expect(loc("#stats-bars > span")).to_have_count(7)
    page.keyboard.press("Tab")
    page.keyboard.press("ArrowRight")
    expect(page.get_by_role("radio", name="Size", exact=True)).to_be_checked()
    expect(loc("#stats-peak")).to_have_text("2 KB")
    page.keyboard.press("Tab")
    bars = loc("#stats-bars")
    expect(bars).to_be_focused()
    page.keyboard.press("Home")
    expect(bars).to_have_attribute("aria-valuenow", "1")
    expect(loc("#stats-day")).to_contain_text("1 download · 2 KB")
    page.keyboard.press("ArrowRight")
    expect(loc("#stats-day")).to_contain_text("0 downloads · 0 B")
    page.keyboard.press("End")
    expect(bars).to_have_attribute("aria-valuenow", "7")
    loc('#stats-bars [data-day="0"]').hover()
    expect(bars).to_have_attribute("aria-valuenow", "1")
    page.keyboard.press("Tab")
    expect(loc(".stats-groups")).to_be_focused()

    # An ordinary progress poll must preserve the chart and selected day.
    page.evaluate("""() => {
        window.statsBar = document.querySelector('#stats-bars > span');
        window.rill.state({revision: 10000, updates: [{id: 'job-5', done: 850}], free: 1024});
    }""")
    assert page.evaluate("window.statsBar === document.querySelector('#stats-bars > span')")
    page.evaluate("""() => window.rill.state({revision: 10000, free: 1024,
        updates: [{id: 'job-5', status: 'completed', done: 1024, finished: Date.now()}]})""")
    expect(loc("#stats-count")).to_have_text("3")
    expect(bars).to_have_attribute("aria-valuenow", "1")
    page.get_by_role("radio", name="90 days").check()
    expect(loc("#stats-count")).to_have_text("5")
    expect(loc("#stats-bars > span")).to_have_count(90)
    expect(bars).to_have_attribute("aria-valuemax", "90")

    long_host = ".".join(["x" * 58] * 4)
    snapshot(page, [{"url": f"https://{long_host}/file"}, *jobs], "light")
    assert page.evaluate("""() => ['#dialog', '.dialog-main', '#stats-content', '.stats-groups']
        .every(s => { const e = document.querySelector(s); return e.scrollWidth <= e.clientWidth + 1; })""")
    snapshot(page, [{"status": "paused", "finished": None}])
    expect(loc("#stats-none")).to_be_visible()
    expect(bars).to_be_hidden()
    snapshot(page, [])
    expect(loc("#stats-empty")).to_be_visible()
    expect(loc("#stats-sources li")).to_have_count(0)
    loc("#cancel").click()
    expect(loc("#dialog")).to_be_hidden()
    expect(loc("#options")).to_be_focused()


if __name__ == "__main__":
    with disposable_folder() as folder:
        exe = shutil.copyfile(ROOT / "target/debug/Rill.exe", folder / "Rill.exe")
        with app(folder / "state", exe=exe) as (page, errors):
            exercise(page)
            assert not errors, errors
    print("Desktop statistics passed")
