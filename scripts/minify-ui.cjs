// Writes compact copies of the desktop UI scripts for a release build.
//
//   node scripts/minify-ui.cjs <output directory>
//
// build.rs runs this when RILL_MINIFY_UI=1 and embeds the copies in Rill.exe.
// Terser removes whitespace and comments and shortens names that are local to a
// function. Global names, property names, text and behavior stay as written, and
// no source map is made. The files in ui/ and extension/ are only read.
"use strict";

const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const root = path.join(__dirname, "..");
const source = path.join(root, "ui");
const scripts = ["app.js", "icons.js", "files.js", "filter.js", "format.js", "graph.js", "overview.js", "themes.js", "picker.js", "batch.js", "routing.js", "stats.js", "updates.js", "mini.js", "labs.js", "lan.js", "recipes.js"];

// Terser's standard settings. The values that keep these classic scripts working
// together in one page are stated, so a changed default cannot alter them.
const options = () => ({
  module: false,
  toplevel: false,
  compress: { unsafe: false, drop_console: false },
  mangle: { eval: false, properties: false, toplevel: false },
  format: { comments: "some" }, // Keeps /*! ... */ and @license notices.
  sourceMap: false,
});

function fail(message, code = 1) {
  console.error(message);
  process.exit(code);
}

function inside(folder, target) {
  const relative = path.relative(folder, target);
  return relative !== ".." && !relative.startsWith(".." + path.sep) && !path.isAbsolute(relative);
}

// The lockfile pins one Terser version, so every release gets the same output.
function terser() {
  const pinned = require("../package.json").devDependencies.terser;
  let installed = "no version";
  try {
    installed = require("terser/package.json").version;
  } catch (error) {
    if (error.code !== "MODULE_NOT_FOUND") throw error;
  }
  if (installed !== pinned) {
    fail(`Terser ${pinned} is required and ${installed} is installed. Run: npm ci --ignore-scripts`);
  }
  return require("terser");
}

async function main(args) {
  if (args.length !== 1 || !args[0] || args[0].startsWith("-")) {
    fail("Usage: node scripts/minify-ui.cjs <output directory>", 2);
  }
  const out = path.resolve(args[0]);
  if (inside(source, out) || inside(path.join(root, "extension"), out)) {
    fail("Choose an output directory outside ui/ and extension/. Those files stay readable.");
  }
  const { minify } = terser();
  const results = [];
  for (const name of scripts) {
    const original = fs.readFileSync(path.join(name === "themes.js" ? path.join(root, "extension") : source, name), "utf8");
    let code;
    try {
      ({ code } = await minify({ [name]: original }, options()));
      new vm.Script(code, { filename: name }); // Parses the result. Nothing runs.
    } catch (error) {
      fail(`${name}: ${error.message}${error.line ? ` (line ${error.line}, column ${error.col})` : ""}`);
    }
    results.push({ name, code: code + "\n", before: Buffer.byteLength(original) });
  }
  // Write only after every script succeeded, so a failed run leaves no partial set.
  fs.mkdirSync(out, { recursive: true });
  for (const { name, code } of results) fs.writeFileSync(path.join(out, name), code);
  const total = (pick) => results.reduce((sum, result) => sum + pick(result), 0).toLocaleString("en-US");
  console.log(
    `Desktop UI: ${results.length} scripts, ${total((r) => r.before)} -> ${total((r) => Buffer.byteLength(r.code))} bytes in ${out}`,
  );
}

main(process.argv.slice(2)).catch((error) => fail(error.stack || String(error)));
