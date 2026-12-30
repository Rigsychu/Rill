// A settings draft. Read the rows in display order only when the user saves.
(() => {
  "use strict";
  const maximum = 128;
  const unix = ["linux", "macos"].includes(window.rillPlatform);
  // A native Unix folder name may end in a space. Keep the exact path
  // returned by the chooser for validation, space checks and submission.
  const folderValue = value => unix ? value : value.trim();

  function validHost(host) {
    if (host.length > 1024 || /[\s\p{Cc}%/\\?#@]/u.test(host) || new TextEncoder().encode(host).length > 1024) return false;
    const ipv6 = host.startsWith("[") && host.endsWith("]");
    if (!ipv6 && host.includes(":")) return false;
    try {
      const name = new URL("https://" + host).hostname.replace(/\.$/, "");
      if (ipv6) return name.startsWith("[");
      if (/^\d+\.\d+\.\d+\.\d+$/.test(name)) return host.replace(/\.$/, "") === name;
      return name.length <= 253 && name.split(".").every((part) =>
        /^[a-z0-9-]{1,63}$/.test(part) && !part.startsWith("-") && !part.endsWith("-"));
    } catch {
      return false;
    }
  }

  // Give immediate feedback on spelling. Rust also checks the volume and
  // existing directories when applying the settings and adding a download.
  function validFolder(path) {
    if (unix) {
      if (!path.startsWith("/")) return false;
      const names = path.slice(1).split("/");
      if (!names.at(-1)) names.pop();
      const encoder = new TextEncoder();
      return names.every(part => part && part !== "." && part !== ".." &&
        !/\p{Cc}/u.test(part) && encoder.encode(part).length <= 255);
    }
    if (!/^[a-z]:[\\/]/i.test(path)) return false;
    const names = path.slice(3).split(/[\\/]/);
    if (!names.at(-1)) names.pop();
    return names.every((part) =>
      part && part.length <= 255 && part.trim() === part && !part.endsWith(".") &&
      !/[<>:"|?*\p{Cc}]/u.test(part) &&
      !/^(con|prn|aux|nul|conin\$|conout\$|clock\$|(?:com|lpt)[0-9¹²³])$/i.test(part.split(".")[0].trimEnd()));
  }

  function issue({ host, category, folder }, categories) {
    if (!host && !category) return ["host", "Enter a website or select a file type."];
    if (host && !validHost(host)) return ["host", "Enter just the website name, such as example.com."];
    if (category && !Object.hasOwn(categories, category)) return ["category", "Select a valid file type."];
    if (!folder) return ["folder", "Choose a folder or type its full path."];
    if (!validFolder(folder)) return ["folder", unix
      ? "Enter the full folder path, starting with /."
      : "Enter a valid local folder, such as C:\\Downloads\\Work."];
    return null;
  }

  function mount(panel, saved, { categories, chooseFolder, show }) {
    panel.innerHTML = `
      <div class="studio-head routing-head">
        <div class="grow"><strong class="subheading">Automatic folders</strong>
          <p>Use a website, a file type, or both. The first matching rule wins.</p>
        </div>
        <button type="button" class="secondary" id="add-rule">${ico("plus", 16)}Add rule</button>
      </div>
      <div id="routing-empty">
        <div class="routing-example" aria-hidden="true">
          <span>${ico("documents", 18)}Documents</span>${ico("right", 17)}<span>${ico("folderopen", 18)}Work</span>
        </div>
        <strong>No folder rules yet</strong>
        <p>New downloads use your default folder until you add a rule.</p>
      </div>
      <ol id="routing-list" aria-label="Folder rules in priority order"></ol>
      <p class="routing-note">${ico("info", 15)}<span>Websites include subdomains. Choosing a folder when adding a download overrides these rules.</span></p>
      <span id="routing-status" role="status"></span>`;
    const add = panel.querySelector("#add-rule");
    const empty = panel.querySelector("#routing-empty");
    const list = panel.querySelector("#routing-list");
    const status = panel.querySelector("#routing-status");
    const rows = () => [...list.children];
    const field = (row, name) => row.querySelector(".rule-" + name);

    function update() {
      const all = rows();
      add.disabled = all.length >= maximum;
      add.title = add.disabled ? "Up to " + maximum + " rules" : "";
      empty.hidden = !!all.length;
      list.hidden = !all.length;
      all.forEach((row, i) => {
        const n = i + 1;
        field(row, "name").textContent = "Rule " + n;
        field(row, "host").ariaLabel = "Website for rule " + n;
        field(row, "category").ariaLabel = "File type for rule " + n;
        field(row, "folder").ariaLabel = "Save to folder for rule " + n;
        field(row, "up").disabled = !i;
        field(row, "down").disabled = n === all.length;
        for (const [key, label] of Object.entries({
          up: `Move rule ${n} up`, down: `Move rule ${n} down`, remove: `Remove rule ${n}`,
          browse: `Browse for rule ${n} folder`,
        })) {
          const button = field(row, key);
          button.ariaLabel = button.title = label;
        }
      });
    }

    function move(row, offset) {
      const all = rows(), from = all.indexOf(row), to = from + offset;
      if (!all[to]) return;
      const focused = document.activeElement;
      if (offset < 0) list.insertBefore(row, all[to]);
      else list.insertBefore(all[to], row);
      update();
      const target = focused.disabled ? field(row, offset < 0 ? "down" : "up") : focused;
      target.focus({ preventScroll: true });
      row.scrollIntoView({ block: "nearest" });
      status.textContent = `Moved rule ${from + 1} to position ${to + 1}.`;
    }

    function append(rule = {}) {
      const row = document.createElement("li");
      row.className = "routing-rule";
      row.innerHTML = `
        <div class="rule-tools">
          <label class="toggle-row"><input type="checkbox" class="rule-enabled" role="switch"><strong class="rule-name"></strong></label>
          <span class="rule-off">Off</span><span class="grow"></span>
          <button type="button" class="quiet rule-up" aria-keyshortcuts="Alt+ArrowUp">${ico("arrowup", 16)}</button>
          <button type="button" class="quiet rule-down" aria-keyshortcuts="Alt+ArrowDown">${ico("arrowdown", 16)}</button>
          <button type="button" class="quiet remove rule-remove">${ico("trash", 16)}</button>
        </div>
        <div class="rule-fields">
          <label><span class="lbl">Website</span>
            <input type="text" class="rule-host" spellcheck="false" autocomplete="off" dir="ltr" placeholder="Any website"></label>
          <label><span class="lbl">File type</span><select class="rule-category"></select></label>
          <div class="rule-destination">
            <label class="grow"><span class="lbl">Save to</span>
              <input type="text" class="rule-folder" spellcheck="false" autocomplete="off" dir="ltr" placeholder="Choose a folder"></label>
            <button type="button" class="secondary rule-browse">${ico("folderopen", 17)}</button>
          </div>
        </div>
        <p class="rule-error error-text" role="alert" hidden></p>`;
      const host = field(row, "host"), category = field(row, "category"), folder = field(row, "folder");
      const browse = field(row, "browse"), error = field(row, "error"), enabled = field(row, "enabled");
      enabled.checked = rule.enabled !== false;
      host.value = rule.host || "";
      folder.value = folder.title = rule.folder || "";
      category.append(new Option("Any type", ""));
      for (const [key, name] of Object.entries(categories)) category.append(new Option(name, key));
      if (rule.category && !Object.hasOwn(categories, rule.category))
        category.append(new Option("Unknown type", rule.category));
      category.value = rule.category || "";
      row.oninput = () => {
        folder.title = folder.value;
        error.hidden = true;
        for (const input of [host, category, folder]) input.removeAttribute("aria-invalid");
      };
      browse.onclick = async () => {
        const previous = folder.value, focused = document.activeElement === browse;
        browse.disabled = true;
        error.hidden = true;
        try {
          const dir = await chooseFolder(previous.trim());
          if (dir && row.isConnected && folder.value === previous) {
            folder.value = dir;
            row.oninput();
          }
        } catch (err) {
          error.textContent = err?.message || "Could not open the folder picker.";
          error.hidden = false;
        } finally {
          browse.disabled = false;
          if (focused && document.activeElement === document.body && row.isConnected) browse.focus();
        }
      };
      field(row, "up").onclick = () => move(row, -1);
      field(row, "down").onclick = () => move(row, 1);
      row.onkeydown = (event) => {
        // The dialog normally treats Enter in an input as Save changes.
        if (event.key === "Enter" && event.target === enabled && !event.ctrlKey && !event.metaKey) {
          event.preventDefault();
          event.stopPropagation();
          enabled.click();
          return;
        }
        if (!event.altKey || event.target === category || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
        event.preventDefault();
        move(row, event.key === "ArrowUp" ? -1 : 1);
      };
      field(row, "remove").onclick = () => {
        const index = rows().indexOf(row);
        row.remove();
        update();
        const next = list.children[index] || list.children[index - 1];
        (next ? field(next, "enabled") : add).focus();
        status.textContent = `Removed rule ${index + 1}.`;
      };
      list.append(row);
      return row;
    }

    for (const rule of saved || []) append(rule);
    update();
    add.onclick = () => {
      const row = append();
      update();
      field(row, "host").focus({ preventScroll: true });
      row.scrollIntoView({ block: "nearest" });
      status.textContent = `Added rule ${list.childElementCount}.`;
    };

    function result() {
      return rows().map((row, i) => {
        if (field(row, "browse").disabled) {
          show();
          field(row, "folder").focus();
          throw new Error(`Finish choosing a folder for rule ${i + 1} before saving.`);
        }
        const rule = {
          enabled: field(row, "enabled").checked,
          host: field(row, "host").value.trim(),
          category: field(row, "category").value,
          folder: folderValue(field(row, "folder").value),
        };
        const problem = issue(rule, categories);
        if (problem) {
          const [key, message] = problem;
          show();
          const input = field(row, key);
          input.setAttribute("aria-invalid", "true");
          input.focus();
          row.scrollIntoView({ block: "nearest" });
          throw new Error(`Folder rule ${i + 1}: ${message}`);
        }
        return rule;
      });
    }

    return { result };
  }

  window.RillRouting = Object.freeze({ mount, issue, folderValue });
})();
