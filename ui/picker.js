// New download uses the same picker for torrent files, ZIP members and videos.
// Keep selection independent of the filtered page, in the original preview order.
(() => {
  "use strict";
  const pageSize = 100, zipLimit = 500;
  const $ = (id) => document.getElementById(id);

  // Match quality::playlist_url, including video links shared from a playlist.
  function isPlaylist(raw) {
    const link = readLink(raw);
    if (!link || link.url.includes("\\")) return false;
    const authority = /^https?:\/\/([^/?#]+)/i.exec(link.url)[1];
    if (/[^\x00-\x7f]|%/.test(authority)) return false;
    const url = new URL(link.url), lists = url.searchParams.getAll("list");
    if (url.port || lists.length !== 1 || !/^[\w-]{2,128}$/.test(lists[0])) return false;
    if (link.site === "YouTube") return true;
    const path = url.pathname.replace(/\/$/, "");
    if (/^(?:(?:www|m|music)\.)?youtube\.com$/.test(url.hostname))
      return ["/playlist", "/watch", "/embed/videoseries"].includes(path);
    return /^(?:www\.)?youtube-nocookie\.com$/.test(url.hostname) && path === "/embed/videoseries";
  }

  // A watch link with a list ID can still be added as just that video.
  function videoURL(raw) {
    if (readLink(raw)?.site !== "YouTube") return null;
    const url = new URL(raw);
    const path = url.pathname.replace(/\/$/, "");
    const id = path === "/watch" ? url.searchParams.get("v") : path.split("/").pop();
    return "https://www.youtube.com/watch?v=" + id;
  }

  function open(kind, source, changed) {
    const video = kind === "playlist", zip = kind === "zip", entries = source.entries;
    const noun = video ? "videos" : "files";
    if (!entries?.length) throw new Error("No available " + noun + " were found.");
    const chosen = new Set(kind === "torrent" ? entries : []);
    const caption = (item) => video ? item.title : item.path;
    const list = $("picker-list"), search = $("picker-search"), all = $("picker-all");
    const clear = $("picker-clear"), prev = $("picker-prev"), next = $("picker-next");
    const count = $("picker-count"), note = $("picker-note"), pages = $("picker-pages");
    const label = $("picker-label"), bulk = $("picker-bulk");
    let matches = entries, offset = 0, rows = [];
    const tips = [];
    if (zip) {
      tips.push("Files are saved separately without their folders.");
      if (entries.length > zipLimit) tips.push("Select up to 500 at a time.");
    }
    if (source.truncated) tips.push("Only the first 500 videos were checked.");
    if (source.skipped) {
      const unit = video ? (source.skipped === 1 ? "video" : "videos") : (source.skipped === 1 ? "entry" : "entries");
      tips.push(source.skipped + (video ? " unavailable or duplicate " : " unsupported ") + unit + " skipped.");
    }
    note.textContent = tips.join(" ");
    note.hidden = !tips.length;
    label.textContent = video ? source.title : zip ? "ZIP archive · " + fmt.bytes(source.size) : "Torrent files";
    label.title = label.textContent;
    list.ariaLabel = video ? "Playlist videos" : zip ? "Files in ZIP" : "Torrent files";
    search.value = "";
    search.hidden = entries.length <= 8;
    search.placeholder = search.ariaLabel = "Filter " + noun;
    clear.ariaLabel = "Clear selection";

    function sync() {
      const picked = matches.reduce((n, entry) => n + chosen.has(entry), 0);
      const limit = zip && chosen.size + matches.length - picked > zipLimit;
      all.checked = !!matches.length && picked === matches.length;
      all.indeterminate = picked > 0 && !all.checked;
      all.disabled = limit || !matches.length;
      all.title = limit ? "Filter the list to select up to 500 files." : "";
      bulk.textContent = search.value.trim() ? "All matches" : "All";
      all.ariaLabel = search.value.trim() ? "Select all matching " + noun : "Select all " + noun;
      clear.disabled = !chosen.size;
      const total = [...chosen].reduce((n, entry) => n + (entry.size || 0), 0);
      count.textContent = chosen.size + " of " + entries.length + " selected" +
        (video || !chosen.size ? "" : " · " + fmt.bytes(total));
      for (const { box, entry } of rows) {
        box.checked = chosen.has(entry);
        // Keep unchecked rows reachable by keyboard at the selection limit.
        box.setAttribute("aria-disabled", String(zip && !box.checked && chosen.size >= zipLimit));
      }
    }

    function move(position) {
      if (!matches.length) return;
      const index = Math.max(0, Math.min(position, matches.length - 1));
      const page = Math.floor(index / pageSize) * pageSize;
      if (page !== offset) {
        offset = page;
        draw();
      }
      rows[index - page].box.focus();
    }

    function makeRow(entry, i) {
      const label = document.createElement("label");
      const box = document.createElement("input");
      const name = document.createElement("span"), size = document.createElement("span");
      label.className = "picker-row";
      box.setAttribute("type", "checkbox");
      box.id = "picker-item-" + entry.index;
      box.dataset.index = entry.index;
      box.tabIndex = i === 0 ? 0 : -1;
      box.setAttribute("aria-describedby", "picker-keys");
      name.className = "grow ellipsis";
      name.setAttribute("dir", "auto");
      name.textContent = caption(entry);
      size.className = "picker-size";
      size.textContent = video ? fmt.duration(entry.duration) : fmt.bytes(entry.size);
      label.title = caption(entry) + (zip ? "\n" + entry.method + " · " + fmt.bytes(entry.compressed) + " compressed" : "");
      label.append(box, name, size);
      box.onfocus = () => {
        for (const row of rows) row.box.tabIndex = row.box === box ? 0 : -1;
      };
      box.onchange = () => {
        if (box.checked && zip && chosen.size >= zipLimit) {
          box.checked = false;
          count.textContent = "500 selected · Clear a file to add another.";
          return;
        }
        if (box.checked) chosen.add(entry);
        else chosen.delete(entry);
        sync();
        changed();
      };
      box.onkeydown = (event) => {
        if (event.ctrlKey || event.metaKey) return;
        const index = offset + i;
        const target = { ArrowDown: index + 1, ArrowUp: index - 1, Home: 0, End: matches.length - 1 }[event.key];
        if (target === undefined && event.key !== "Enter") return;
        event.preventDefault();
        event.stopPropagation();
        if (event.key === "Enter") box.click();
        else move(target);
      };
      return { box, label, entry };
    }

    // A preview can contain ten thousand paths. Only create one page of nodes.
    function draw() {
      rows = matches.slice(offset, offset + pageSize).map(makeRow);
      list.replaceChildren(...rows.map((r) => r.label));
      if (!rows.length) list.textContent = "No " + noun + " match this filter.";
      list.scrollTop = 0;
      pages.hidden = matches.length <= pageSize;
      prev.disabled = offset === 0;
      next.disabled = offset + pageSize >= matches.length;
      $("picker-range").textContent = (offset + 1) + "–" + (offset + rows.length) + " of " + matches.length;
      sync();
    }
    prev.onclick = () => move(offset - pageSize);
    next.onclick = () => move(offset + pageSize);
    search.oninput = () => {
      const query = search.value.trim().toLowerCase();
      matches = query ? entries.filter((entry) => caption(entry).toLowerCase().includes(query)) : entries;
      offset = 0;
      draw();
    };
    search.onkeydown = (event) => {
      if (event.ctrlKey || event.metaKey || !["Enter", "ArrowDown"].includes(event.key)) return;
      event.preventDefault();
      event.stopPropagation();
      move(0);
    };
    all.onkeydown = (event) => {
      if (event.key === "Enter" && !event.ctrlKey && !event.metaKey) {
        event.preventDefault();
        event.stopPropagation();
        all.click();
      }
    };
    all.onchange = () => {
      for (const entry of matches) {
        if (all.checked) chosen.add(entry);
        else chosen.delete(entry);
      }
      sync();
      changed();
    };
    clear.onclick = () => {
      chosen.clear();
      sync();
      changed();
      if (!all.disabled) all.focus();
      else search.focus();
    };
    draw();
    return {
      get count() { return chosen.size; },
      selected: () => entries.filter((entry) => chosen.has(entry)),
      focus: () => search.hidden ? move(0) : search.focus(),
      close() {
        // Hidden controls stay in the form. Release the previous preview and
        // its page of rows when the user changes the source or goes back.
        list.replaceChildren();
        search.oninput = search.onkeydown = all.onchange = all.onkeydown = null;
        clear.onclick = prev.onclick = next.onclick = null;
      },
    };
  }

  window.RillPicker = Object.freeze({ isPlaylist, videoURL, open });
})();
