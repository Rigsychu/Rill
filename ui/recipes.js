// Saved lists stay native. The editor keeps a draft only while its dialog is open.
window.RillRecipes = function (ui) {
  "use strict";
  const { $, rpc, modalBox, click, submit, esc, toast, refresh, go, settings } = ui;
  const maxFiles = 100;
  const back = '<button class="secondary" id="recipe-back">Back</button>';
  const summary = ({ files }) => {
    const checks = files.filter(f => f.sha256).length;
    const zips = files.filter(f => f.extract_zip).length;
    return [files.length + (files.length === 1 ? " file" : " files"),
      checks && checks + " to verify", zips && zips + " to extract"].filter(Boolean).join(" · ");
  };

  async function open() {
    modalBox("recipes", "Download recipes", "queued",
      '<p id="recipe-loading" role="status">Loading recipes…</p>', '<button id="cancel" class="secondary">Close</button>');
    const loading = $("recipe-loading");
    const items = await rpc("recipes");
    if (loading.isConnected) library(items);
  }

  function library(items) {
    const rows = items.map((item, i) => `
      <div class="flex routing-rule">
        <div class="grow">
          <strong class="ellipsis" dir="auto" title="${esc(item.name)}">${esc(item.name)}</strong>
          <p class="hint">${summary(item)}</p>
        </div>
        <button class="secondary" id="recipe-edit-${i}" aria-label="Edit ${esc(item.name)}">Edit</button>
        <button class="primary" id="recipe-run-${i}" aria-label="Run ${esc(item.name)}">${ico("play", 15)}Run</button>
      </div>`).join("");
    const { folder, notifications } = settings();
    modalBox("recipes", "Download recipes", "queued", `
      <div>
        <p>Save a list of direct links, then queue the whole list whenever you need it.</p>
        <p class="hint ellipsis" dir="auto" title="${esc(folder)}">Save to ${esc(folder)}</p>
        <p class="hint">${notifications ? "Rill will notify you when the group finishes." :
          "Completion notifications are off in Settings."} Existing files are kept.</p>
      </div>
      ${rows || '<p class="routing-rule">No recipes yet. Create one to save links, checksums and subfolders together.</p>'}`,
      `<button id="cancel" class="secondary">Done</button>
       <button class="primary" id="recipe-new" autofocus>${ico("plus", 16)}New recipe</button>`, true);
    click("recipe-new", () => edit(items));
    items.forEach((item, i) => {
      click("recipe-edit-" + i, () => edit(items, item));
      click("recipe-run-" + i, () => submit(async () => {
        const ids = await rpc("run_recipe", { recipe_id: item.id });
        go();
        toast(ids.length === 1 ? "Added to downloads" : ids.length + " downloads added");
        // The queue already accepted these IDs. A refresh failure must not
        // leave a live Run button that could enqueue the same list again.
        refresh().catch(err => toast(err.message, true));
      }));
    });
  }

  // Keep the current form (and its draft) on validation or storage failure.
  function change(command, payload) {
    return async () => {
      const button = $("accept");
      if (button.disabled) return;
      button.disabled = true;
      try {
        const items = await rpc(command, payload());
        if (button.isConnected) library(items);
      } finally {
        button.disabled = false;
      }
    };
  }

  function remove(items, item) {
    modalBox("recipes", "Delete recipe?", "trash",
      `<p class="confirm">Delete “${esc(item.name)}” from your saved recipes? Downloads and files will stay where they are.</p>`,
      back + '<button class="danger" id="accept">Delete recipe</button>');
    click("recipe-back", () => edit(items, item));
    click("accept", change("delete_recipe", () => ({ recipe_id: item.id })));
  }

  function edit(items, item = { id: null, name: "", files: [{}] }) {
    modalBox("recipes", item.id ? "Edit recipe" : "New recipe", "queued", `
      <label><span class="lbl">Recipe name</span>
        <input id="recipe-name" autofocus maxlength="80" placeholder="Project files" autocomplete="off" value="${esc(item.name)}">
      </label>
      <div>
        <p>Use public HTTP or HTTPS file links without private parameters. Subfolders start inside your default download folder.</p>
        <p class="hint">To extract a .zip file, enter its publisher’s SHA-256. Rill keeps the ZIP and extracts it into a new folder beside it.</p>
      </div>
      <div class="settings-panel" id="recipe-files"></div>
      <button id="recipe-add" class="secondary">${ico("plus", 16)}Add file</button>`,
      `${item.id ? '<button class="soft remove" id="recipe-delete">Delete recipe</button>' : ""}
       <span class="grow"></span>${back}
       <button class="primary" id="accept">${ico("check", 16)}Save recipe</button>`, true);
    const list = $("recipe-files");
    const rows = () => [...list.children];
    function numberRows() {
      const all = rows();
      $("recipe-add").disabled = all.length >= maxFiles;
      all.forEach((row, i) => {
        row.querySelector("strong").textContent = "File " + (i + 1);
        const button = row.querySelector("button");
        button.disabled = all.length === 1;
        button.title = button.ariaLabel = "Remove file " + (i + 1);
      });
    }
    function append(file) {
      const row = document.createElement("section");
      row.className = "routing-rule";
      row.innerHTML = `
        <div class="rule-tools">
          <strong class="grow"></strong>
          <label class="flex"><input type="checkbox" class="extract" ${file.extract_zip ? "checked" : ""}>Extract ZIP</label>
          <button class="quiet remove">${ico("trash", 16)}</button>
        </div>
        <label><span class="lbl">Direct link</span>
          <input type="url" class="url" spellcheck="false" autocomplete="off" dir="ltr"
            placeholder="https://example.org/file.zip" value="${esc(file.url)}"></label>
        <div class="flex line hint">
          <label class="grow"><span class="lbl">Subfolder</span>
            <input class="folder" placeholder="Optional, e.g. Books/Reference" value="${esc(file.subfolder)}"></label>
          <label class="grow"><span class="lbl">SHA-256</span>
            <input class="hash" spellcheck="false" autocomplete="off" dir="ltr" value="${esc(file.sha256)}"></label>
        </div>`;
      const zip = row.querySelector(".extract"), hash = row.querySelector(".hash");
      zip.onchange = () => {
        hash.required = zip.checked;
        hash.placeholder = zip.checked ? "Required to extract" : "Optional checksum";
      };
      zip.onchange();
      row.querySelector("button").onclick = () => {
        const neighbor = row.nextElementSibling || row.previousElementSibling;
        row.remove();
        numberRows();
        neighbor?.querySelector(".url").focus();
      };
      list.append(row);
      return row;
    }
    item.files.forEach(append);
    numberRows();
    click("recipe-back", () => library(items));
    if (item.id) click("recipe-delete", () => remove(items, item));
    click("recipe-add", () => {
      const row = append({});
      numberRows();
      row.querySelector(".url").focus();
      row.scrollIntoView({ block: "nearest" });
    });
    click("accept", change("save_recipe", () => ({
      recipe: {
        id: item.id,
        name: $("recipe-name").value.trim(),
        files: rows().map(row => ({
          url: row.querySelector(".url").value.trim(),
          subfolder: row.querySelector(".folder").value.trim(),
          sha256: row.querySelector(".hash").value.trim() || null,
          extract_zip: row.querySelector(".extract").checked,
        })),
      },
    })));
  }

  return { open };
};
