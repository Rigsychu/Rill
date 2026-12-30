from desktop_driver import *
from fixture import payload
import hashlib
base=ROOT/".qa"
with fixture() as f, tempfile.TemporaryDirectory(dir=base,ignore_cleanup_errors=True) as d:
    path=pathlib.Path(d)
    dest=path/'downloads'
    profile=path/'state'
    with app(profile) as (page, errors):
        loc=page.locator
        assert loc('html').get_attribute('data-theme') == 'obsidian'
        # A second WebView ready signal must restore the queue even if the
        # engine is idle and its revision has not changed since initial load.
        folder_title = loc("#folder").get_attribute("title")
        assert folder_title.removeprefix("Open ")
        page.reload(wait_until="domcontentloaded")
        page.wait_for_function(
            "title => document.getElementById('folder')?.title === title",
            arg=folder_title,
        )
        assert loc('html').get_attribute('data-theme') == 'obsidian'
        def click(selector):
            loc(selector).first.click()
        def wait(s):
            page.wait_for_selector(s,timeout=8000)
        def close():page.keyboard.press("Escape")
        def new(raw):
            click("#new")
            loc("#urls").fill(raw)
            click("#accept")
            loc("#dialog").wait_for(state="hidden")
        click("#settings")
        loc("#save-to").fill(str(dest))
        loc("#concurrent").select_option("3")
        loc("#retries").select_option("0")
        click("#accept")
        loc("#dialog").wait_for(state="hidden")
        page.keyboard.press("Control+n")
        wait("#urls")
        loc("#urls").fill("file:///nope")
        click("#accept")
        wait("#dialog-error")
        assert 'HTTP' in loc("#dialog-error").inner_text()
        loc("#urls").fill("https://www.youtube.com/watch?v=abCD12_34-x")
        wait("#quality")
        screenshot(page,'youtube')
        close()
        new("\n".join(f.base_url+r for r in ["/file/manual.pdf?size=350485","/disposition?size=2214231","/wrong-range/faulty.bin?size=1048577"]))
        wait('.item[data-status=failed]')
        wait('.item[data-status=completed]')
        click('#new')
        loc('#urls').fill(f.base_url+"/file/scheduled.mp4?size=3450000")
        loc('#start').select_option("later")
        click("#accept")
        wait('.item[data-status=scheduled]')
        new("\n".join(f.base_url+r for r in ["/slow/Studio%20Archive.zip?size=51833544&delay=40","/slow/Cloudscape.mp4?size=15333333&delay=26","/slow/Album%20art.png?size=8493381&delay=60","/file/Voice%20recording.ogg?size=1680042"]))
        wait('.item[data-status=downloading]')
        page.wait_for_timeout(850)
        click('.item[data-status=downloading] .main-action')
        wait('.item[data-status=paused]')
        page.wait_for_timeout(1900)
        screenshot(page,"transfers")
        click('.item[data-status=paused] .file')
        click("#inspect-details")
        wait("#detail-main")
        screenshot(page,"detail")
        click('#detail-main')
        close()
        page.keyboard.press("Escape")
        click("#pause")
        wait(".item[data-status=paused]")
        page.wait_for_timeout(750)
        print('paused states',loc('.item .phase').all_inner_texts())
        click("[data-view='completed']")
        assert loc(".item").count()>=2
        click(".file")
        click("#inspect-details")
        click("#verify")
        page.wait_for_timeout(550)
        loc('#sha:not(:empty)').wait_for()
        assert loc("#sha").inner_text()==hashlib.sha256(payload(350485)).hexdigest()
        close()
        page.keyboard.press("Control+f")
        page.keyboard.type("manual")
        assert loc(".item").count()==1
        loc("#all").check()
        screenshot(page,'selection')
        assert loc("#remove").is_enabled()
        click("#remove")
        click("#accept")
        wait("#empty")
        assert (dest/'manual.pdf').read_bytes()==payload(350485)
        click("#empty-button")
        wait(".item")
        assert loc("#search").input_value() == ""
        click('#sort')
        page.get_by_role("menuitemradio",name="Name", exact=True).click()
        click("#settings")
        click("#tab-appearance")
        click("[data-theme-card=light]")
        click("#accept")
        wait("html.light")
        page.set_viewport_size({"width":820,"height":560})
        screenshot(page,"compact")
        assert not page.evaluate('''[...document.querySelectorAll('#workspace,main,.item,.columns,header,footer')].filter(e=>e.clientWidth+1<e.scrollWidth).map(e=>[e.className,e.clientWidth,e.scrollWidth])''')
        click('#options')
        screenshot(page,"menu")
        close()
        page.set_viewport_size({"width":1160,"height":750})
        click("#settings")
        click("#tab-appearance")
        click("[data-theme-card=dark]")
        click("#accept")
        wait("html:not(.light)")
        click("#resume")
        page.wait_for_timeout(2100)
        screenshot(page,"active")
        print('saved jobs',loc(".item").count(),flush=True)
        assert not errors,errors
    assert "manual.pdf" not in (profile/'queue.json').read_text('utf8')
    assert not list(profile.glob('startup-error*'))
    with app(profile) as (second, errors):
        second.locator(".item").first.wait_for()
        print('relaunch count:',second.locator(".item").count(),flush=True)
        assert second.locator(".item").count()==7
        assert not errors
    time.sleep(.35)
