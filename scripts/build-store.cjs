// Produce the readable, static Chrome Web Store edition. Build-time elimination
// removes the bundled YouTube provider. There is no runtime edition switch,
// network configuration or code fetched by the extension.
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { minify } = require("terser");

const folder = path.resolve(__dirname, "../extension");
const read = (name) => fs.readFileSync(path.join(folder, name), "utf8");

async function buildStore() {
  if (require("terser/package.json").version !== require("../package.json").devDependencies.terser)
    throw new Error("Run npm ci --ignore-scripts before building the Store edition.");
  const manifest = JSON.parse(read("manifest.json"));
  delete manifest.key;
  // The optional YouTube sign-in is a bundled-only feature.
  delete manifest.optional_permissions;
  manifest.optional_host_permissions = manifest.optional_host_permissions.filter((origin) =>
    ["https://*/*", "http://*/*"].includes(origin) || /^https:\/\/(?:www\.)?(?:x|twitter)\.com\/\*$/.test(origin));
  manifest.description = "Send files, images and X posts to Rill. Check progress, pause, resume or retry from your toolbar.";
  const result = {
    "manifest.json": JSON.stringify(manifest, null, 2) + "\n",
    "popup.html": read("popup.html").replaceAll("YouTube and X", "X and Twitter")
      .replace(/[ \t]*<!-- bundled-only -->[\s\S]*?<!-- \/bundled-only -->\r?\n/g, ""),
  };
  if (/cookies/i.test(result["manifest.json"]) || /session-row|bundled-only/.test(result["popup.html"]))
    throw new Error("Bundled-only sign-in retained in the Store edition");
  for (const name of ["capture.js", "routes.js", "worker.js", "popup.js", "page-controls.js", "page-media.js", "hover.js"]) {
    const input = read(name);
    if (!input.includes("RILL_STORE_BUILD")) throw new Error("Missing edition check in " + name);
    const { code } = await minify({ [name]: input }, {
      module: false, toplevel: false, mangle: false,
      compress: { passes: 3, global_defs: { RILL_STORE_BUILD: true }, sequences: false, join_vars: false },
      format: { beautify: true, comments: "some", indent_level: 2 },
    });
    new vm.Script(code, { filename: name });
    result[name] = code + "\n";
  }
  // Block regressions that put player support or a dead edition flag in the
  // upload. Domain names in the explicit exclusion filters are intentional.
  for (const [name, source] of Object.entries(result)) {
    if (/RILL_STORE_BUILD|YouTube|RillSession\.|\.cookies\b|youtubePlayer|youtubeUrl|yt-navigate-finish|ytd-reel-|\/watch\?v=|\/shorts\//.test(source))
      throw new Error("Bundled-only feature retained in " + name);
  }
  return result;
}

module.exports = buildStore;
if (require.main === module) {
  buildStore().then(result => process.stdout.write(JSON.stringify(result))).catch(error => {
    console.error(error);
    process.exitCode = 1;
  });
}
