"""Synthetic local A/B test. Never touches the user's Chrome data.

Use a Windows test account with no current Rill native host registration.
Measures browser click to a final file on disk. Per-connection delay is
intentional. Speedups from this fixture are not predictions for a real site.
"""
import hashlib
import statistics
from chromium_handoff import *

SIZE = 4 * 1024 * 1024
DELAY_MS = 8


def compare():
    with fixture() as server, tempfile.TemporaryDirectory(dir=ROOT/".qa",ignore_cleanup_errors=True) as tmp:
        profile=pathlib.Path(tmp)
        state=profile/"state"
        state.mkdir()
        dest=profile/"files"
        dest.mkdir()
        (state/"queue.json").write_text(json.dumps({"jobs":[],"settings":{"folder":str(dest),"connections":8}}))
        p=port()
        env={**os.environ,"RILL_DATA_DIR":str(state),"RILL_TEST_BACKGROUND":"1","RILL_TEST_PORT":str(p),"NO_PROXY":"*"}
        expected=hashlib.sha256(payload(SIZE)).hexdigest()
        samples={True:[],False:[]}
        with session(env),sync_playwright() as pw:
            ctx=pw.chromium.launch_persistent_context(str(profile/"browser"),channel="chromium",headless=True,
                args=[f"--load-extension={EXT}",f"--disable-extensions-except={EXT}"],env=env,
                downloads_path=profile/"downloads",accept_downloads=True)
            try:
                sw=ctx.service_workers[0] if ctx.service_workers else ctx.wait_for_event("serviceworker",timeout=7000)
                page=ctx.new_page()
                page.goto(server.base_url+"/requests")
                print("Synthetic local comparison, 4 MiB with 8 ms delay per 16 KiB per connection.",flush=True)
                print("Browser version",ctx.browser.version if ctx.browser else "Chromium for Testing",flush=True)
                for i,enabled in enumerate([True,False,False,True,True,False]):
                    sw.evaluate("b=>chrome.storage.local.set({capture:b})",enabled)
                    name=f"sample-{i}.zip"
                    url=f"{server.base_url}/slow/{name}?size={SIZE}&delay={DELAY_MS}"
                    page.evaluate("""url=>{const a=document.createElement('a');a.href=url;
                        a.download='';a.id='start';a.textContent='Download';document.body.replaceChildren(a)}""",url)
                    start=time.perf_counter()
                    with page.expect_download(timeout=7000) as info:
                        page.locator("#start").click()
                    browser_download=info.value
                    if enabled:
                        output=dest/name
                        assert wait(output.is_file,12),download(sw)
                    else:
                        output=browser_download.path()
                    seconds=time.perf_counter()-start
                    assert hashlib.sha256(output.read_bytes()).hexdigest()==expected
                    if enabled:
                        assert browser_download.failure()
                        assert max(download(sw),key=lambda item:item["id"])["state"]=="interrupted",download(sw)
                    else:
                        assert not browser_download.failure()
                    requests=[r for r in server.requests if name in r["path"]]
                    samples[enabled].append(seconds)
                    print(f"{'Rill' if enabled else 'Chromium'} {seconds:.3f}s, {len(requests)} GETs, bytes verified",flush=True)
                chrome=statistics.median(samples[False])
                rill=statistics.median(samples[True])
                print(f"Median of three runs each. Chromium {chrome:.3f}s, Rill {rill:.3f}s. Synthetic ratio {chrome/rill:.2f}x")
            finally:
                try:
                    view=pw.chromium.connect_over_cdp(f"http://127.0.0.1:{p}",timeout=2000)
                    view.contexts[0].pages[0].evaluate("window.ipc.postMessage(JSON.stringify({cmd:'window',action:'quit'}))")
                    time.sleep(.45)
                finally:
                    ctx.close()


if __name__=="__main__":
    compare()
