// Rill LAN lives outside the download queue. Only a native file selection
// can create an outgoing session. Keep invites out of URLs and browser storage.
window.RillLan = function RillLan(options) {
  "use strict";
  const { $, rpc, modalBox } = options;

  async function open() {
    modalBox("lan", "Rill LAN", "link",
      '<p id="lan-summary" role="status">Checking LAN status…</p>' +
      '<section id="lan-send" hidden><label class="lbl" for="lan-pick">Send one file</label>' +
        '<button type="button" class="secondary" id="lan-pick">Choose file…</button>' +
        '<p class="hint">Only the selected file is shared. Invitations expire after 30 minutes.</p></section>' +
      '<section id="lan-get" hidden><label class="lbl" for="lan-code">Receive a file</label>' +
        '<div class="flex"><input type="password" id="lan-code" maxlength="128" autocomplete="off" spellcheck="false" placeholder="Paste a private invitation">' +
        '<button class="secondary" id="lan-pair">Pair</button></div>' +
        '<p class="hint">Pair only with someone you trust. You can review the file before saving it.</p></section>' +
      '<section class="release-notes" id="lan-details" hidden><strong><bdi id="lan-name"></bdi></strong>' +
        '<p id="lan-size"></p><progress id="lan-progress" aria-label="Transferred bytes" hidden></progress>' +
        '<p class="hint" id="lan-checksum"></p><p id="lan-path"></p></section>' +
      '<section id="lan-select" hidden><label class="lbl" for="lan-network">Private network address</label>' +
        '<div class="flex"><select id="lan-network"></select><button class="primary" id="lan-share">Start sharing</button></div>' +
        '<p class="hint">The first device to pair gets exclusive access for up to 30 minutes.</p></section>' +
      '<section id="lan-invitation" hidden><label class="lbl" for="lan-invite">Private invitation</label>' +
        '<div class="flex"><input type="password" id="lan-invite" readonly autocomplete="off">' +
        '<button class="secondary" id="lan-copy">Copy invitation</button></div>' +
        '<p class="hint">Send this code privately. Anyone on your subnet with it can pair first.</p></section>' +
      '<p id="lan-help" class="hint" hidden></p>',
      '<button class="textlink" id="lan-stop" hidden>Stop sharing</button>' +
      '<button class="secondary" id="cancel">Close</button>' +
      '<button class="primary" id="lan-action" hidden></button>', true);

    const summary = $("lan-summary");
    const code = $("lan-code"), network = $("lan-network"), invite = $("lan-invite");
    const action = $("lan-action"), stop = $("lan-stop"), copy = $("lan-copy");
    const error = $("dialog-error"), help = $("lan-help"), meter = $("lan-progress");
    let session, phase, timer, running = false, generation = 0;
    const call = (action, fields = {}) => rpc("lan", { action, session, ...fields });
    const visible = (id, show) => { $(id).hidden = !show; };

    function render(view) {
      if (!summary.isConnected) return;
      if (session !== view.session) {
        network.replaceChildren();
        for (const ip of view.addresses || []) network.add(new Option(ip, ip));
        copy.textContent = "Copy invitation";
      }
      session = view.session;
      phase = view.phase;
      const idle = phase === "idle", selected = phase === "selected";
      const sending = phase === "sharing", saved = phase === "saved";
      const file = view.file || (selected || phase === "hashing" ? view : null);
      const left = Math.max(0, Math.ceil((view.expires * 1000 - Date.now()) / 60000));
      const descriptions = {
        idle: "Share directly between two devices on the same private IPv4 network. Transfers are encrypted.",
        selected: "Review your file and choose the address on the network you share with the receiver.",
        hashing: "Preparing the file and calculating its SHA-256 checksum…",
        sharing: (view.paired ? "One device paired" : "Waiting for a device") + " · " + left + " min left",
        pairing: "Connecting to the sender…",
        paired: "Paired. Check the file name, size and checksum before choosing a folder.",
        receiving: "Receiving the file over your private network…",
        paused: view.interrupted ? "Transfer interrupted. Check the sender, network and available space, then resume." : "Transfer paused.",
        verifying: "Verifying the saved bytes against the sender’s SHA-256 checksum…",
        saved: "File saved and SHA-256 verified.",
        failed: view.message,
        expired: "Sharing ended. This invitation has expired.",
      };
      if (summary.textContent !== descriptions[phase]) summary.textContent = descriptions[phase];
      visible("lan-send", idle);
      visible("lan-get", idle);
      visible("lan-details", !!file);
      visible("lan-select", selected);
      visible("lan-invitation", sending && !!view.invite);
      if (!idle) code.value = "";
      if (invite.value !== (view.invite || "")) invite.value = view.invite || "";
      if (file) {
        $("lan-name").textContent = file.name;
        $("lan-size").textContent = (view.done != null && (!sending || view.paired) ?
          fmt.bytes(view.done) + " of " : "") + fmt.bytes(file.size);
        $("lan-checksum").textContent = file.sha256 ? "SHA-256 · " + file.sha256 : "";
        $("lan-path").textContent = view.saved || "";
        meter.hidden = view.done == null || (sending && !view.paired);
        meter.max = file.size || 1;
        meter.value = view.done || 0;
      }
      const note = sending ? "Sharing continues when you close this window. Stop sharing here or quit Rill to revoke access." :
        ["receiving", "paused", "verifying"].includes(phase) ? "Keep Rill running to finish or resume. Cancelling discards the partial file." :
        saved && view.warning ? "Your system could not mark this file as a download. Check it before opening." : "";
      help.hidden = !note;
      help.textContent = note;
      stop.hidden = idle;
      stop.textContent = sending ? "Stop sharing" : ["failed", "saved", "expired"].includes(phase) ? "Start over" :
        ["receiving", "paused"].includes(phase) ? "Discard transfer" : "Cancel";
      action.hidden = !["paired", "receiving", "paused"].includes(phase);
      action.textContent = phase === "paired" ? "Save to folder…" : phase === "paused" ? "Resume" : "Pause";
    }

    function report(e) {
      if (!summary.isConnected) return;
      error.textContent = e.message || String(e);
      error.hidden = false;
    }

    async function poll() {
      if (!summary.isConnected || running) return;
      const current = generation;
      try {
        const view = await call("status");
        if (current === generation) render(view);
      } catch (e) { report(e); }
      if (summary.isConnected && current === generation && !["idle", "expired", "failed", "saved"].includes(phase))
        timer = setTimeout(poll, 500);
    }

    function bind(id, fn) {
      const button = $(id);
      button.onclick = async () => {
        if (running) return;
        running = true;
        generation++;
        clearTimeout(timer);
        error.hidden = true;
        button.disabled = true;
        try { await fn(); } catch (e) { report(e); }
        finally {
          running = false;
          button.disabled = false;
          await poll();
        }
      };
    }

    bind("lan-pick", () => rpc("pick_lan"));
    bind("lan-pair", () => call("pair", { invite: code.value.trim() }));
    code.onkeydown = e => {
      if (e.key === "Enter") { e.preventDefault(); $("lan-pair").click(); }
    };
    bind("lan-share", () => call("share", { address: network.value }));
    bind("lan-copy", async () => {
      await rpc("copy", { text: invite.value });
      copy.textContent = "Copied";
    });
    bind("lan-stop", () => call("stop"));
    bind("lan-action", async () => {
      if (phase === "paired") {
        const folder = await rpc("choose_folder");
        if (folder && summary.isConnected) await call("receive", { folder });
      } else if (phase === "receiving" || phase === "paused") {
        await call(phase === "paused" ? "resume" : "pause");
      }
    });
    await poll();
  }

  return { open };
};
