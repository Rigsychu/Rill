"""Playwright harness for isolated debug builds of Rill on Windows."""
import os,pathlib,socket,subprocess,time,sys,contextlib,json,tempfile
ROOT=pathlib.Path(__file__).resolve().parents[1]
sys.path[:0]=[str(ROOT/".tools/python"),str(ROOT/"tests")]
if (ROOT/".tools/browsers").is_dir():
    os.environ.setdefault("PLAYWRIGHT_BROWSERS_PATH",str(ROOT/".tools/browsers"))
(ROOT/".qa").mkdir(exist_ok=True)
from playwright.sync_api import sync_playwright
from fixture import fixture

def port():
    with socket.socket() as s:
        s.bind(('127.0.0.1',0))
        return s.getsockname()[1]
def screenshot(page,label):
    page.wait_for_timeout(250)
    page.screenshot(path=str(ROOT/'.qa'/f'{label}.png'),timeout=5000)
@contextlib.contextmanager
def app(root, initial="",exe=ROOT/"target/debug/Rill.exe",hidden=True,on_ready=None):
    p=port()
    env={**os.environ,'RILL_DATA_DIR':str(root),'NO_PROXY':'*'}
    if hidden:env['RILL_TEST_BACKGROUND']="1"
    env['RILL_TEST_PORT']=str(p)
    errors=[]
    proc=subprocess.Popen([exe]+([initial] if initial else []),env=env,cwd=exe.parent,creationflags=subprocess.CREATE_NO_WINDOW)
    page=None
    try:
        with sync_playwright() as pw:
            for i in range(40):
                if proc.poll() is not None: raise Exception("App exited",proc.returncode,(root/"startup-error.txt").read_text() if (root/"startup-error.txt").exists() else 'No diagnostic')
                try:
                    browser=pw.chromium.connect_over_cdp(f"http://127.0.0.1:{p}",timeout=1300)
                    break
                except Exception as e:
                    if i==39: raise
                    time.sleep(.16)
            try:
                ctx=browser.contexts[0]
                page=ctx.pages[0] if ctx.pages else ctx.wait_for_event('page',timeout=7000)
                page.set_default_timeout(5500)
                page.on('pageerror',lambda e:errors.append(str(e)))
                page.on('console',lambda m: print("console",m.text[:120]) if m.type=="error" else 0)
                page.locator('#new').wait_for(timeout=12000)
                page.locator('#folder[title^="Open "]').wait_for(timeout=12000)
                if on_ready: on_ready(proc.pid)
                yield page,errors
            finally:
                if proc.poll() is None and page:
                    try: page.evaluate("window.ipc.postMessage(JSON.stringify({cmd:'window',action:'quit'}))")
                    except Exception:pass
    finally:
        try: proc.wait(4)
        except subprocess.TimeoutExpired: proc.kill();proc.wait()
        if proc.returncode:
            raise RuntimeError(f"Rill test build exited with {proc.returncode}")
