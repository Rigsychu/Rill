"""Check the visible side of per-file notifications in a disposable WebView."""
import json
import re
import tempfile
from pathlib import Path

from desktop_driver import ROOT, app, fixture, screenshot
from desktop_themes import appearance, choose, save
from playwright.sync_api import expect


def check_meter(row):
    expect(row).to_have_attribute("data-status", "downloading")
    expect(row.locator(".phase .row-parts")).to_be_visible()
    expect(row.get_by_role("progressbar")).to_have_attribute(
        "aria-valuenow", re.compile(r"^[1-9]\d?$"), timeout=12000)
    # Read the painted segments and the accessible value in the same update.
    meter = row.evaluate("""row => {
        const phase = row.querySelector('.phase'), parts = phase.querySelector('.row-parts');
        const track = row.querySelector('.indicator'), cells = [...parts.children];
        const fractions = cells.map(cell => parseFloat(getComputedStyle(cell, '::before').width)
            / parseFloat(getComputedStyle(cell).width));
        return {
            text: phase.innerText.trim(), label: phase.querySelector('b').innerText,
            accessible: track.getAttribute('aria-valuetext'), decorative: parts.getAttribute('aria-hidden'),
            percent: parseFloat(track.firstElementChild.style.width),
            filled: 100 * fractions.reduce((a, b) => a + b, 0) / cells.length,
            fits: cells.length > 1 && [phase, parts, ...cells].every(e =>
                e.clientWidth > 0 && e.clientHeight > 0 &&
                e.scrollWidth <= e.clientWidth && e.scrollHeight <= e.clientHeight)
        };
    }""")
    assert meter["fits"] and meter["text"] == meter["label"], meter
    assert meter["decorative"] == "true" and meter["accessible"] == "Downloading · " + meter["label"], meter
    assert 0 < meter["filled"] < 100 and abs(meter["filled"] - meter["percent"]) < 0.15, meter


def check_colors(page, accent):
    page.wait_for_function("""accent => {
        const jobs = [...document.querySelectorAll('.item[data-tray]')];
        return jobs.length === 3 && jobs.some(j => j.dataset.tray === accent);
    }""", arg=accent)
    page.wait_for_function("""() => {
        const css = getComputedStyle(document.documentElement);
        const rgb = hex => 'rgb(' + hex.trim().slice(1).match(/../g).map(v => parseInt(v,16)).join(', ') + ')';
        const prop = name => rgb(css.getPropertyValue(name));
        const head = prop('--flow-b'), tail = prop('--flow-a');
        return [...document.querySelectorAll('.item[data-tray]')].every(row => {
            const style = (sel, pseudo) => getComputedStyle(row.querySelector(sel), pseudo);
            const glyph = row.querySelector('.file-glyph');
            const badge = style('.file-badge');
            const gradients = [style('.indicator div'), style('.row-parts i', '::before')];
            return glyph && badge.color === getComputedStyle(glyph).color &&
                glyph.querySelector("use").getAttribute("href").startsWith("#art-outline-") &&
                badge.backgroundImage.includes(rgb(row.dataset.tray)) &&
                style('.phase b').color === prop('--accent') &&
                gradients.every(s => s.backgroundImage.includes(head) && s.backgroundImage.includes(tail));
        });
    }""")


def run():
    with fixture() as source, tempfile.TemporaryDirectory(dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp:
        folder = Path(tmp)
        profile, dest = folder / "state", folder / "files"
        profile.mkdir()
        dest.mkdir()
        # These three files share a site. Give each a live range so we can
        # compare the three tray colors and partial progress at the same time.
        settings = {"folder": str(dest), "concurrent": 3, "connections": 3, "retries": 0}
        (profile / "queue.json").write_text(json.dumps({"jobs": [], "settings": settings}), encoding="utf-8")
        with app(profile) as (page, errors):
            loc = page.locator
            for target in (".brand", ".strip", ".title"):
                assert loc(target).first.evaluate("e => getComputedStyle(e).getPropertyValue('app-region')") == "drag"
            for target in ("#new", "#search", "#maxbutton"):
                assert loc(target).evaluate("e => getComputedStyle(e).getPropertyValue('app-region')") == "no-drag"

            loc("#new").click()
            names = ["Summer%20Session.mp4", "Blueprints.zip", "Atlas.pdf"]
            loc("#urls").fill("\n".join(f"{source.base_url}/slow/{name}?size={size}&delay={delay}"
                for name, size, delay in zip(names, [17243849, 38453902, 32821210], [43, 66, 93])))
            loc("#accept").click()
            expect(loc(".item[data-status=downloading][data-tray]")).to_have_count(3, timeout=12000)

            def colors():
                return loc(".item[data-tray]").evaluate_all(
                    "rows => Object.fromEntries(rows.map(e => [e.dataset.id, e.dataset.tray]))")

            def locate(job):
                page.evaluate("job => window.rill.locate(job)", job)

            initial = colors()
            assert len(set(initial.values())) == 3
            first, second, third = initial
            check_colors(page, "#4bd6ff")
            appearance(page)
            choose(page, "ember")
            check_colors(page, "#ff7a1f")
            ember = colors()
            assert initial.keys() == ember.keys() and len(set(ember.values())) == 3
            assert all(initial[k] != ember[k] for k in initial)
            loc("#cancel").click()
            check_colors(page, "#4bd6ff")
            assert colors() == initial
            appearance(page)
            choose(page, "ember")
            save(page, "ember")
            check_colors(page, "#ff7a1f")
            assert colors() == ember
            initial = ember
            loc(".item[data-tray] .file").first.click()
            loc("#inspect-details").click()
            expect(loc("#detail-progress")).to_be_visible()
            assert page.evaluate("""() => {
                const style = (sel, pseudo) => getComputedStyle(document.querySelector(sel),pseudo);
                return style('#detail-progress').color === style('.item .phase b').color &&
                    style('#parts>div>div').backgroundImage === style('.row-parts i','::before').backgroundImage &&
                    style('#dialog .file-badge').backgroundImage === style('.item .file-badge').backgroundImage;
            }""")
            screenshot(page, "ember-details")
            loc("#cancel").click()
            assert loc(".item[data-tray]").evaluate_all("""rows => rows.every(e => {
                const b = e.querySelector('.phase b');
                return b.textContent.endsWith('%') &&
                    getComputedStyle(b).getPropertyValue('--tray-color').trim() === e.dataset.tray;
            })""")
            loc("#sort").click()
            page.get_by_role("menuitemradio", name="Name", exact=True).click()
            assert colors() == initial
            loc("#search").fill("no match in this queue")
            expect(loc(".item")).to_have_count(0)
            locate(second)
            expect(loc(".item.chosen")).to_have_attribute("data-id", second)
            expect(loc(".item.chosen")).to_be_focused()
            expect(loc("#search")).to_have_value("")

            # A tray click shouldn't discard an in-progress edit.
            loc("#new").click()
            loc("#urls").fill("https://example.invalid/unfinished.zip")
            locate(first)
            locate(third)
            expect(loc("#urls")).to_have_value("https://example.invalid/unfinished.zip")
            loc("#cancel").click()
            expect(loc(".item.chosen")).to_have_attribute("data-id", third)
            expect(loc(".item.chosen")).to_be_focused()
            paused = loc(f'.item[data-id="{first}"]')
            check_meter(paused)
            screenshot(page, "tray-active")
            paused.locator(".main-action").click()
            expect(paused).to_have_attribute("data-status", "paused")
            expect(paused.locator(".phase .row-parts")).to_have_count(0)
            expect(paused.locator(".phase span")).to_have_text("Paused")
            expect(paused.get_by_role("progressbar")).to_have_attribute(
                "aria-valuetext", "Paused · " + paused.locator(".phase b").inner_text())
            expect(loc(".item[data-tray]")).to_have_count(2)
            assert colors() == {second: initial[second], third: initial[third]}
            paused.locator(".main-action").click()
            expect(loc(".item[data-tray]")).to_have_count(3)
            check_meter(paused)
            assert colors() == initial
            page.keyboard.press("Escape")
            loc("#pause").click()
            expect(loc(".item[data-status=paused]")).to_have_count(3)
            expect(loc(".item[data-tray]")).to_have_count(0)
            # Compare the actual queue's two status treatments in the same
            # window. The percentage and meter together should fit the space
            # taken by the checkmark and "Completed" text.
            loc("#new").click()
            loc("#urls").fill(source.base_url + "/file/done.txt?size=95")
            loc("#accept").click()
            expect(loc(".item[data-status=completed]")).to_have_count(1)
            paused.locator(".main-action").click()
            check_meter(paused)
            measured = page.evaluate("""() => {
                const live = document.querySelector('.item[data-status=downloading] .phase');
                const done = document.querySelector('.item[data-status=completed] .phase');
                const pct = live.querySelector('b'), text = done.querySelector('span');
                const bounds = el => el.getBoundingClientRect();
                const font = el => {
                    const s = getComputedStyle(el);
                    return [s.fontFamily, s.fontSize, s.fontWeight, s.lineHeight];
                };
                return {
                    progress: bounds(live).width,
                    completed: bounds(text).right - bounds(done.querySelector('svg')).left,
                    meterHeight: bounds(live.querySelector('.row-parts')).height,
                    iconHeight: bounds(done.querySelector('svg')).height,
                    pct: font(pct), label: font(text),
                };
            }""")
            assert abs(measured["progress"] - measured["completed"]) < 2, measured
            assert measured["meterHeight"] <= measured["iconHeight"], measured
            assert measured["pct"] == measured["label"], measured
            print("Active and completed status sizes", measured)
            paused.locator(".main-action").click()
            expect(paused).to_have_attribute("data-status", "paused")
            assert not errors, errors
            print("Tray colors, segmented progress, filtered row selection, deferred clicks, pause and resume passed.")


if __name__ == "__main__":
    run()
