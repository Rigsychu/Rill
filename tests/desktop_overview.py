"""Check the desktop overview, live connection bars and restored icon styles."""
import json
import re

from desktop_driver import app, fixture, screenshot
from desktop_priority import disposable_folder
from desktop_themes import appearance, save
from playwright.sync_api import expect


def expect_icons(page, style):
    badges = page.locator(".item .file-badge, #types .file-badge, #inspect-icon")
    assert badges.count() > 0
    assert badges.evaluate_all("""(badges, style) => badges.every(b => {
        const href = b.querySelector("use").getAttribute("href");
        const symbol = document.getElementById(href.slice(1));
        return b.dataset.art === style && href === "#art-" + style + "-" + b.dataset.shape &&
            symbol?.tagName === "symbol" && symbol.childElementCount > 0;
    })""", style)


def expect_layout(page):
    overflow = page.evaluate("""() => {
        const boxes = 'main,#sidebar,.sidebar-links,header,.strip,#overview,.chart-key,.views,#library,#picked,#workspace,.columns,.item,#inspector,footer';
        return [...document.querySelectorAll(boxes)].filter(e => e.scrollWidth > e.clientWidth + 1)
            .map(e => [e.id || e.className, e.clientWidth, e.scrollWidth]);
    }""")
    assert not overflow, overflow
    assert page.evaluate("""() => {
        const box = s => document.querySelector(s).getBoundingClientRect();
        const side = box('#sidebar'), queue = box('#workspace');
        const controls = ['#new', '#categories', '#inspector', '#integrations', '#check-updates', '#settings'].map(box);
        return side.left === 0 && side.right <= queue.left && side.height === queue.height &&
            controls.every((r, i) => r.width > 0 && r.left >= side.left && r.right <= queue.left &&
                !(!i && r.top < 0) && (i === 0 || r.top >= controls[i-1].bottom)) &&
            controls.at(-1).bottom <= innerHeight && controls.at(-1).bottom > innerHeight - 24;
    }""")


def run():
    with fixture() as server, disposable_folder() as tmp:
        root, dest = tmp / "state", tmp / "files"
        root.mkdir()
        dest.mkdir()
        # An existing installation has a saved theme, but no icon preference.
        settings = dict(theme="obsidian", folder=str(dest), connections=8, concurrent=2, retries=0)
        (root / "queue.json").write_text(json.dumps(dict(settings=settings, jobs=[])), encoding="utf-8")
        with app(root) as (page, errors):
            loc = page.locator

            def add(*links):
                loc("#new").click()
                loc("#urls").fill("\n".join(server.base_url + path for path in links))
                loc("#accept").click()
                expect(loc("#dialog")).to_be_hidden()

            add("/file/Reference.pdf?size=340421", "/file/Backdrop.webp?size=450021",
                "/file/Studio%20session.flac?size=1854302")
            expect(loc(".item[data-status=completed]")).to_have_count(3)
            expect(loc("#summary")).to_have_text("All downloads complete")
            expect_icons(page, "outline")
            expect_layout(page)
            screenshot(page, "overview-idle")

            add("/slow/Tidepool%20documentary%202160p.mp4?size=125000000&delay=50",
                "/slow/Studio%20archive.zip?size=95000000&delay=75")
            expect(loc(".item[data-status=downloading]")).to_have_count(2)
            loc(".item:has([data-shape=video]) .file").click()
            expect(loc("#inspect-name")).to_have_text("Tidepool documentary 2160p.mp4")
            expect(loc("#inspect-icon")).to_have_attribute("data-shape", "video")
            expect(loc("#file-series")).to_be_visible()
            expect(loc("#series-rate")).to_have_text(re.compile(r"[1-9].* [KM]B/s"), timeout=12000)
            page.wait_for_function("""() => {
                const bars = [...document.querySelectorAll('.channel i')];
                return bars.length > 1 && bars.every(b => getComputedStyle(b).display === 'block') &&
                    bars.some(b => parseFloat(getComputedStyle(b, '::before').width) > 0);
            }""")
            expect_icons(page, "outline")
            expect_layout(page)
            screenshot(page, "overview-obsidian")
            loc("#graph").press("ArrowLeft")
            expect(loc("#sample-time")).to_have_text("1s ago")
            page.set_viewport_size(dict(width=820, height=560))
            expect_layout(page)
            screenshot(page, "overview-compact")
            loc("#graph").press("Escape")
            expect(loc("#sample-time")).to_be_hidden()

            loc("#inspect-action").click()
            expect(loc("#inspect-action")).to_have_text("Resume")
            expect(loc(".item[data-status=paused] .main-action")).to_have_accessible_name("Resume")
            expect(loc(".item[data-status=downloading]")).to_have_count(1)
            expect(loc("#file-series")).to_be_hidden()
            loc("#inspect-action").click()
            expect(loc(".item[data-status=downloading]")).to_have_count(2)
            video = loc(".item:has([data-shape=video])")
            video.locator(".file").click()
            expect(loc("#picked")).to_be_hidden()
            page.keyboard.press("Control+Space")
            expect(loc("#selected")).to_have_text("1 selected")
            expect_layout(page)
            page.keyboard.press("Control+Space")
            expect(loc("#picked")).to_be_hidden()
            page.keyboard.press("Space")
            expect(video).to_have_attribute("data-status", "paused")
            expect(loc(".item[data-status=downloading]")).to_have_count(1)
            page.keyboard.press("Space")
            expect(video).to_have_attribute("data-status", "downloading")
            loc("#pause").click()
            expect(loc(".item[data-status=paused]")).to_have_count(2, timeout=12000)

            loc("#categories").click()
            loc("#types [data-kind=video]").click()
            expect(loc(".item")).to_have_count(1)
            loc("[data-view=completed]").click()
            expect(loc("#empty")).to_be_visible()
            expect(loc("#inspector")).to_be_hidden()
            loc("#empty-button").click()
            expect(loc(".item")).to_have_count(5)
            expect(loc("#inspector")).to_be_visible()

            appearance(page)
            expect(loc("input[name=file-icons][value=outline]")).to_be_checked()
            loc(".icon-choice:has([value=matte])").click()
            expect_icons(page, "matte")
            loc("#cancel").click()
            expect_icons(page, "outline")
            appearance(page)
            loc(".icon-choice:has([value=violet])").click()
            save(page, "obsidian")
            expect_icons(page, "violet")
            assert not errors, errors

        with app(root) as (page, errors):
            expect(page.locator("html")).to_have_attribute("data-theme", "obsidian")
            expect(page.locator(".item")).to_have_count(5)
            expect_icons(page, "violet")
            assert not errors, errors
    print("Overview passed. Live ranges, inspection, filtering, graph keyboard controls and icon preferences.")


if __name__ == "__main__":
    run()
