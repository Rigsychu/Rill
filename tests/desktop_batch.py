"""Exercise multi-link paste through WebView2, the native queue and a local HTTP server."""
import tempfile
from pathlib import Path

from desktop_add import paste_into
from desktop_driver import ROOT, app, fixture
from fixture import payload
from playwright.sync_api import expect


def run():
    with fixture() as origin, tempfile.TemporaryDirectory(dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp:
        folder = Path(tmp) / "downloads"
        with app(Path(tmp) / "state") as (page, errors):
            loc = page.locator
            loc("#settings").click()
            loc("#save-to").fill(str(folder))
            loc("#concurrent").select_option("3")
            loc("#accept").click()
            expect(loc("#dialog")).to_be_hidden()

            files = {f"sample-{i}.bin": 32_000 + i for i in range(5)}
            urls = [f"{origin.base_url}/no-range/{name}?size={size}" for name, size in files.items()]
            loc("#new").click()
            paste_into(loc("#urls"), "\r\n".join(urls))
            expect(loc(".link-row")).to_have_count(5)
            loc("#batch-limit").select_option("5")
            assert not origin.requests
            with origin.hold_responses(5) as ready:
                loc("#accept").click()
                expect(loc("#dialog")).to_be_hidden()
                assert ready.wait(6), origin.requests
                assert {origin.base_url + r["path"] for r in origin.requests} == set(urls)
                # Warn on an existing queue entry without silently dropping it.
                page.evaluate("links => rill.prefill(links)", "\n".join(urls[:2]))
                expect(loc("#batch-limit")).to_have_value("")
                expect(loc("#batch-note")).to_contain_text("2 already in queue")
                loc("#cancel").click()
            expect(loc('.item[data-status="completed"]')).to_have_count(5, timeout=10_000)
            for name, size in files.items():
                assert (folder / name).read_bytes() == payload(size), name
            loc("#settings").click()
            expect(loc("#concurrent")).to_have_value("3")
            loc("#cancel").click()
            assert not errors, errors
    print("Pasted five links in WebView2. All five overlapped and matched their payloads. Default stayed at three.")


if __name__ == "__main__":
    run()
