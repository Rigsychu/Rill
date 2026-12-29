"""Run the Chrome review, speed controls, notices and expired-link UI in an isolated debug Rill."""
import json
import os
import shutil
from unittest.mock import patch

from desktop_driver import ROOT, app
from desktop_priority import disposable_folder
from fixture import fixture, payload
from mirrors_recovery import SIZE, PATH, offsets
from package_smoke import request
from playwright.sync_api import expect


def run():
    with disposable_folder() as work, fixture() as server, patch.dict(os.environ, NO_PROXY="*"):
        desktop, bridge = [shutil.copyfile(ROOT / "target/debug" / exe, work / exe)
                           for exe in ("Rill.exe", "rill-bridge.exe")]
        state, folder = work / "state", work / "files"
        state.mkdir()
        folder.mkdir()
        settings = {"folder": str(folder), "tray": False, "retries": 0, "connections": 4}
        (state / "queue.json").write_text(json.dumps({"settings": settings, "jobs": []}), "utf-8")

        def send(**message):
            reply = request(bridge, state, message)
            assert reply == {"ok": True}, reply

        with app(state, exe=desktop) as (page, errors):
            loc = page.locator
            page.evaluate("""() => {
                window.notices = [];
                const show = rill.completed;
                rill.completed = reply => { notices.push(reply); show(reply) };
            }""")
            urls = [f"{server.base_url}/file/item-{i}.{ext}?size={12000+i}&signature=%2B"
                    for i, ext in enumerate(["pdf", "png", "zip", "pdf", "pdf"])]
            send(action="review_links", urls=urls, duplicates=1, unsupported=1)
            expect(loc("#file-review")).to_be_visible()
            assert not server.requests
            loc("#review-filter").select_option("pdf")
            loc("#keep-matches").click()
            loc("#review-filter").select_option("")
            loc("#check-files").click()
            expect(loc("#review-note")).to_contain_text("total", timeout=10_000)
            expect(loc("#review-note")).to_contain_text("free")
            expect(loc("#review-list")).to_contain_text("Can resume")
            assert len(server.requests) == 3, server.requests
            assert all(r["method"] == "HEAD" for r in server.requests)
            loc(".review-item input[type=text]").first.fill("Notes.pdf")
            loc("#start").select_option("paused")
            loc("#batch-limit").select_option("3")
            loc("#choose-rate").click()
            loc("#file-rate").fill("-1")
            loc("#accept").click()
            expect(loc("#dialog-error")).to_contain_text("whole number")
            loc("#file-rate").fill("64")
            loc("#choose-rate").click()
            expect(loc("#choose-rate")).to_contain_text("64 KB/s")
            loc("#accept").click()
            expect(loc("#dialog")).to_be_hidden()
            rows = loc(".item")
            expect(loc('.item[data-status="paused"]')).to_have_count(3)
            assert len(server.requests) == 3
            expect(rows.first).to_contain_text("Notes.pdf")
            rows.first.locator(".file").click()
            loc("#inspect-details").click()
            expect(loc("#detail-rate")).to_contain_text("64 KB/s")
            loc("#detail-rate").click()
            loc("#file-rate").fill("1024")
            loc("#file-rate").press("Enter")
            expect(loc("#dialog")).to_be_hidden()
            expect(rows.first.locator(".rate")).to_have_attribute("title", "File limit · 1 MB/s")
            page.keyboard.press("Control+a")
            rows.first.locator(".more").click()
            page.get_by_role("menuitem", name="Speed limit…", exact=True).click()
            expect(loc("#file-rate")).to_have_value("")
            loc("#accept").click()
            expect(loc("#dialog-error")).to_contain_text("whole number")
            loc("#file-rate").fill("0")
            loc("#accept").click()
            expect(loc("#dialog")).to_be_hidden()
            for row in rows.all():
                expect(row.locator(".rate")).to_have_attribute("title", "")
            rows.first.locator(".more").click()
            page.get_by_role("menuitem", name="Resume", exact=True).click()
            expect(loc('.item[data-status="completed"]')).to_have_count(3, timeout=10_000)
            page.wait_for_function("notices.length > 0")
            assert page.evaluate("notices") == [{"completed": 3, "failed": 0}]
            assert {p.name for p in folder.iterdir() if p.is_file()} == {"Notes.pdf", "item-3.pdf", "item-4.pdf"}
            for i, name in [(0, "Notes.pdf"), (3, "item-3.pdf"), (4, "item-4.pdf")]:
                assert (folder / name).read_bytes() == payload(12000+i)

            # Reissue a signed download through the native handoff. The separate
            # UI bridge test covers the button without launching a real browser.
            def expire(req):
                if "sig=old" in req.path and req.headers.get("If-Range") and offsets(req)[0]:
                    req._empty(403)
                    return True
                return False

            server.before_request = expire
            source = server.base_url + "/pages/original"
            send(action="capture", url=server.base_url + PATH + "&sig=old", size=SIZE, source_page=source)
            failed = loc('.item[data-status="failed"]')
            expect(failed).to_have_count(1, timeout=12_000)
            failed.locator(".more").click()
            page.get_by_role("menuitem", name="Get a fresh link", exact=True).click()
            expect(loc(".source-page")).to_contain_text("127.0.0.1")
            expect(loc("#open-source")).to_be_visible()
            assert not any("/pages/" in r["path"] for r in server.requests)
            send(action="capture", url=server.base_url + PATH + "&sig=fresh", size=SIZE)
            expect(loc("#dialog")).to_be_hidden(timeout=12_000)
            expect(loc('.item[data-status="completed"]')).to_have_count(4, timeout=12_000)
            assert (folder / "data.bin").read_bytes() == payload(SIZE)
            assert not errors, errors

    print("Reviewed selected PDFs, edited names and rates, got one batch summary, and recovered an expired link.")


if __name__ == "__main__":
    run()
