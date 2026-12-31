// Notes are untrusted text. Keep a little structure, but never load an
// image, follow a link, or turn GitHub's Markdown into HTML.
window.RillUpdates = function RillUpdates(options) {
  "use strict";
  const { $, rpc, send, click, modalBox, dismiss, busy, state, waiting } = options;
  // Keep the numeric version for the next stable update and extension sync.
  const buildLabel = () => state().version + (window.rillInstalledLabs ? " · Labs" : "");

  function append(parent, tag, text) {
    const node = document.createElement(tag);
    node.textContent = text;
    parent.append(node);
    return node;
  }
  function notes(parent, source) {
    let list = null;
    for (let line of source.split(/\r?\n/).slice(0, 500)) {
      line = line.trim();
      if (!line || line.startsWith("![") || /^\**\[(Windows installer|Download Rill)/.test(line)) continue;
      line = line.replace(/\[([^\]\n]{1,240})\]\([^\n)]{1,2048}\)/g, "$1").replace(/\*\*|\x60/g, "");
      if (/^[-*] /.test(line)) {
        list ??= append(parent, "ul", "");
        append(list, "li", line.slice(2));
      } else {
        list = null;
        const heading = /^#{1,4} /;
        append(parent, heading.test(line) ? "h4" : "p", line.replace(heading, ""));
      }
    }
    if (!parent.childElementCount) append(parent, "p", "This release has no notes.");
  }

  async function history(container) {
    const source = await rpc("changelog");
    if (!container.isConnected) return;
    const labs = window.rillPreview || window.rillInstalledLabs;
    const development = labs && /^## Unreleased\s*$/m.test(source);
    for (const section of source.split(/^## /m).slice(1)) {
      const [title, ...body] = section.split("\n");
      const number = title.match(/^\[?(\d+\.\d+\.\d+)/)?.[1];
      const preview = labs && (development ? title.trim() === "Unreleased" : number === state().version);
      if (!number && !preview) continue;
      const group = append(container, "details", "");
      group.open = container.childElementCount === 1;
      const installed = !labs && number === state().version;
      const previewTitle = window.rillInstalledLabs ? "Rill " + buildLabel() + " · Installed" : "Rill Labs · Preview";
      append(group, "summary", preview ? previewTitle : "Rill " + number + (installed ? " · Installed" : ""));
      const entry = append(group, "div", "");
      entry.className = "release-notes";
      notes(entry, body.join("\n"));
    }
  }

  function changelog() {
    modalBox("changelog", "Changelog", "clock", '<div id="release-history"></div>',
      '<button class="secondary" id="cancel">Done</button>', true);
    return history($("release-history"));
  }

  function progress({ done, total, installing }) {
    const meter = $("update-progress");
    if (!meter) return;
    if (installing) {
      $("cancel").disabled = true;
      meter.removeAttribute("value");
      $("update-headline").textContent = "Installing and restarting Rill…";
    } else {
      meter.value = done / total;
      $("update-headline").textContent = done === total ? "Verifying the update…" :
        "Downloading update · " + Math.floor(100 * done / total) + "%";
    }
  }

  function open() {
    modalBox("updates", "Check for updates", "refresh",
      '<section id="update-status" role="status"><div id="update-mark"></div>' +
        '<div><h3 id="update-headline"></h3><p id="update-info"></p></div></section>' +
      '<progress id="update-progress" aria-label="Update progress" max="1"></progress>' +
      '<section id="update-notes" hidden><h3>What’s new</h3><div class="release-notes"></div></section>' +
      '<p id="update-help" hidden></p><p id="update-idle" hidden>Pause or finish active and queued downloads before installing.</p>' +
      '<div id="release-history" hidden></div>',
      '<button id="update-history" class="textlink">Changelog</button><button class="secondary" id="cancel">Close</button>' +
      '<button class="primary" id="update-install" hidden>Update and restart</button>' +
      '<button class="primary" id="update-retry" hidden>Try again</button>', true);

    const headline = $("update-headline"), info = $("update-info"), meter = $("update-progress");
    const install = $("update-install"), cancel = $("cancel"), retry = $("update-retry");
    const local = $("release-history"), more = $("update-history");
    let offer = null, working = false;
    const mark = (name) => {
      $("update-mark").dataset.icon = name;
      $("update-mark").innerHTML = ico(name, 21);
    };
    const idle = () => {
      if (!headline.isConnected || working || !offer?.available) return;
      const active = state().jobs.some(job => !["paused", "completed", "failed", "scheduled"].includes(job.status));
      install.disabled = (!offer.managed && active) || waiting();
      $("update-idle").hidden = !active || !!offer.managed;
    };
    function showError(error) {
      mark("info");
      headline.textContent = "Couldn’t update Rill";
      info.textContent = error.message;
      meter.hidden = install.hidden = true;
      retry.hidden = false;
      $("update-help").hidden = $("update-idle").hidden = true;
      offer = null;
    }
    const platform = ({linux: "Linux", macos: "macOS"})[window.rillPlatform] || "Windows x64";
    function ready() {
      meter.hidden = true;
      mark("download");
      headline.textContent = "Rill " + offer.latest + " is available";
      info.textContent = "Installed " + buildLabel() + " · " + platform + " · " + fmt.bytes(offer.size);
      install.hidden = false;
      $("update-help").hidden = false;
      install.textContent = offer.managed ? "Open GitHub release" : "Update and restart";
      $("update-help").textContent = offer.managed
        ? "Your system manages this installation. Download Rill-Linux-x64.deb from the release, quit Rill and install the package to update."
        : "Rill will verify the Core package from GitHub and restart. Your queue, settings and optional media tools stay in place.";
      idle();
    }
    async function check() {
      mark("refresh");
      headline.textContent = "Checking GitHub…";
      info.textContent = "Installed " + buildLabel() + " · " + platform;
      meter.removeAttribute("value");
      meter.hidden = false;
      retry.hidden = true;
      $("update-notes").hidden = true;
      try {
        const release = await rpc("check_updates");
        if (!headline.isConnected) return;
        offer = release;
        if (!offer.available) {
          meter.hidden = true;
          mark("check");
          headline.textContent = "You’re up to date";
          info.textContent = "Rill " + buildLabel() + (!window.rillInstalledLabs && offer.latest === state().version ?
            " · Latest stable release" : " · GitHub’s latest release is " + offer.latest);
          local.hidden = false;
          more.hidden = true;
          return;
        }
        const body = $("update-notes").querySelector(".release-notes");
        body.replaceChildren();
        notes(body, offer.notes);
        $("update-notes").hidden = false;
        ready();
      } catch (error) {
        if (!headline.isConnected) return;
        showError(error);
        headline.textContent = "Couldn’t check for updates";
      }
    }
    click("update-install", async () => {
      if (working || waiting() || !offer?.available || install.disabled) return;
      if (offer.managed) {
        working = install.disabled = true;
        try { await rpc("open_release"); }
        catch (error) { showError(error); }
        finally { working = false; idle(); }
        return;
      }
      working = true;
      busy(true);
      $("dialog-close").disabled = true;
      install.hidden = more.hidden = local.hidden = true;
      meter.hidden = false;
      meter.removeAttribute("value");
      cancel.textContent = "Cancel";
      cancel.onclick = () => {
        send({ cmd: "cancel_update" });
        cancel.disabled = true;
      };
      headline.textContent = "Preparing the update…";
      $("update-status").scrollIntoView({ block: "nearest" });
      try {
        const result = await rpc("install_update", { token: offer.token, confirmed: true });
        if (!result?.canceled) return;
      } catch (error) {
        showError(error);
      }
      busy(false);
      working = false;
      $("dialog-close").disabled = cancel.disabled = more.hidden = false;
      cancel.textContent = "Close";
      click("cancel", dismiss);
      if (offer) ready();
    });
    click("update-history", changelog);
    click("update-retry", check);
    history(local).catch(() => { if (local.isConnected) local.hidden = true; });
    check();
    return idle;
  }

  // Preserve pending browser handoffs that still need a review dialog.
  function waitForLinks() {
    const install = $("update-install");
    if (install) install.disabled = true;
    if ($("update-progress") && $("dialog-close").disabled && !$("cancel").disabled)
      $("cancel").click();
  }
  return { open, progress, changelog, waitForLinks };
};
