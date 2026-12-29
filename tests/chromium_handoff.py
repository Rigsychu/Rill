"""Needs a disposable Chrome for Testing profile and no existing Rill registration."""
from desktop_driver import *
import winreg,urllib.request,struct
from fixture import payload
from contextlib import contextmanager
ID=(ROOT/'assets/extension-id.txt').read_text()
STORE_ID=(ROOT/'assets/store-extension-id.txt').read_text('ascii').strip()
ORIGINS=[f"chrome-extension://{item}/" for item in (ID, STORE_ID) if item]
EXEC=ROOT/'target/debug/Rill.exe'
EXT=ROOT/'extension'
HOST='com.rill.downloads'
KEYS=[rf'Software\{browser}\NativeMessagingHosts\{HOST}' for browser in (r'Google\Chrome',r'Microsoft\Edge','Chromium')]

def present(key):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER,key) as k:
            return winreg.QueryValue(k,None)
    except FileNotFoundError:
        return None

def register(on,env):
    flag='--enable-browser' if on else '--disable-browser'
    p=subprocess.run([EXEC,flag],env=env,timeout=10,creationflags=subprocess.CREATE_NO_WINDOW)
    assert p.returncode==0, (p.returncode,list(pathlib.Path(env["RILL_DATA_DIR"]).glob('startup-error*')))
    for k in KEYS:
        if on:
            saved=pathlib.Path(present(k))
            assert json.loads(saved.read_text())["path"]==str(EXEC.parent/'rill-bridge.exe')
        else: assert present(k)==None

@contextmanager
def session(env):
    if any(present(k) for k in KEYS):
        raise RuntimeError("Existing real registration, won't replace")
    register(True,env)
    try:
        yield
    finally:
        register(False,env)

def native(sw,req):
    return sw.evaluate('(arg)=>chrome.runtime.sendNativeMessage("com.rill.downloads",arg)',req)

def wait(callback,seconds=9):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        v=callback()
        if v:return v
        time.sleep(.10)
    return None

def download(sw):
    return sw.evaluate("async()=> (await chrome.downloads.search({})).map(x=>({state:x.state,paused:x.paused,id:x.id,danger:x.danger,error:x.error,bytes:x.bytesReceived,total:x.totalBytes}))")

def run():
    with fixture() as f,tempfile.TemporaryDirectory(dir=ROOT/".qa",ignore_cleanup_errors=True) as d:
        tmp=pathlib.Path(d)
        p=port()
        root=tmp/'state';root.mkdir()
        folder=tmp/'rill';folder.mkdir()
        chrome=tmp/'browser';chrome.mkdir()
        queue=root/'queue.json'
        queue.write_text(json.dumps({"settings":{"folder":str(folder)},"jobs":[]}))
        env={**os.environ,'RILL_DATA_DIR':str(root),'RILL_TEST_BACKGROUND':'1','RILL_TEST_PORT':str(p),'NO_PROXY':'*'}
        with session(env),sync_playwright() as pw:
            ctx=pw.chromium.launch_persistent_context(str(tmp/'chromium'),channel="chromium",headless=True,
                    args=[f"--load-extension={EXT}",f"--disable-extensions-except={EXT}"],env=env,
                    downloads_path=chrome,accept_downloads=True,viewport={"width":368,"height":620})
            try:
                sw=ctx.service_workers[0] if ctx.service_workers else ctx.wait_for_event("serviceworker",timeout=7000)
                print("MV3",sw.url,flush=True)
                assert sw.url==f"chrome-extension://{ID}/worker.js"
                print("ping",native(sw,{"action":"ping"}),flush=True)
                popup=ctx.new_page()
                popup.goto(f"chrome-extension://{ID}/popup.html")
                popup.locator("#connection[data-state=online],#connection[data-state=offline]").wait_for(timeout=8000)
                print("connection",popup.locator('#connection').inner_text(),flush=True)
                screenshot(popup,"popup")
                popup.locator("#url").fill("https://www.youtube.com/watch?v=abCD12_34-x")
                screenshot(popup,"popupvideo")
                popup.locator("#url").fill("https://x.com/sample/status/1234567890123456789")
                assert popup.locator('#connection').inner_text()=="Connected"
                page=ctx.new_page()
                page.goto(f.base_url+'/requests')
                size=8*1024*1024
                def click(path):
                    page.evaluate('''url=>{const a=document.createElement('a');a.href=url;a.textContent='Download';a.id='trigger';a.download='';document.body.replaceChildren(a)}''',f.base_url+path)
                    page.locator("#trigger").click()
                click(f"/slow/browser-test.zip?size={size}&delay=18")
                assert wait(lambda: (root/'instance.lock').exists(),6), (download(sw),f.requests[:5])
                def attach():
                    try: return pw.chromium.connect_over_cdp(f"http://127.0.0.1:{p}",timeout=1000)
                    except Exception: return None
                appview=wait(attach,8)
                assert appview
                ui=appview.contexts[0].pages[0]
                ui.locator(".item").first.wait_for(timeout=9000)
                def jobs():return ui.locator(".item").evaluate_all('''items=>items.map(e=>({name:e.querySelector('.file-name').textContent,status:e.dataset.status}))''')
                print("started",wait(jobs,5),flush=True)
                assert wait(lambda:jobs() and jobs()[0]['status']=='completed'),(jobs(),download(sw))
                dest=folder/jobs()[0]['name']
                assert dest.name=="browser-test.zip",dest
                assert dest.read_bytes()==payload(size)
                assert "browser-test" not in queue.read_text()
                print("Rill download OK",download(sw),flush=True)
                assert download(sw)[0]["state"]=="interrupted"
                popup.bring_to_front()
                popup.locator("#capture-label").click()
                assert not popup.locator("#capture").is_checked()
                page.bring_to_front()
                click(f"/slow/keep-in-chrome.zip?size=512000&delay=15")
                assert wait(lambda:any(x['state']=='complete' for x in download(sw)))
                assert len(jobs())==1
                print("toggle OK",download(sw),flush=True)
                popup.bring_to_front()
                popup.locator("#capture-label").click()
                assert popup.locator("#capture").is_checked()
                # The threshold must be checked before the extension pauses the file.
                popup.locator("#capture-size").select_option("1")
                assert wait(lambda:sw.evaluate("async()=> (await chrome.storage.local.get('captureMinMB')).captureMinMB")==1)
                page.bring_to_front()
                click("/slow/tiny.zip?size=262144&delay=15")
                assert wait(lambda:len([x for x in download(sw) if x["state"]=="complete"])==2)
                assert len(jobs())==1
                assert len([r for r in f.requests if "tiny.zip" in r["path"]]) == 1
                click("/slow/threshold.zip?size=1048576&delay=14")
                assert wait(lambda:(folder/"threshold.zip").is_file(),12),download(sw)
                assert (folder/"threshold.zip").read_bytes() == payload(1048576)
                assert wait(lambda:len(jobs())==2)
                popup.bring_to_front()
                popup.locator("#capture-size").select_option("0")
                assert wait(lambda:sw.evaluate("async()=> (await chrome.storage.local.get('captureMinMB')).captureMinMB")==0)
                print("Chrome size filter passed below and exactly at 1 MB",flush=True)
                # The one-shot flag lives in the extension session. Simulate
                # selecting its action menu, then let the real worker handle it.
                sw.evaluate('()=>RillCapture.oneShot(true)')
                page.bring_to_front()
                click(f"/slow/just-this.zip?size=512000&delay=15")
                assert wait(lambda:len([x for x in download(sw) if x['state']=='complete'])==3)
                assert not sw.evaluate("async()=> (await chrome.storage.session.get('keepNext')).keepNext")
                assert len(jobs())==2
                print("one-shot Chrome exception OK",flush=True)
                # A preflight can succeed, then a signed link can expire while
                # it waits for a slot. No HTML should be published as a ZIP.
                attempts = 0
                def expire(request):
                    nonlocal attempts
                    if request.path.startswith('/file/expired'):
                        attempts += 1
                        if attempts > 1:
                            request._headers(200,{'Content-Type':'text/html; charset=utf-8','Content-Length':'1024'})
                            request.wfile.write(b' ' * 1024)
                            return True
                f.before_request=expire
                reply=native(sw,{"action":"capture","url":f.base_url+"/file/expired.zip?size=1024","name":"expired.zip","size":1024})
                assert reply.get("ok"),reply
                assert wait(lambda:any(j["status"]=="failed" for j in jobs())),jobs()
                assert not (folder/"expired.zip").exists()
                assert "web page" in ui.locator(".item[data-status=failed] .activity").get_attribute("title")
                print("expired capture rejected OK",flush=True)
                # A stable redirect must be kept for future refreshes when
                # the CDN signature rotates. Refuse the initial signed URL.
                stable = '/stable/archive.zip?file=1'
                target = '/file/archive.zip?size=1048600&signature='
                count = 0
                def rotate(request):
                    nonlocal count
                    if request.path == stable:
                        count += 1
                        request._empty(302, Location=target + str(count))
                        return True
                    if request.path == target + "old":
                        request._empty(403)
                        return True
                f.before_request = rotate
                reply=native(sw,{"action":"capture", "url":f.base_url+target+"old",
                                "original":f.base_url+stable,"name":"archive.zip","size":1048600})
                assert reply.get("ok"),reply
                assert wait(lambda:(folder/"archive.zip").exists())
                assert (folder/"archive.zip").read_bytes()==payload(1048600)
                assert count == 2,count
                assert not any(r['path']==target+"old" for r in f.requests)
                print("stable redirect and rotated CDN signature OK",flush=True)
                denied=native(sw,{"action":"capture","url":f.base_url+target+"old","name":"private.zip"})
                assert denied.get("ok") is False and denied.get("keep") is True,denied
                f.before_request=None
                register(False,env)
                page.bring_to_front()
                click(f"/slow/fallback.zip?size=789012&delay=16")
                assert wait(lambda:len([x for x in download(sw) if x['state']=='complete'])==4)
                print("fallback OK",download(sw),flush=True)
                assert len(jobs())==4
            finally:
                try:
                    appview=pw.chromium.connect_over_cdp(f"http://127.0.0.1:{p}",timeout=2000)
                    ui=appview.contexts[0].pages[0]
                    screenshot(ui,'fromChrome')
                    ui.evaluate("window.ipc.postMessage(JSON.stringify({cmd:'window',action:'quit'}))")
                    time.sleep(.5)
                except Exception as e:print("app test connection:",str(e)[:150])
                ctx.close()
        print("clean shutdown")
if __name__=="__main__":run()
