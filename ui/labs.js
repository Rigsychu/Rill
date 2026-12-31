window.RillLabs = function RillLabs(options) {
  "use strict";
  const { $, rpc, modalBox, click, submit, buttons, doneButton,
    esc, toast, refresh, go, saveSettings, localDate, state, watch } = options;
  const tuning = [
    ["smart_ranges", "Smart ranges", "Try larger chunks on slow sites, adjust connections sooner and start while Rill checks your mirrors."],
    ["predictive", "Predictive splitting", "Give idle connections part of a slow range before it holds up the whole file."],
    ["disk", "Disk-aware buffering", "Adjust write sizes as the drive responds."],
    ["shadow", "Shadow scheduler", "Estimate an alternative connection count in Download Doctor without extra traffic."],
  ];
  // Never enable extra data use, site history or alternate routes as a
  // side effect of picking a transfer preset.
  const extras = [
    ["memory", "Adaptive memory", "Remember useful connection counts per site on this computer for up to seven days."],
    ["endgame", "Endgame racing", "Race a slow final range. Both requests can use data, including on metered connections."],
    ["protocols", "Protocol racing", "Compare response times on separate ranges and prefer the faster route."],
  ];
  const profiles = {
    Standard: "Use Rill’s regular download engine. Your connection and speed limits still apply.",
    Adaptive: "Adjust connections, chunk sizes and disk writes as the download runs.",
    Custom: "Pick individual experiments for direct downloads.",
  };

  const gamingPresets = [
    [0, "Off", "Downloads run normally. Choose Balanced if you’re unsure where to start."],
    [15, "Competitive", "Rill slows downloads sooner to keep fast-paced games responsive."],
    [40, "Balanced", "Good for most games. Rill eases off when your connection slows down."],
    [100, "Speed first", "Keep downloads fast. Rill only slows them down when delays get large."],
  ];

  function open() {
    const labs = state().settings.labs;
    const option = ([key, title, description]) => `<label class="lab-option">
      <input type="checkbox" id="lab-${key}" ${labs[key] ? "checked" : ""}>
      <span>${title}<small>${description}</small></span></label>`;
    modalBox("labs", "Rill Labs", "sparkle", `
      <div>
        <div class="lbl"><strong id="transfer-title">Transfer tuning</strong><span>Experimental</span></div>
        <div class="gaming-presets" id="transfer-presets" role="radiogroup" aria-labelledby="transfer-title" aria-describedby="transfer-hint">
          ${Object.keys(profiles).map(name => `<label><input type="radio" name="tuning" value="${name}">${name}</label>`).join("")}
        </div>
        <p class="hint" id="transfer-hint" role="status"></p>
        <div class="lab-list" id="transfer-custom" hidden>${tuning.map(option).join("")}</div>
      </div>
      <div>
        <div class="lbl"><strong id="gaming-title">Gaming mode</strong>
          <button type="button" class="textlink" id="gaming-advanced" aria-controls="gaming-custom">Advanced</button></div>
        <div class="gaming-presets" id="gaming-presets" role="radiogroup" aria-labelledby="gaming-title" aria-describedby="gaming-hint">
          ${gamingPresets.map(([ms, label]) => `<label><input type="radio" name="gaming" value="${ms}">${label}</label>`).join("")}
        </div>
        <p class="hint" id="gaming-hint" role="status"></p>
        <div id="gaming-custom" hidden>
          <label class="lbl" for="lab-gaming">Extra delay <span>5–250 ms · 0 turns it off</span></label>
          <input type="number" min="0" max="250" id="lab-gaming" value="${labs.gaming_ms}">
          <p class="hint">Lower values slow downloads sooner. Rill measures how quickly download servers respond.</p>
        </div>
      </div>
      <details class="lab-extra" ${extras.some(([key]) => labs[key]) ? "open" : ""}>
        <summary>Site memory and racing</summary>
        <div class="lab-list">${extras.map(option).join("")}</div>
        <p class="hint" id="lab-network" role="status">Checking available routes…</p>
      </details>
      <details class="lab-extra" id="lab-routes" ${labs.interfaces.length ? "open" : ""}>
        <summary>Use two networks</summary>
        <div class="lab-pair">${["Primary", "Secondary"].map((name, i) => `<div>
          <label class="lbl" for="lab-link-${i}">${name} network</label>
          <select id="lab-link-${i}"></select></div>`).join("")}</div>
        <p class="hint">Choose two different networks to split eligible ranges. Smart ranges and endgame racing stay off while both are selected.</p>
        <label class="lbl" for="lab-budget">Secondary allowance <span>MiB per app session</span></label>
        <input type="number" min="1" max="4294967295" id="lab-budget" value="${labs.secondary_mib || 256}">
        <p class="hint">Counts ranges requested on the secondary address, even on cancellation. Excludes overhead, probes, full streams and system routing. Both networks may incur charges.</p></details>`,
      buttons("Save", "check"), true);
    const controls = tuning.map(([key]) => $("lab-" + key));
    const tuningRadios = $("transfer-presets").querySelectorAll("input");
    let custom;
    function chooseProfile(name) {
      if (!$("transfer-custom").hidden) custom = controls.map(input => input.checked);
      for (const radio of tuningRadios) radio.checked = radio.value === name;
      controls.forEach((input, i) => {
        input.checked = name === "Custom" ? (custom?.[i] ?? input.checked) : name === "Adaptive";
      });
      $("transfer-custom").hidden = name !== "Custom";
      $("transfer-hint").textContent = profiles[name];
    }
    const enabled = controls.filter(input => input.checked).length;
    chooseProfile(!enabled ? "Standard" : enabled === controls.length ? "Adaptive" : "Custom");
    for (const radio of tuningRadios) radio.onchange = () => chooseProfile(radio.value);
    const delay = $("lab-gaming");
    const advanced = $("gaming-advanced");
    const radios = $("gaming-presets").querySelectorAll("input");
    function showAdvanced(visible) {
      $("gaming-custom").hidden = !visible;
      advanced.setAttribute("aria-expanded", String(visible));
      advanced.textContent = visible ? "Hide advanced" : "Advanced";
    }
    function syncGaming() {
      const ms = delay.valueAsNumber;
      const preset = gamingPresets.find(([value]) => value === ms);
      for (const radio of radios) radio.checked = Number(radio.value) === ms;
      $("gaming-hint").textContent = preset ? preset[2] :
        Number.isInteger(ms) && ms >= 5 && ms <= 250 ? `Custom delay of ${ms} ms.` : "Choose a preset or enter a valid delay.";
      return preset;
    }
    showAdvanced(!syncGaming());
    click("gaming-advanced", () => showAdvanced($("gaming-custom").hidden));
    delay.oninput = syncGaming;
    for (const radio of radios) radio.onchange = () => {
      delay.value = radio.value;
      syncGaming();
    };
    const status = $("lab-network");
    function populate(addresses) {
      for (let i = 0; i < 2; i++) {
        const select = $("lab-link-" + i);
        const saved = select.options.length ? select.value : labs.interfaces[i];
        select.replaceChildren(new Option("Off", ""));
        for (const { name, address } of addresses) select.add(new Option(name + " · " + address, address));
        if (saved && !addresses.some(a => a.address === saved)) select.add(new Option("Unavailable · " + saved, saved));
        select.value = saved || "";
      }
    }
    populate([]);
    rpc("network_interfaces").then(info => {
      if (!status.isConnected) return;
      populate(info.addresses);
      status.textContent = info.h3 ? "HTTP/1.1, HTTP/2 and HTTP/3 available." : "HTTP/1.1 and HTTP/2 available in this build.";
    }).catch(() => { status.textContent = "Network list unavailable. Saved addresses kept."; });
    click("accept", () => submit(async () => {
      const interfaces = [0, 1].map(i => $("lab-link-" + i).value).filter(Boolean);
      if (interfaces.length && new Set(interfaces).size !== 2) {
        $("lab-routes").open = true;
        throw Error("Choose two different addresses or turn both off.");
      }
      const gaming_ms = $("lab-gaming").valueAsNumber;
      if (!Number.isInteger(gaming_ms) || gaming_ms !== 0 && (gaming_ms < 5 || gaming_ms > 250)) {
        showAdvanced(true);
        throw Error("Use 0 or a delay from 5 to 250 ms.");
      }
      const secondary_mib = interfaces.length ? $("lab-budget").valueAsNumber : 0;
      if (interfaces.length && (!Number.isInteger(secondary_mib) || !$("lab-budget").checkValidity())) {
        $("lab-routes").open = true;
        throw Error("Enter a positive secondary allowance in MiB.");
      }
      const next = { ...labs, interfaces, secondary_mib, gaming_ms };
      for (const [key] of [...tuning, ...extras]) next[key] = $("lab-" + key).checked;
      await saveSettings({ ...state().settings, labs: next });
      toast("Labs saved · New connections use the updated settings");
    }));
  }

  function deadline(job) {
    modalBox("deadline", "Finish by", "clock", `<div><label class="lbl" for="lab-time">Local time</label>
      <input type="datetime-local" id="lab-time" autofocus></div>
      <p class="hint">Rill gives earlier deadlines priority and adjusts the speed as progress changes. Speed limits still apply. Clear the time to remove the deadline.</p>`,
      buttons("Save", "check", "primary", '<button class="textlink" id="lab-clear">Clear</button>'));
    const input = $("lab-time");
    if (job.deadline) input.value = localDate(new Date(job.deadline));
    click("lab-clear", () => { input.value = ""; });
    click("accept", () => submit(async () => {
      if (!input.checkValidity()) throw Error("Choose a valid date and time.");
      const deadline = input.value ? new Date(input.value).getTime() : null;
      await rpc("deadline", { job: job.id, deadline });
      await refresh();
      toast(deadline ? "Deadline set" : "Deadline removed");
    }));
  }

  function doctor(job) {
    modalBox("doctor", "Download Doctor", "active", '<div id="lab-doctor"></div>', doneButton, true);
    const panel = $("lab-doctor");
    function render() {
      const data = state(), j = data.jobs.find(row => row.id === job.id);
      if (!j) { panel.textContent = "Download removed"; return; }
      const perf = data.performance || {}, metrics = perf.jobs?.[j.id];
      const stats = [], add = (name, value) => stats.push(`<div class="lab-stat"><span>${name}</span><b>${esc(String(value))}</b></div>`);
      add("Status", j.status === "downloading" ? "Downloading · " + fmt.speed(j.speed) : fmt.phase(j));
      add("Downloaded", fmt.bytes(j.done) + (j.total ? " of " + fmt.bytes(j.total) : ""));
      const eta = fmt.etaRange(j, perf);
      if (eta) add("Time left at recent speeds", eta);
      if (j.speed_limit) add("File limit", fmt.speed(j.speed_limit));
      if (!j.torrent && data.effective_limit) add("Direct download limit", fmt.speed(data.effective_limit));
      if (j.deadline && j.status !== "completed") {
        add("Finish by", fmt.date(j.deadline));
        const left = j.deadline - Date.now();
        if (j.total && left > 0) add("Average needed", fmt.speed(Math.ceil(1000 * (j.total - j.done) / left)));
        if (left <= 0 || j.eta && j.eta * 1000 > left) add("Timing", left <= 0 ? "Past deadline" : "Behind at this speed");
      }
      if (j.fusion) {
        add("Verified local data", fmt.bytes(j.fusion.reused));
        add("Verified peer data", fmt.bytes(j.fusion.peers));
      }
      if (j.mirrors?.length) add("Matched mirrors", j.matched_mirrors + " / " + j.mirrors.length);
      if (metrics) {
        if (metrics.resume_bytes != null && j.resumable) {
          // A completed disk save may reach the UI one tick before the
          // transfer counter catches up.
          add("Last resume point", metrics.resume_bytes > 0
            ? fmt.bytes(Math.min(j.done, metrics.resume_bytes)) : "Waiting for first save");
        }
        add("Active connections / limit", j.connections + " / " + metrics.ceiling);
        if (metrics.range_kib) add("Smart range size", "Up to " + fmt.bytes(metrics.range_kib * 1024));
        if (metrics.checking_mirrors) add("Mirrors", j.connections ? "Checking while downloading" : "Checking alternate links");
        else if (metrics.head_start) add("Saved during mirror checks", fmt.bytes(metrics.head_start));
        if (metrics.remembered) add("Remembered connections", metrics.remembered);
        if (metrics.write_kib) add("Disk writes", metrics.write_kib + " KiB · " + metrics.write_ms.toFixed(1) + " ms");
        if (metrics.splits) add("Range splits", metrics.splits);
        if (metrics.races) add("Endgame wins / races", metrics.wins + " / " + metrics.races);
        if (metrics.shadow_lanes) add("Shadow estimate", metrics.shadow_lanes + " connections · " + fmt.speed(metrics.shadow_bps));
      }
      if (!j.torrent && !j.quality) {
        if (perf.transport) add("Last route · app", perf.transport);
        if (perf.delay != null) add("Added HTTP delay · app", perf.delay + " ms");
        if (perf.gaming_limit) add("Gaming cap · app", fmt.speed(perf.gaming_limit));
      }
      let hint = j.error || j.note;
      if (!hint && j.status === "downloading") {
        if (j.primary_only) hint = "Only the original source is in use after a checksum mismatch.";
        else if (j.speed_limit && j.speed >= 0.95 * j.speed_limit) hint = "This download is near its file speed limit.";
        else if (!j.resumable && !j.torrent && !j.quality && !j.zip)
          hint = "Rill couldn’t confirm safe range requests. It’s using one stream.";
        else if (metrics?.sharing_site) hint = "Several downloads share this site’s connection limit. Rill reuses connections as they become available.";
        else if (metrics && j.connections >= metrics.ceiling) hint = "All available connection slots for this transfer are in use.";
      }
      const html = `<bdi>${esc(j.name)}</bdi>${stats.join("")}${hint ? `<p class="hint">${esc(hint)}</p>` : ""}`;
      if (panel.innerHTML !== html) panel.innerHTML = html;
    }
    watch(render);
    render();
  }

  function fusion(job) {
    const fields = [["map", "Trusted .rillmap", "pick_map"], ["reuse", "Local file to reuse", "pick_original"],
      ["torrent", "Public v1 torrent", "pick_peer"]];
    const plan = { map: null, reuse: null, torrent: null };
    modalBox("fusion", "Fusion & file repair", "sparkle", `
      <p class="hint">Use a trusted block map to verify each piece and the finished file. Reuse matching blocks from an older or damaged copy. Rill saves a new file and leaves the original intact.</p>
      <div><label class="lbl" for="lab-url">Direct link</label><input type="url" id="lab-url" placeholder="https://" autofocus></div>
      <div>${fields.map(([key, title]) => `<div class="lab-file"><span>${title}<small id="lab-path-${key}">${key === "map" ? "Required" : "Optional"}</small></span>
        <button class="secondary" id="lab-pick-${key}">Choose…</button></div>`).join("")}
        <p class="hint">Choosing a matching single-file torrent allows peers to see your IP when you start. Uploads are off. Speed limits can disable peer downloads.</p></div>
      <details><summary>Mirrors & SHA-256</summary>
        <label class="lbl" for="lab-mirrors">Mirror links · one per line</label><textarea id="lab-mirrors" rows="2"></textarea>
        <label class="lbl" for="lab-hash">Expected SHA-256</label><input type="text" id="lab-hash" spellcheck="false"></details>
      <div><button class="textlink" id="lab-create">Create a block map…</button>
        <p class="hint">Choose a known-good file. Rill writes a .rillmap beside it for future repairs or sharing.</p>
        <p role="status" id="lab-report"></p></div>`, buttons("Start download", "download"), true);
    $("lab-url").value = job?.url || "";
    $("lab-hash").value = job?.expected || job?.sha256 || "";
    $("lab-mirrors").value = job?.mirrors?.join("\n") || "";
    const report = $("lab-report");
    function pick(key, path) {
      plan[key] = path;
      $("lab-path-" + key).textContent = path || (key === "map" ? "Required" : "Optional");
      $("lab-pick-" + key).textContent = path ? "Clear" : "Choose…";
    }
    for (const [key, , command] of fields) click("lab-pick-" + key, async () => {
      const path = plan[key] ? null : await rpc(command);
      if (report.isConnected) pick(key, path);
    });
    click("lab-create", async () => {
      const button = $("lab-create");
      button.disabled = true;
      report.textContent = "Choose a file and wait for hashing to finish…";
      try {
        const result = await rpc("create_map");
        if (result && report.isConnected) {
          report.textContent = "Created " + result.map + " · " + fmt.bytes(result.size);
          pick("map", result.map);
        }
      } finally {
        button.disabled = false;
        if (!report.textContent.startsWith("Created ")) report.textContent = "";
      }
    });
    click("accept", () => submit(async () => {
      if (!plan.map) throw Error("Choose a trusted .rillmap first.");
      const input = { urls: $("lab-url").value.trim(), fusion: plan, sha256: $("lab-hash").value.trim() || null,
        mirrors: $("lab-mirrors").value.split(/\r?\n/).map(s => s.trim()).filter(Boolean) };
      await rpc("add", { input });
      go();
      await refresh();
      toast("Fusion download added");
    }));
  }
  return { open, deadline, doctor, fusion };
};
