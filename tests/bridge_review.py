"""Run the debug bridge and hidden desktop with a private queue and loopback origin.

Build both debug binaries, then run python -B tests/bridge_review.py on Windows.
"""

import json
import os
import shutil
from unittest.mock import patch
from uuid import uuid4

from desktop_driver import ROOT, app
from desktop_priority import disposable_folder
from fixture import fixture, payload
from package_smoke import request
from playwright.sync_api import expect


def run():
    with disposable_folder() as work, fixture() as server, patch.dict(os.environ, NO_PROXY="*"):
        # Copy the executables so the test never locks a concurrent Cargo build.
        desktop, bridge = [
            shutil.copyfile(ROOT / "target/debug" / name, work / name)
            for name in ("Rill.exe", "rill-bridge.exe")
        ]
        state, files = work / "state", work / "files"
        state.mkdir()
        files.mkdir()
        queue = state / "queue.json"
        settings = {"folder": str(files), "tray": False, "retries": 0, "notifications": False}
        queue.write_text(json.dumps({"settings": settings, "jobs": []}), encoding="utf-8")
        token = uuid4().hex
        first = f"{server.base_url}/file/a.pdf?b=%2B&a=1+2&secret={token}"
        second = f"{server.base_url}/file/b.zip"
        selection = {"action": "review_links", "urls": [first + "#one", second, first + "#two"],
                     "duplicates": 2, "unsupported": 4}

        with app(state, exe=desktop) as (page, errors):
            loc = page.locator
            ping = request(bridge, state, {"action": "ping"})
            assert all(ping.get(key) is True for key in ("ok", "running", "review_links", "source_pages"))
            for bad in [
                {**selection, "urls": []}, {**selection, "urls": [second] * 1001},
                {**selection, "urls": [first + "\n" + second]}, {**selection, "unsupported": -1},
                {**selection, "urls": [first, "magnet:?xt=urn:btih:" + "a" * 40]},
                {**selection, "source_page": second}, {**selection, "action": "reviewLinks"},
            ]:
                reply = request(bridge, state, bad)
                assert reply.get("ok") is False and token not in json.dumps(reply)
            store = (ROOT / "assets/store-extension-id.txt").read_text("ascii").strip()
            if store:
                blocked = "https://media.googlevideo.com./private"
                for denied in [
                    {**selection, "urls": [first, blocked]},
                    {"action": "capture", "url": first, "source_page": blocked},
                ]:
                    reply = request(bridge, state, denied, store)
                    assert reply.get("ok") is False and reply.get("keep") is True
                    assert token not in json.dumps(reply)
            assert not loc("#dialog").is_visible()

            # A selection waits behind an open single-link draft, with no probes.
            draft = f"{server.base_url}/file/draft.bin"
            assert request(bridge, state, {"action": "add", "url": draft}) == {"ok": True}
            expect(loc("#dialog")).to_be_visible()
            assert request(bridge, state, selection) == {"ok": True}
            assert loc("#urls").input_value() == draft
            loc("#cancel").click()
            expect(loc("#file-review")).to_be_visible()
            summary = loc("#browser-selection").text_content()
            assert all(part in summary for part in ("2 links", "3 repeats", "4 unsupported"))
            assert loc("#urls").input_value().splitlines() == [first, second]
            expect(loc(".review-item")).to_have_count(2)
            loc("#cancel").click()
            expect(loc("#dialog")).to_be_hidden()
            assert request(bridge, state, {"action": "queue"})["queue"]["items"] == []
            assert not server.requests and not list(files.iterdir())
            assert token not in queue.read_text("utf-8")

            # Observe the same snapshots as the desktop without printing private data.
            page.evaluate("""() => {
                const receive = rill.state;
                window.observed = {};
                rill.state = state => {
                    for (const job of state.jobs || state.updates || []) {
                        const seen = window.observed[job.id] ??= {};
                        seen[job.status === "completed" ? "done" : "active"] = job.source_page ?? null;
                    }
                    receive(state);
                };
            }""")
            size = 2 * 1024 * 1024 + 7
            source = f"{server.base_url}/items/{token}"
            # The final file endpoint can also be discovered during a redirect.
            for count, (base, page_url, expected) in enumerate([
                ("/file/background.bin", source, source),
                ("/redirect/redirected.bin", f"{server.base_url}/file/redirected.bin", None),
            ], 1):
                path = f"{base}?size={size}"
                capture = {"action": "capture", "url": server.base_url + path, "size": size,
                           "source_page": page_url}
                start = len(server.requests)
                with server.hold_responses(1, segments=True) as started:
                    assert request(bridge, state, capture) == {"ok": True}
                    assert started.wait(6)
                    expect(loc(".item")).to_have_count(count)
                    assert page.evaluate("""expected => Object.values(observed)
                        .some(job => !("done" in job) && job.active === expected)""", expected)
                    assert token not in queue.read_text("utf-8")
                    assert not loc("#dialog").is_visible()
                expect(loc('.item[data-status="completed"]')).to_have_count(count, timeout=12000)
                assert page.evaluate("Object.values(observed).every(job => job.done === null)")
                allowed = {path, path.replace("/redirect/", "/file/")}
                assert all(entry["path"] in allowed for entry in server.requests[start:])
                assert (files / base.rsplit("/", 1)[1]).read_bytes() == payload(size)
            assert not errors and not list((state / "browser").iterdir())

    print("Bridge review passed. No selection requests or jobs. Capture source cleared on completion.")


if __name__ == "__main__":
    run()
