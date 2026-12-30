// Both editors feed the same textarea. Rust still validates and commits the
// whole list in one operation, in input order, without rewriting signed URLs.
(() => {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const slots = 5, rowLimit = 50, linkLimit = 1000;
  const lines = (raw) => raw.split(/\r\n?|\n/).map((s) => s.trim()).filter((s) => s && !s.startsWith("#"));
  const address = /^https?:\/\//i;

  function readMagnet(raw) {
    try {
      const params = [...new URL(raw).searchParams];
      return {
        name: params.find(([key]) => key === "dn")?.[1].trim() || "",
        v1: params.some(([key, value]) =>
          /^xt(\.\d+)?$/i.test(key) && /^urn:btih:([a-f\d]{40}|[a-z2-7]{32})$/i.test(value)),
      };
    } catch { return { name: "", v1: false }; }
  }

  // Some copy buttons put a Base64 envelope on the clipboard. Only unwrap
  // an entire magnet, never look inside URLs or decode arbitrary payloads.
  function unpackMagnet(raw) {
    if (raw.length < 60 || raw.length > 24 * 1024) return raw;
    const value = raw.trim();
    if (!/^[A-Za-z0-9+/_-]+={0,2}$/.test(value)) return raw;
    try {
      const bytes = atob(value.replace(/-/g, "+").replace(/_/g, "/"));
      if (bytes.length > 16384 || !/^magnet:\?/i.test(bytes) || /[\x00-\x1f\x7f#]/.test(bytes)) return raw;
      const link = new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(bytes, c => c.charCodeAt(0)));
      return readMagnet(link).v1 ? link : raw;
    } catch { return raw; }
  }

  // Split pasted sequences only before a new absolute URL. Leave literal
  // spaces in paths and nested URLs in redirects or archive links intact.
  function normalize(raw) {
    return raw.split(/\r\n?|\n/).map((s) =>
      address.test(s.trimStart()) ? s.replace(/[ \t]+(?=https?:\/\/)/gi, "\n") : unpackMagnet(s),
    ).join("\n");
  }

  // A shared watch link refers to the video in a batch. A playlist without
  // a video still has to go through the picker.
  function batchURL(raw) {
    return RillPicker.isPlaylist(raw) ? RillPicker.videoURL(raw) : raw;
  }
  function key(raw) {
    const link = readLink(raw);
    if (!link) return null;
    const url = new URL(link.site === "YouTube" ? batchURL(raw) : raw);
    url.hash = "";
    return url.href;
  }

  const known = (n) => Number.isSafeInteger(n) && n >= 0;
  const fileKey = (name, size) => name && known(size) ? size + "/" + name.toLowerCase() : null;
  function suggested(raw) {
    const leaf = new URL(raw).pathname.split("/").pop();
    try {
      return decodeURIComponent(leaf).replace(/[\\/:*?"<>|\x00-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/g, "_");
    } catch { return leaf; }
  }
  // The desktop checks the full file name rules on submission.
  const badName = name => !!name && (/^[.]|[.]$|[\\/:*?"<>|\x00-\x1f]/.test(name) ||
    /^(con|prn|aux|nul|conin\$|conout\$|clock\$|(?:com|lpt)[0-9¹²³]) *(?:[.]|$)/i.test(name));
  const filters = {
    pdf: /\.pdf$/i, images: /\.(?:png|jpe?g|gif|webp|svg|avif|bmp|ico|tiff?|heic|jxl)$/i,
    archives: /\.(?:zip|7z|rar|tar|gz|xz|tgz|bz2|zst|cab|iso)$/i,
    videos: /\.(?:mp4|mov|mkv|m4v|webm|avi|mpeg|mpg)$/i,
    audio: /\.(?:mp3|m4a|flac|opus|wav|ogg|aac)$/i,
  };

  // This is a local view of the draft. Only Check files contacts download
  // servers, and only for selected direct links on the current page.
  function fileReview({ values, jobs, names, metadata, rpc, freeBytes, select, close }) {
    const root = $("link-block"), panel = document.createElement("section");
    panel.id = "file-review";
    panel.setAttribute("aria-label", "Review files");
    panel.innerHTML = [
      '<div class="review-toolbar"><button class="textlink" id="edit-links">' + ico("next", 14) + 'Edit links</button>',
      '<div class="grow"></div><span id="name-hint">Click a name to edit</span>',
      '<button class="textlink" id="keep-matches" hidden>Keep only matches</button>',
      '<select id="review-filter" aria-label="Filter files"><option value="">All files</option>',
      '<option value="pdf">PDF</option><option value="images">Images</option><option value="archives">Archives</option>',
      '<option value="videos">Videos</option><option value="audio">Audio</option><option value="matches">Possible duplicates</option>',
      '<option value="unchecked">Unchecked files</option></select></div>',
      '<div class="review-box"><div class="review-toolbar review-header">',
      '<input id="review-all" type="checkbox" aria-label="Select all matching files on all pages">',
      '<span id="review-count" class="grow" role="status"></span>',
      '<button id="skip-matches" class="textlink" hidden>Skip duplicates</button>',
      '<div id="review-pages" class="flex" hidden><button class="quiet" id="review-prev" aria-label="Previous files">' + ico("next", 14) + '</button>',
      '<span id="review-page"></span><button class="quiet" id="review-next" aria-label="Next files">' + ico("next", 14) + '</button></div></div>',
      '<div id="review-list" role="group" aria-label="Choose files and edit file names"></div></div>',
      '<div class="review-toolbar review-footer"><button class="textlink" id="check-files" aria-describedby="review-note">' + ico("search", 14) + '<span></span></button>',
      '<span id="review-note" role="status" class="grow"></span></div>',
    ].join("");
    root.insertBefore(panel, $("linkhint"));
    root.classList.toggle("reviewing", true);
    const filter = $("review-filter"), list = $("review-list"), all = $("review-all");
    const check = $("check-files"), note = $("review-note"), count = $("review-count");
    const keep = $("keep-matches"), skip = $("skip-matches"), back = $("edit-links");
    const prev = $("review-prev"), next = $("review-next"), dest = $("save-to");
    const history = new Map(), files = new Set(), seen = new Set(), items = [];
    for (const job of jobs) {
      if (job.zip || job.torrent || job.status === "failed") continue;
      const url = key(job.url);
      if (url && (!history.has(url) || job.status !== "completed"))
        history.set(url, job.status === "completed" ? "Downloaded" : "In queue");
      const signature = fileKey(job.name, job.total);
      if (signature) files.add(signature);
    }
    for (const raw of values) {
      const url = key(raw);
      if (url && seen.has(url)) continue;
      if (url) seen.add(url);
      const site = readLink(raw)?.site;
      const problem = !url ? "Invalid link" : !batchURL(raw) ? "Open playlist separately" : "";
      const direct = !site && !problem;
      items.push({ raw, url, site, problem, direct, keep: true, index: items.length + 1,
        leaf: direct ? suggested(raw) : "", info: metadata.get(raw) });
    }
    const title = item => item.info?.name || item.leaf;
    const needsCheck = item => item.direct && (!item.info || item.info.error);
    const alive = () => panel.isConnected && $("file-review") === panel;
    let busy = false, message = "", page = 0, shown = [], matching = [], free = null, folder;
    function sync() {
      select(items.filter(i => i.keep).map(i => i.raw));
      render();
    }
    function matches(item) {
      if (!filter.value) return true;
      if (filter.value === "matches") return !!item.match;
      if (filter.value === "unchecked") return needsCheck(item);
      if (item.site) return filter.value === "videos";
      return filters[filter.value].test(title(item));
    }
    function create(item) {
      const row = document.createElement("div");
      row.className = "review-item";
      row.innerHTML = '<input type="checkbox"><span class="review-index" aria-hidden="true"></span><i class="file-badge" aria-hidden="true"></i><div class="grow"><input type="text" autocomplete="off" spellcheck="false" maxlength="180" dir="auto">' +
        '<span class="review-meta ellipsis"></span></div><span class="review-match"></span>';
      row.querySelector(".review-index").textContent = item.index;
      const [box, name] = row.querySelectorAll("input");
      const paint = () => RillFiles.paint(row.querySelector(".file-badge"), {
        name: names.get(item.raw) || title(item), category: item.site ? "video" : "other", url: item.raw,
      });
      const status = row.querySelector(".review-meta"), badge = row.querySelector(".review-match");
      box.setAttribute("aria-label", "Include file " + item.index);
      name.setAttribute("aria-label", "File name " + item.index);
      status.id = "file-meta-" + item.index;
      badge.id = "file-match-" + item.index;
      for (const input of [box, name]) input.setAttribute("aria-describedby", status.id + " " + badge.id);
      box.onchange = () => { item.keep = box.checked; sync(); };
      name.value = names.get(item.raw) || "";
      name.onfocus = () => {
        if (!name.value) name.value = title(item);
        const suffix = name.value.match(/(?:\.tar)?\.[a-z0-9]{1,10}$/i);
        name.setSelectionRange(0, suffix?.index || name.value.length);
      };
      // Selecting the stem makes a short rename keep the extension. Pasting
      // a complete name must not append that same extension a second time.
      const replaceStem = text => {
        const suffix = name.value.slice(name.selectionEnd);
        if (!name.selectionStart && name.selectionEnd && suffix.startsWith(".") &&
            text?.toLowerCase().endsWith(suffix.toLowerCase())) name.select();
      };
      name.onpaste = e => replaceStem(e.clipboardData?.getData("text/plain"));
      name.onbeforeinput = e => replaceStem(e.data);
      name.onblur = () => { name.value = names.get(item.raw) || ""; };
      name.oninput = () => {
        const value = name.value.trim();
        if (value) names.set(item.raw, value);
        else names.delete(item.raw);
        paint();
        $("dialog-error").hidden = true;
        name.setAttribute("aria-invalid", String(badName(value)));
      };
      return { row, box, name, status, badge, paint };
    }
    function updateRow(item) {
      const { row, box, name, status, badge } = item.nodes ??= create(item);
      item.nodes.paint();
      box.checked = item.keep;
      name.disabled = !item.keep || !item.direct;
      name.placeholder = title(item) || item.problem || (item.site ? item.site + " video" : "Original file name");
      name.title = item.direct ? "Edit file name" : name.placeholder;
      name.setAttribute("aria-invalid", String(badName(names.get(item.raw))));
      const meta = [fmt.host(item.raw)], info = item.info;
      if (item.problem) meta.push(item.problem);
      else if (item.site) meta.push("Name from video title");
      else if (info?.error) meta.push(info.error);
      else if (info) {
        meta.push(known(info.size) ? fmt.bytes(info.size) : "Unknown size");
        meta.push(info.resumable == null ? "Resume unknown" : info.resumable ? "Can resume" : "No resume");
      } else if (item.checking) meta.push("Checking…");
      status.textContent = meta.join(" · ");
      status.title = status.textContent;
      badge.textContent = item.match;
      badge.title = item.match ? "Possible duplicate. Leave checked to keep both." : "";
      row.classList.toggle("warning", !!item.problem || !!info?.error);
      return row;
    }
    function summary() {
      const chosen = items.filter(i => i.keep), checked = chosen.filter(i => known(i.info?.size));
      const size = checked.reduce((sum, i) => sum + i.info.size, 0);
      const low = known(free) && size > free;
      const parts = [];
      if (chosen.some(i => i.info && !i.info.error)) {
        if (checked.length) parts.push(fmt.bytes(size) + (checked.length === chosen.length ? " total" : " known"));
        const unknown = chosen.length - checked.length;
        if (unknown) parts.push(unknown + (unknown === 1 ? " size unknown" : " sizes unknown"));
        if (known(free)) parts.push(fmt.bytes(free) + ($("use-rules").checked ? " free in default folder" : " free"));
        if (low) parts.push("Check disk space");
      }
      const failed = chosen.filter(i => i.info?.error).length;
      if (failed) parts.push(failed + (failed === 1 ? " check failed" : " checks failed"));
      note.classList.toggle("warning", low || !!failed || !!message);
      note.textContent = message || (busy ? "Checking selected files on this page…" : parts.join(" · ")) ||
        (!chosen.length ? "Select files to download." : chosen.some(i => i.direct)
          ? "Contacts selected sites. Skip for one-time links." : "Video links are checked at download time.");
    }
    // Never count the same URL twice. A name and size match is advisory.
    // Keep both unless the user explicitly chooses to skip matches.
    function render() {
      const found = new Map(), kept = new Set();
      for (const item of items) {
        const signature = fileKey(item.info?.name, item.info?.size);
        item.match = history.get(item.url) || (files.has(signature) ? "Name + size match"
          : found.has(signature) ? "Matches #" + found.get(signature) : "");
        // If the first copy is unchecked, preserve the next chosen copy.
        // Keep labels stable even while filtering for possible duplicates.
        item.skip = item.keep && (history.has(item.url) || files.has(signature) || kept.has(signature));
        if (signature && !found.has(signature)) found.set(signature, item.index);
        if (signature && item.keep) kept.add(signature);
      }
      matching = items.filter(matches);
      page = Math.min(page, Math.max(0, Math.ceil(matching.length / rowLimit) - 1));
      const start = page * rowLimit;
      const visible = matching.slice(start, start + rowLimit);
      if (!visible.length) list.textContent = "No matching files";
      else if (visible.length !== shown.length || visible.some((item, i) => item !== shown[i])) {
        list.replaceChildren(...visible.map(updateRow));
        list.scrollTop = 0;
      } else visible.forEach(updateRow);
      shown = visible;
      const n = matching.filter(i => i.keep).length;
      all.checked = n > 0 && n === matching.length;
      all.indeterminate = n > 0 && n < matching.length;
      all.disabled = !matching.length;
      count.textContent = items.filter(i => i.keep).length + " of " + items.length + " selected";
      keep.hidden = !filter.value || !matching.length;
      $("name-hint").hidden = !keep.hidden || !shown.some(i => i.keep && i.direct);
      skip.hidden = !matching.some(i => i.skip);
      $("review-pages").hidden = matching.length <= rowLimit;
      $("review-page").textContent = start + 1 + "–" + (start + shown.length) + " of " + matching.length;
      prev.disabled = !page;
      next.disabled = start + shown.length >= matching.length;
      const pending = shown.filter(i => i.keep && needsCheck(i));
      const complete = !busy && !pending.length && shown.some(i => i.keep && i.direct);
      check.hidden = !busy && !shown.some(i => i.direct);
      check.disabled = busy || !pending.length;
      check.classList.toggle("checked", complete);
      check.querySelector("span").textContent = complete ? "Files checked" : busy ? "Checking…" : pending.length && pending.every(i => i.info?.error)
        ? "Retry checks" : matching.length > rowLimit ? "Check page" : "Check files";
      check.title = complete ? "Selected direct links on this page have been checked."
        : "Contact selected sites on this page to check names, sizes and resume support. Skip for one-time links.";
      summary();
    }
    async function space(lookup) {
      const path = RillRouting.folderValue(dest.value);
      if (folder !== path) { folder = path; free = null; }
      const bytes = freeBytes();
      if (known(bytes)) free = bytes;
      summary();
      if (!lookup || !path || known(free) || !items.some(i => i.info || i.checking)) return;
      try {
        const result = await rpc("folder_space", { folder: path });
        if (alive() && folder === path) { free = result; summary(); }
      } catch {} // A space estimate is optional.
    }
    check.onclick = async () => {
      const batch = shown.filter(i => i.keep && needsCheck(i));
      if (busy || !batch.length) return;
      busy = true;
      message = "";
      batch.forEach(i => { i.checking = true; });
      render();
      space(true);
      try {
        const result = await rpc("check_files", { urls: batch.map(i => i.raw) });
        if (!alive()) return;
        if (!Array.isArray(result) || result.length !== batch.length || result.some(info => !info)) throw new Error();
        batch.forEach((item, i) => {
          item.info = result[i];
          if (!item.info.error) metadata.set(item.raw, item.info);
        });
      } catch {
        message = "Couldn’t check files. Retry or download without checking.";
      } finally {
        busy = false;
        batch.forEach(i => { i.checking = false; });
        if (alive()) render();
      }
    };
    filter.onchange = () => { page = 0; render(); };
    prev.onclick = () => { page--; render(); };
    next.onclick = () => { page++; render(); };
    all.onchange = () => { matching.forEach(i => { i.keep = all.checked; }); sync(); };
    keep.onclick = () => { items.forEach(i => { i.keep = matches(i); }); sync(); };
    skip.onclick = () => { matching.forEach(i => { if (i.skip) i.keep = false; }); sync(); };
    back.onclick = () => {
      if (!items.some(i => i.keep)) select(values);
      panel.remove();
      root.classList.toggle("reviewing", false);
      close();
    };
    panel.onkeydown = e => {
      if (e.key !== "Enter" || e.ctrlKey || e.metaKey || e.isComposing || !e.target.matches("input")) return;
      e.preventDefault();
      e.stopPropagation();
      if (e.target.type === "checkbox") e.target.click();
      else e.target.blur();
    };
    return {
      show() { sync(); space(true); filter.focus(); },
      space,
      validate() {
        const item = items.find(i => i.keep && (i.problem || badName(names.get(i.raw))));
        if (!item) return;
        filter.value = "";
        page = Math.floor(items.indexOf(item) / rowLimit);
        render();
        (item.problem ? item.nodes.box : item.nodes.name).focus();
        throw new Error(item.problem ? "Edit or uncheck link " + item.index + ". " + item.problem + "."
          : "Enter a valid file name without a path for file " + item.index + ".");
      },
    };
  }

  function open({ field, changed, jobs, concurrent = 3, rpc, freeBytes = () => null }) {
    const list = $("link-rows"), edit = $("row-mode"), plus = $("add-link");
    const mode = $("batch-limit"), hint = $("batch-note");
    const reviewFiles = document.createElement("button");
    reviewFiles.id = "review-files";
    reviewFiles.className = "textlink";
    reviewFiles.innerHTML = ico("search", 14) + "Review files";
    reviewFiles.title = "Select files, edit names or check download sizes";
    reviewFiles.hidden = true;
    plus.after(reviewFiles);
    const names = new Map(), metadata = new Map(), singleName = $("filename");
    let preview;
    // When the user narrows a batch to one file, the normal single-file
    // editor takes over. Clearing its name must also clear the override.
    singleName.addEventListener("input", () => {
      const [raw, second] = lines(field.value);
      const link = readLink(raw);
      if (preview || second || !link || link.site || RillPicker.isPlaylist(raw)) return;
      const name = singleName.value.trim();
      if (name) names.set(raw, name);
      else names.delete(raw);
    });
    reviewFiles.onclick = () => {
      preview = fileReview({
        values: lines(field.value), jobs, names, metadata, rpc, freeBytes,
        select(urls) {
          field.value = urls.join("\n");
          changed();
        },
        close() {
          preview = null;
          singleName.value = "";
          load(field.value);
          if (reviewFiles.hidden) focus();
          else reviewFiles.focus();
        },
      });
      preview.show();
    };
    $("save-to").addEventListener("change", () => preview?.space(true));
    const rows = [];
    let plain = false, queued, choice = 0, options = 0;
    function inQueue(id) {
      // Most opens are single downloads. Index active URLs only if needed.
      queued ??= new Set(jobs.filter(j => !j.zip && !j.torrent &&
        !["completed", "failed"].includes(j.status)).map(j => j.url));
      return queued.has(id);
    }

    const sync = () => {
      field.value = rows.map(r => r.input.value).join("\n");
      changed();
    };
    function focus(index = 0) {
      const target = rows[index]?.input || rows.at(-1)?.input || field;
      target.focus();
      target.setSelectionRange(target.value.length, target.value.length);
    }
    function create(value, i) {
      const line = document.createElement("div"), num = document.createElement("span");
      const input = document.createElement("input"), remove = document.createElement("button");
      const badge = document.createElement("span");
      line.className = "link-row";
      num.className = "link-index";
      num.textContent = i + 1;
      num.setAttribute("aria-hidden", "true");
      input.type = "text";
      input.value = value;
      input.id = "link-" + i;
      input.autocomplete = "off";
      input.spellcheck = false;
      input.placeholder = i ? "Paste another link" : "Paste a link or a list of links";
      input.setAttribute("aria-label", "Download link " + (i + 1));
      badge.className = "link-badge";
      badge.id = "link-state-" + i;
      input.setAttribute("aria-describedby", badge.id);
      remove.className = "quiet";
      remove.title = "Remove link " + (i + 1);
      remove.setAttribute("aria-label", remove.title);
      remove.innerHTML = ico("close", 14);
      remove.onclick = () => {
        const values = rows.map(r => r.input.value);
        values.splice(i, 1);
        draw(values, Math.max(1, values.length));
        sync();
        focus(i);
      };
      input.oninput = sync;
      input.onpaste = (e) => paste(e, i);
      input.onkeydown = (e) => {
        if (e.key !== "Enter" || e.ctrlKey || e.metaKey || e.isComposing) return;
        e.preventDefault();
        e.stopPropagation();
        if (i === rows.length - 1) plus.click();
        else focus(i + 1);
      };
      line.append(num, input, badge, remove);
      return { line, input, badge };
    }
    function draw(values, count = slots) {
      rows.length = 0;
      for (let i = 0; i < Math.max(count, values.length); i++) rows.push(create(values[i] || "", i));
      list.replaceChildren(...rows.map(r => r.line));
      list.hidden = plus.hidden = !rows.length;
      field.hidden = !!rows.length;
      $("links-label").htmlFor = rows.length ? rows[0].input.id : field.id;
      edit.textContent = rows.length ? "Text view" : "Add rows";
      edit.setAttribute("aria-pressed", String(!!rows.length));
      plus.disabled = rows.length >= rowLimit;
    }
    function load(raw, auto = true) {
      const values = lines(raw);
      if (values.length <= rowLimit && (rows.length || (auto && !plain && values.length > 1))) {
        draw(values);
      } else if (rows.length) {
        draw([], 0);
      }
      field.value = raw;
      changed();
    }
    function append(raw, at) {
      const normalized = normalize(raw);
      const incoming = lines(normalized);
      if (!incoming.length) return;
      if (!rows.length) {
        const previous = field.value.trim();
        load([previous, normalized.trim()].filter(Boolean).join("\n"));
        focus(Math.max(0, lines(field.value).length - 1));
        return;
      }
      const values = rows.map(r => r.input.value);
      const first = values.findIndex(s => !s.trim());
      const index = at ?? (first < 0 ? values.length : first);
      // Consume empty slots only. Pasting in the middle shifts later links.
      let empty = 0;
      while (empty < incoming.length && index + empty < values.length && !values[index + empty].trim()) empty++;
      const merged = values.slice(0, index).concat(incoming, values.slice(index + empty));
      while (merged.length && !merged.at(-1).trim()) merged.pop();
      if (merged.length > rowLimit) {
        load(merged.join("\n"), false);
      } else {
        draw(merged, rows.length);
        sync();
      }
      focus(index + incoming.length - 1);
    }
    function paste(e, index) {
      const raw = e.clipboardData?.getData("text/plain");
      if (!raw) return;
      const input = e.currentTarget;
      const whole = !input.value || (input.selectionStart === 0 && input.selectionEnd === input.value.length);
      const link = whole && unpackMagnet(raw);
      if (link && link !== raw) {
        e.preventDefault();
        input.value = link;
        if (index == null) changed();
        else sync();
        return;
      }
      if (index == null && plain) return;
      const normalized = normalize(raw);
      const entries = lines(normalized);
      if (!entries.length) return;
      // Keep ordinary editing and substitution inside a URL native.
      const after = !whole && input.selectionStart === input.value.length &&
        address.test(raw.trim()) && readLink(input.value);
      if (entries.length === 1 && !after && !(index != null && whole && normalized.includes("\n"))) return;
      e.preventDefault();
      if (index == null) {
        if (whole) { load(normalized); focus(entries.length); }
        else append(raw);
      } else {
        if (whole) input.value = "";
        const before = whole || input.selectionEnd === 0;
        append(normalized, index + (before ? 0 : 1));
      }
    }

    edit.onclick = () => {
      plain = !!rows.length;
      const values = lines(field.value);
      if (plain) {
        draw([], 0);
        field.value = values.join("\n");
      } else draw(values);
      changed();
      focus(plain ? 0 : Math.min(values.length, rows.length - 1));
    };
    plus.onclick = () => {
      if (rows.length >= rowLimit) return;
      const row = create("", rows.length);
      rows.push(row);
      list.append(row.line);
      plus.disabled = rows.length >= rowLimit;
      focus(rows.length - 1);
    };
    field.onpaste = (e) => paste(e);
    function showLimit(count) {
      const info = $("batch-info");
      $("batch-settings").hidden = info.hidden = count < 2;
      if (count < 2) return;
      mode.onchange = () => {
        choice = Number(mode.value);
        showLimit(count);
      };
      // If a row is briefly invalid while editing, restore the chosen limit
      // once enough links are present again.
      const available = Math.min(count, 12);
      if (available !== options) {
        options = available;
        mode.replaceChildren(new Option("Default (" + concurrent + ")", ""),
          ...Array.from({ length: available }, (_, i) => new Option(String(i + 1), String(i + 1))));
        mode.value = choice ? String(Math.min(choice, available)) : "";
      }
      const limit = Number(mode.value) || concurrent;
      info.textContent = mode.value
        ? "Up to " + limit + " at once for this batch. Your default stays at " + concurrent + "."
        : count > limit ? "Up to " + limit + " at once. " + (count - limit) + " more will wait for a slot."
        : "Up to " + count + " at once, as slots become available.";
    }
    function review(values, enabled) {
      const large = values.length > rowLimit;
      if (!preview && values.length === 1 && names.has(values[0])) singleName.value = names.get(values[0]);
      reviewFiles.hidden = !enabled || values.length > linkLimit;
      edit.disabled = large;
      edit.title = large ? "Use text view for more than 50 links" : "Switch between rows and plain text";
      if (enabled && values.length > linkLimit) {
        showLimit(0);
        hint.textContent = "This list has " + values.length + " links. Split it into groups of up to 1,000.";
        hint.hidden = false;
        return 0;
      }
      const seen = new Set();
      let invalid = 0, duplicates = 0, existing = 0;
      const inspect = (raw, row) => {
        let status = "", flag = "";
        if (raw && !raw.startsWith("#") && !/^magnet:/i.test(raw)) {
          const id = key(raw);
          if (!id) { invalid++; status = "Invalid URL"; flag = "invalid"; }
          else if (seen.has(id)) { duplicates++; status = "Repeated"; flag = "repeat"; }
          else {
            seen.add(id);
            if (inQueue(id)) { existing++; status = "In queue"; flag = "queued"; }
          }
        }
        if (row) {
          row.line.dataset.flag = flag;
          row.badge.textContent = status;
          row.badge.title = flag === "repeat" ? "Rill will download this link once."
            : flag === "queued" ? "Remove this row to avoid downloading another copy." : "";
          row.input.setAttribute("aria-invalid", String(flag === "invalid"));
        }
      };
      if (rows.length && !preview) rows.forEach(r => inspect(r.input.value.trim(), r));
      else if (enabled) values.forEach(s => inspect(s));
      const count = seen.size;
      showLimit(enabled ? count : 0);
      const note = [];
      if (invalid) note.push(invalid + " invalid");
      if (duplicates) note.push(duplicates + (duplicates === 1 ? " repeat skipped" : " repeats skipped"));
      if (existing) note.push(existing + " already in queue");
      const renamed = names.size && values.filter(raw => names.has(raw)).length;
      if (renamed) note.push(renamed + " renamed");
      if (enabled && count) note.unshift(count + (count === 1 ? " unique link" : " unique links"));
      hint.textContent = note.join(" · ");
      hint.hidden = !enabled || !note.length;
      return count;
    }
    function validate(values) {
      if (values.length > linkLimit) throw new Error("A batch can contain up to 1,000 links.");
      if (!preview && !reviewFiles.hidden && values.some(raw => badName(names.get(raw)))) reviewFiles.click();
      if (preview) return preview.validate();
      const first = rows.find(r => r.line.dataset.flag === "invalid");
      if (first) {
        first.input.focus();
        throw new Error("Check link " + (rows.indexOf(first) + 1) + ". Enter an HTTP or HTTPS URL.");
      }
    }
    return { load, focus, append, review, validate,
      filenames() {
        return Object.fromEntries(lines(field.value).filter(raw => names.has(raw)).map(raw => [raw, names.get(raw)]));
      },
      folderChanged() { preview?.space(document.activeElement !== $("save-to")); },
      get reviewing() { return !!preview; },
      get limit() { return $("batch-settings").hidden ? 0 : Number(mode.value); },
      get inRows() { return !!rows.length; },
    };
  }
  window.RillBatch = { open, lines, normalize, batchURL, readMagnet };
})();
