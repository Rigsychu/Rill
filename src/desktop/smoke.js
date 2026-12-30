// Record startup failures even if a deferred script never reaches "ready".
// This script is injected only for a smoke test in an empty debug profile.
(() => {
  const send = body => window.ipc.postMessage(JSON.stringify(body));
  const fail = error => send({ cmd: "test_desktop_error", error: String(error).slice(0, 500) });
  window.addEventListener("error", event =>
    fail((event.filename || "desktop") + ":" + event.lineno + " " + event.message));
  window.addEventListener("unhandledrejection", event => fail(event.reason));

  const id = 2147483647;
  const byId = id => document.getElementById(id);
  function visible(id) {
    const el = byId(id);
    const box = el?.getBoundingClientRect();
    return box?.width > 0 && box.height > 0 && getComputedStyle(el).visibility === "visible";
  }
  async function waitFor(label, ready) {
    for (let n = 0; n < 40; n++) {
      if (ready()) return;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw new Error(label + " failed at " + innerWidth + "×" + innerHeight +
      " (mini visible=" + visible("mini-restore") + ", dialog=" + byId("dialog").open + ")");
  }
  function shortcut(key) {
    const mac = window.rillPlatform === "macos";
    byId("new").dispatchEvent(new KeyboardEvent("keydown", {
      key, ctrlKey: !mac, metaKey: mac, bubbles: true, cancelable: true,
    }));
  }
  async function check(snapshot) {
    const jobs = snapshot?.jobs?.length;
    const ipc = !!snapshot?.settings?.folder && Array.isArray(snapshot.jobs);
    const result = { cmd: "test_desktop_ready", jobs, ipc, platform: window.rillPlatform };
    try {
      const toolbar = () => visible("new") && visible("settings") && visible("options");
      const queue = () => visible("empty-title") &&
        byId("empty-title").textContent === "Ready to download" &&
        byId("count").textContent === String(jobs) &&
        byId("folder").title === "Open " + snapshot?.settings?.folder;
      await waitFor("Initial queue", () => toolbar() && queue());
      byId("settings").click();
      await waitFor("Settings", () => byId("dialog").open && visible("save-to") &&
        byId("save-to").value === snapshot.settings.folder &&
        byId("dialog").textContent.includes("Rill " + snapshot.version));
      byId("cancel").click();
      shortcut("n");
      await waitFor("New download shortcut", () => byId("dialog").open && visible("urls"));
      byId("cancel").click();
      shortcut("m");
      await waitFor("Mini window", () => visible("mini-restore") && !visible("new") &&
        Math.abs(innerWidth - 376) <= 2 && Math.abs(innerHeight - 116) <= 2);
      byId("mini-restore").click();
      await waitFor("Restored queue", () => toolbar() && queue() && innerWidth >= 819 && innerHeight >= 559);
      result.toolbarVisible = toolbar();
      result.queueRendered = queue();
    } catch (error) {
      result.error = String(error);
    }
    send(result);
  }
  // Ask the engine for another snapshot once the initial queue is on screen.
  window.rillTestDesktop = () => {
    const reply = window.rill.reply;
    window.rill.reply = message => {
      if (message.id !== id) return reply(message);
      window.rill.reply = reply;
      if (message.error) return fail(message.error);
      check(message.value).catch(fail);
    };
    send({ cmd: "snapshot", id });
  };
})();
