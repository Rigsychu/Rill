"""Exercise the recipe editor and native queue in isolated offline debug state."""
import json
import os
import tempfile
from pathlib import Path
from unittest.mock import patch

from desktop_driver import ROOT, app
from playwright.sync_api import expect


def run():
    with tempfile.TemporaryDirectory(dir=ROOT / ".qa", ignore_cleanup_errors=True) as tmp:
        root = Path(tmp)
        state, folder, network = root / "state", root / "files", root / "network"
        state.mkdir()
        network.write_text("offline", encoding="ascii")
        settings = {"folder": str(folder), "tray": False, "auto_resume": True}
        (state / "queue.json").write_text(json.dumps({"settings": settings, "jobs": []}), "utf-8")
        name = 'Project <links> & "notes"'

        def library(page):
            page.locator("#options").click()
            page.get_by_role("menuitem", name="Download recipes").click()
            expect(page.locator("#recipe-new")).to_be_visible()

        with patch.dict(os.environ, RILL_TEST_NETWORK_FILE=str(network)):
            with app(state) as (page, errors):
                loc = page.locator
                library(page)
                loc("#recipe-new").click()
                loc("#recipe-name").fill(name)
                loc("#recipe-files .url").fill("https://files.example.invalid/data.zip")
                loc("#recipe-files .folder").fill("Project/Data")
                loc("#recipe-files .extract").check()
                loc("#accept").click()
                expect(loc("#dialog-error")).to_contain_text("SHA-256")
                loc("#recipe-files .hash").fill("ab" * 32)
                loc("#recipe-add").click()
                loc("#recipe-files .url").last.fill("https://files.example.invalid/readme.txt")
                loc("#accept").click()
                expect(loc("#recipe-run-0")).to_be_visible()
                expect(loc("#dialog")).to_contain_text(name)
                expect(loc(".item")).to_have_count(0)
                assert not errors, errors

            with app(state) as (page, errors):
                loc = page.locator
                library(page)
                loc("#recipe-edit-0").click()
                expect(loc("#recipe-name")).to_have_value(name)
                expect(loc("#recipe-files .hash").first).to_have_value("ab" * 32)
                expect(loc("#recipe-files .extract").first).to_be_checked()
                expect(loc("#recipe-files .folder").first).to_have_value("Project/Data")
                loc("#recipe-name").fill("Updated")
                loc("#accept").click()
                expect(loc("#dialog")).to_contain_text("Updated")
                loc("#recipe-run-0").click()
                expect(loc("#dialog")).to_be_hidden()
                expect(loc('.item[data-status="queued"]')).to_have_count(2)
                library(page)
                loc("#recipe-edit-0").click()
                loc("#recipe-delete").click()
                expect(loc("#accept")).to_have_text("Delete recipe")
                loc("#accept").click()
                expect(loc("#recipe-new")).to_be_visible()
                expect(loc("#recipe-edit-0")).to_have_count(0)
                expect(loc(".item")).to_have_count(2)
                assert not errors, errors
    print("Recipe validation, restart, editing, grouped queueing and deletion passed.")


if __name__ == "__main__":
    run()
