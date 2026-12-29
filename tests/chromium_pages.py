"""Optional live public metadata test. Uses a preapproved test manifest in a throwaway profile."""
from chromium_handoff import *
from chromium_hover import Controls, OPTIONS
import shutil

def run():
    with tempfile.TemporaryDirectory(dir=ROOT/".qa",ignore_cleanup_errors=True) as d:
        tmp=pathlib.Path(d)
        # The headless test profile has no UX to approve a site permission.
        # Use a fixture manifest that predeclares access to the synthetic pages.
        staged=tmp/"fixture"
        shutil.copytree(EXT,staged)
        manifest=json.loads((staged/"manifest.json").read_text())
        manifest["host_permissions"]=manifest["optional_host_permissions"]
        (staged/"manifest.json").write_text(json.dumps(manifest))
        env={**os.environ,'RILL_DATA_DIR':str(tmp/"state"),'RILL_TEST_BACKGROUND':'1','NO_PROXY':'*'}
        with session(env),sync_playwright() as pw:
            ctx=pw.chromium.launch_persistent_context(str(tmp/'chromium'),channel="chromium",headless=True,
                    args=[f"--load-extension={staged}",f"--disable-extensions-except={staged}"],env=env,
                    viewport={"width":550,"height":658})
            try:
                sw=ctx.service_workers[0] if ctx.service_workers else ctx.wait_for_event("serviceworker",timeout=7000)
                popup=ctx.new_page()
                popup.on("pageerror",lambda err: print(str(err)[:250]))
                popup.goto(f"chrome-extension://{ID}/popup.html")
                popup.set_default_timeout(7000)
                popup.locator("#connection[data-state=online]").wait_for()
                popup.locator('#pageButtons:enabled').wait_for()
                assert not popup.locator('#pageButtons').is_checked()
                assert not sw.evaluate('()=>chrome.scripting.getRegisteredContentScripts()')
                popup.locator("#url").fill("https://x.com/sample/status/1234567890123456789")
                popup.locator('#quality').select_option("height:144")
                popup.locator('#inspect').click()
                popup.locator('#inspect:enabled').wait_for(timeout=61000)
                print('live metadata',popup.locator('#feedback').inner_text(),popup.locator('#quality').input_value(),flush=True)
                if popup.locator('#quality option[value="height:900"]').count():
                    assert popup.locator('#quality').input_value()==""
                    assert popup.locator('#submit').is_disabled()
                    popup.locator('#quality').select_option("height:900")
                    assert popup.locator('#submit').is_enabled()
                screenshot(popup,"formats")
                assert popup.locator("#scope-sites").get_attribute("aria-pressed")=="true"
                popup.locator("#pageButtons").click()
                popup.locator('#pageButtons:enabled').wait_for()
                print('option',popup.locator('#pageButtons').is_checked(),popup.locator('#setting-error').inner_text(),flush=True)
                print('scripts',sw.evaluate('()=>chrome.scripting.getRegisteredContentScripts()'),flush=True)
                assert popup.locator('#pageButtons').is_checked()
                test=ctx.new_page()
                controls=Controls(test)
                # In quirks mode a non-link player may never match :hover.
                video='<video width="512" height="315" controls></video>'
                post=('<!doctype html><article style="margin-top:70px;width:512px">'
                      '<a href="/sample/status/1234567890123456789"><time>2026</time></a>'
                      f'<div data-testid="videoComponent">{video}</div></article>')
                test.route('https://x.com/**',lambda route:route.fulfill(content_type="text/html",body=post))
                test.goto("https://x.com/home")
                controls.hover_video()
                screenshot(test,'onpage')
                controls.click(OPTIONS)
                screenshot(test,'onpage-menu')
                controls.click("Check qualities")
                assert wait(lambda:"900p" in controls.names(),60),controls.names()
                print("on-page resolutions",[x for x in controls.names() if x.endswith("p")],flush=True)
                screenshot(test,'onpage-available')
                test.keyboard.press("Escape")
                watch=f'<!doctype html><main style="margin:60px 0">{video}</main>'
                test.route('https://www.youtube.com/**',lambda route:route.fulfill(content_type="text/html",body=watch))
                test.goto("https://www.youtube.com/watch?v=abCD12_34-x")
                controls.hover_video()
                screenshot(test,'YTbutton')
                controls.click(OPTIONS)
                screenshot(test,'YTmenu')
                assert {"Best video","Animated GIF","Audio only"} <= set(controls.names()),controls.names()
                popup.bring_to_front()
                popup.locator("#pageButtons").click()
                popup.locator('#pageButtons:enabled').wait_for()
                assert not sw.evaluate('()=>chrome.scripting.getRegisteredContentScripts()')
                assert not popup.locator('#pageButtons').is_checked()
                test.bring_to_front()
                test.locator('[data-rill-media]').wait_for(state="detached",timeout=3000)
                test.locator('[data-rill-hover]').wait_for(state="detached",timeout=3000)
                print("optional permissions off OK")
            finally:
                ctx.close()
if __name__=="__main__":run()
