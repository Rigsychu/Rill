"""Offline checks for the batch file review. No clipboard, remote sites or live queue."""
from desktop_add import VIDEO, accept, calls, check_layout, load, reply, sync_playwright
from playwright.sync_api import expect


A = "https://files.example.test/a.tar.gz?sig=Ab%2Bc&v=1&v=2#page"
B = "https://files.example.test/b.PDF"
C = "https://other.test/c.png"
D = "https://mirror.test/d.zip"
E = "https://files.example.test/e.zip"


def review(page, *urls):
    page.evaluate("urls => rill.prefill(urls.join('\\n'))", list(urls))
    page.locator("#review-files").click()
    expect(page.locator("#file-review")).to_be_visible()
    check_layout(page)


def local_edits(page):
    loc = page.locator
    review(page, A, B, C, D, VIDEO)
    rows = loc(".review-item")
    expect(rows).to_have_count(5)
    name = rows.first.locator("input[type=text]")
    name.focus()
    assert name.evaluate("e => e.value.slice(e.selectionStart, e.selectionEnd)") == "a"
    name.press("Control+a")
    name.fill("backup.tar.gz")
    name.press("Enter")
    assert not calls(page, "add")
    expect(rows.last.locator("input[type=text]")).to_be_disabled()
    for kind, count in (("pdf", 1), ("images", 1), ("archives", 2), ("videos", 1)):
        loc("#review-filter").select_option(kind)
        expect(rows).to_have_count(count)
        expect(loc("#accept")).to_contain_text("5 files")
    loc("#review-filter").select_option("archives")
    loc("#keep-matches").click()
    expect(loc("#review-count")).to_contain_text("2 of 5 selected")
    expect(loc("#accept")).to_contain_text("2 files")
    loc("#edit-links").click()
    expect(loc("#link-0")).to_have_value(A)
    expect(loc("#link-1")).to_have_value(D)
    loc("#review-files").click()
    expect(name).to_have_value("backup.tar.gz")
    name.fill("../oops.zip")
    loc("#accept").click()
    expect(loc("#dialog-error")).to_contain_text("file name")
    expect(name).to_be_focused()
    name.fill("backup.tar.gz")
    assert not calls(page, "check_files")
    sent = accept(page)
    assert sent["urls"] == A + "\n" + D
    assert sent["filenames"] == {A: "backup.tar.gz"}


def metadata(page):
    loc = page.locator
    page.evaluate("""urls => {
        state.jobs = urls.map((url, i) => ({
            id: 'job'+i, status: i ? 'paused' : 'completed', name: i ? 'e.zip' : 'report.PDF',
            url, folder: state.settings.folder, total: 1024, done: i ? 0 : 1024,
            speed: 0, parts: [], category: 'other'
        }));
        rill.state({...state,revision:++state.revision});
    }""", ["https://archive.test/report", E])
    review(page, A, A + "#other", B, C, D, E, VIDEO)
    expect(loc("#review-note")).to_contain_text("one-time")
    expect(loc("#review-list")).to_contain_text("In queue")
    assert not calls(page, "check_files")
    loc("#check-files").click()
    assert calls(page, "check_files")[-1]["urls"] == [A, B, C, D, E]
    expect(loc("#check-files")).to_be_disabled()
    name = loc(".review-item input[type=text]").first
    name.fill("keep.tar.gz")
    reply(page, "check_files", [
        {"name": "server.tar.gz", "size": 2048, "resumable": True},
        {"name": "Report.pdf", "size": 1024, "resumable": False},
        {"name": "image.png", "size": 0, "resumable": None},
        {"name": "server.tar.gz", "size": 2048, "resumable": True},
        {"error": "File not found."},
    ])
    expect(name).to_have_value("keep.tar.gz")
    for part in ("Name + size match", "Matches #1", "Can resume", "No resume", "0 B", "Resume unknown", "File not found."):
        expect(loc("#review-list")).to_contain_text(part)
    for part in ("5 KB known", "Check disk space", "1 check failed"):
        expect(loc("#review-note")).to_contain_text(part)
    loc("#check-files").click()
    assert calls(page, "check_files")[-1]["urls"] == [E]
    reply(page, "check_files", [{"name": "e.zip", "size": None, "resumable": None}])
    loc("#skip-matches").click()
    expect(loc("#review-count")).to_contain_text("3 of 6 selected")
    expect(loc("#review-note")).to_contain_text("2 KB known")
    loc("#save-to").fill("E:\\Custom")
    loc("#save-to").press("Tab")
    assert calls(page, "folder_space")[-1]["folder"] == "E:\\Custom"
    reply(page, "folder_space", 1048576)
    expect(loc("#review-note")).to_contain_text("1 MB free")
    expect(loc("#review-note")).not_to_contain_text("Check disk space")
    check_layout(page)
    # Users can also prefer the mirror. Skipping other matches must retain it.
    loc(".review-item input[type=checkbox]").first.uncheck()
    loc(".review-item input[type=checkbox]").nth(3).check()
    expect(loc("#skip-matches")).to_be_hidden()
    loc(".review-item input[type=checkbox]").first.check()
    loc("#skip-matches").click()
    sent = accept(page)
    assert sent["urls"].splitlines() == [A, C, VIDEO]
    assert sent["filenames"] == {A: "keep.tar.gz"}


def paging_and_late_replies(page):
    loc = page.locator
    urls = [f"https://example.test/book-{i}.pdf" for i in range(1000)]
    review(page, *urls)
    expect(loc(".review-item")).to_have_count(50)
    loc("#check-files").click()
    assert calls(page, "check_files")[-1]["urls"] == urls[:50]
    reply(page, "check_files", error="could not reach site")
    expect(loc("#review-note")).to_contain_text("Retry")
    loc("#review-next").click()
    loc("#check-files").click()
    assert calls(page, "check_files")[-1]["urls"] == urls[50:100]
    loc("#edit-links").click()
    expect(loc("#urls")).to_have_value("\n".join(urls))
    loc("#cancel").click()
    review(page, A, B)
    reply(page, "check_files", [{"name": "late.pdf", "size": 17}] * 50)
    expect(loc("#review-note")).to_contain_text("one-time")
    expect(loc(".review-item input[type=text]").first).to_have_attribute("placeholder", "a.tar.gz")
    loc("#review-all").click()
    expect(loc("#review-count")).to_contain_text("0 of 2")
    expect(loc("#accept")).to_be_disabled()
    loc("#review-all").click()
    assert accept(page)["urls"].splitlines() == [A, B]


def browser_selection(page):
    loc = page.locator
    before = [len(calls(page, cmd)) for cmd in ("check_files", "add")]
    page.evaluate("""urls => rill.reviewLinks({urls, duplicates: 2, unsupported: 1})""", [A, B, C, D])
    expect(loc("#file-review")).to_be_visible()
    expect(loc("#browser-selection")).to_contain_text("4 links from your browser")
    expect(loc("#browser-selection")).to_contain_text("2 repeats skipped")
    expect(loc("#browser-selection")).to_contain_text("1 unsupported")
    loc("#review-filter").select_option("images")
    loc("#keep-matches").click()
    expect(loc("#review-count")).to_contain_text("1 of 4")
    loc(".review-item input[type=text]").fill("photo.png")
    # An unrelated handoff must wait without modifying the selection.
    page.evaluate("url => rill.prefill(url)", E)
    expect(loc("#dialog-wait")).to_be_visible()
    loc("#edit-links").click()
    expect(loc("#filename")).to_have_value("photo.png")
    loc("#filename").fill("")
    assert before == [len(calls(page, cmd)) for cmd in ("check_files", "add")]
    loc("#accept").click()
    expect(loc("#urls")).to_have_value(E)
    sent = calls(page, "add")[-1]["input"]
    assert sent["urls"] == C and not sent.get("filename") and not sent.get("filenames")
    loc("#cancel").click()


def run():
    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel="chromium", headless=True)
        page = browser.new_page(offline=True, viewport={"width": 820, "height": 560})
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        load(page)
        local_edits(page)
        metadata(page)
        paging_and_late_replies(page)
        browser_selection(page)
        assert not errors, errors
        browser.close()
    print("Batch file review passed. Local edits, metadata, duplicate selection, disk space and 1,000 links.")


if __name__ == "__main__":
    run()
