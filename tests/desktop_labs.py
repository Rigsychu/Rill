"""Real WebView and queue checks with no external transfers or adapter changes."""
import json
import tempfile
from datetime import datetime, timedelta
from pathlib import Path

from desktop_driver import ROOT, app
from playwright.sync_api import expect


def run():
    with tempfile.TemporaryDirectory(dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp:
        state = Path(tmp)
        settings = {"folder": str(state / "files"), "tray": False}
        (state / "queue.json").write_text(json.dumps({"settings": settings, "jobs": []}), "utf-8")
        deadline = (datetime.now() + timedelta(days=1)).isoformat(timespec="minutes")
        with app(state) as (page, errors):
            loc = page.locator
            menu = lambda name: page.get_by_role("menuitem", name=name).click()
            loc("#options").click()
            menu("Rill Labs")
            expect(loc("#lab-network")).to_contain_text("HTTP/2")
            profile = lambda name: page.get_by_role("radio", name=name, exact=True)
            expect(profile("Standard")).to_be_checked()
            expect(loc("#transfer-custom")).to_be_hidden()
            profile("Adaptive").check()
            for field in ["smart_ranges", "disk", "shadow", "predictive"]:
                expect(loc("#lab-" + field)).to_be_checked()
            for field in ["memory", "endgame", "protocols"]:
                expect(loc("#lab-" + field)).not_to_be_checked()
            profile("Standard").check()
            profile("Custom").check()
            expect(loc("#transfer-custom")).to_be_visible()
            loc("#lab-smart_ranges").check()
            loc("#lab-predictive").check()
            loc("#lab-shadow").check()
            profile("Adaptive").check()
            expect(loc("#lab-disk")).to_be_checked()
            profile("Custom").check()
            expect(loc("#lab-disk")).not_to_be_checked()
            expect(loc("#lab-smart_ranges")).to_be_checked()
            expect(page.get_by_role("radio", name="Off", exact=True)).to_be_checked()
            expect(loc("#lab-gaming")).to_be_hidden()
            for label, value in [("Competitive", "15"), ("Balanced", "40"), ("Speed first", "100"), ("Off", "0")]:
                option = page.get_by_role("radio", name=label, exact=True)
                option.check()
                expect(option).to_be_checked()
                expect(loc("#lab-gaming")).to_have_value(value)
                expect(loc("#lab-gaming")).to_be_hidden()
            loc("#gaming-advanced").click()
            loc("#lab-gaming").fill("3")
            loc("#gaming-advanced").click()
            loc("#accept").click()
            expect(loc("#dialog-error")).to_contain_text("250")
            expect(loc("#lab-gaming")).to_be_visible()
            loc("#lab-gaming").fill("25")
            loc("#accept").click()
            expect(loc("#dialog")).not_to_be_visible()
            loc("#options").click()
            menu("Fusion & file repair")
            loc("#accept").click()
            expect(loc("#dialog-error")).to_contain_text(".rillmap")
            loc("#cancel").click()
            loc("#new").click()
            loc("#urls").fill("https://files.example.invalid/download.bin")
            loc("#start").select_option("paused")
            loc("#extra").click()
            loc("#finish-by").fill(deadline)
            loc("#accept").click()
            expect(loc(".item")).to_have_count(1)
            loc(".item").click(button="right")
            menu("Download Doctor")
            expect(loc("#lab-doctor")).to_contain_text("Finish by")
            expect(loc("#lab-doctor")).to_contain_text("paused")
            loc("#cancel").click()
            assert not errors, errors

        with app(state) as (page, errors):
            loc = page.locator
            loc("#options").click()
            menu("Rill Labs")
            expect(page.get_by_role("radio", name="Custom", exact=True)).to_be_checked()
            expect(loc("#lab-smart_ranges")).to_be_checked()
            expect(loc("#lab-predictive")).to_be_checked()
            expect(loc("#lab-shadow")).to_be_checked()
            expect(loc("#lab-gaming")).to_be_visible()
            expect(loc("#lab-gaming")).to_have_value("25")
            expect(loc("#gaming-presets input:checked")).to_have_count(0)
            page.get_by_role("radio", name="Balanced").check()
            page.get_by_role("radio", name="Adaptive").check()
            loc("#accept").click()
            loc("#options").click()
            menu("Rill Labs")
            expect(page.get_by_role("radio", name="Adaptive")).to_be_checked()
            expect(loc("#lab-endgame")).not_to_be_checked()
            expect(page.get_by_role("radio", name="Balanced")).to_be_checked()
            expect(loc("#lab-gaming")).to_be_hidden()
            expect(loc("#lab-gaming")).to_have_value("40")
            loc("#cancel").click()
            loc(".item").click(button="right")
            menu("Change deadline")
            expect(loc("#lab-time")).to_have_value(deadline)
            loc("#lab-clear").click()
            loc("#accept").click()
            loc(".item").click(button="right")
            menu("Set deadline")
            expect(loc("#lab-time")).to_have_value("")
            loc("#lab-time").fill("2020-01-01T01:00")
            loc("#accept").click()
            expect(loc("#dialog-error")).to_contain_text("deadline")
            assert not errors, errors
    print("Labs, Fusion validation, Doctor and deadlines passed")


if __name__ == "__main__":
    run()
