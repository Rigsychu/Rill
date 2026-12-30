// Installed only in an explicitly requested debug smoke run. Ask the real
// engine for a snapshot and compare it to the already rendered queue.
(() => {
  const id = 2147483647;
  const reply = window.rill.reply;
  const send = body => window.ipc.postMessage(JSON.stringify(body));
  const byId = id => document.getElementById(id);
  function visible(id) {
    const el = byId(id);
    const box = el?.getBoundingClientRect();
    return box?.width > 0 && box.height > 0 && getComputedStyle(el).visibility === "visible";
  }
  window.rill.reply = message => {
    if (message.id !== id) return reply(message);
    window.rill.reply = reply;
    const snapshot = message.value;
    const jobs = snapshot?.jobs?.length;
    const ipc = !!snapshot?.settings?.folder && Array.isArray(snapshot.jobs);
    const check = remaining => {
      const toolbarVisible = visible("new") && visible("settings") && visible("options");
      const queueRendered = visible("empty-title") &&
        byId("empty-title").textContent === "Ready to download" &&
        byId("count").textContent === String(jobs) &&
        byId("folder").title === "Open " + snapshot?.settings?.folder;
      if (remaining && !(toolbarVisible && queueRendered)) {
        setTimeout(() => check(remaining - 1), 100);
        return;
      }
      send({ cmd: "test_desktop_ready", queueRendered, toolbarVisible, jobs, ipc });
    };
    check(40);
  };
  send({ cmd: "snapshot", id });
})();
