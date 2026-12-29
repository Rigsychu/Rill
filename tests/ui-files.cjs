"use strict";

const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { test } = require("node:test");
const { runInNewContext } = require("node:vm");
const assert = require("node:assert/strict");

function icons() {
  const sprite = {}, badge = { dataset: {} };
  const document = {
    getElementById: id => id === "file-art" ? sprite : undefined,
    querySelectorAll: () => [badge],
  };
  const context = { document };
  context.window = context;
  for (const file of ["format.js", "files.js"]) {
    const filename = join(__dirname, "../ui", file);
    runInNewContext(readFileSync(filename, "utf8"), context, { filename });
  }
  return { art: sprite.innerHTML, badge, files: context.RillFiles };
}

test("all file drawings are present once, including local clip paths for filled icons", () => {
  const { art, files } = icons();
  const ids = [...art.matchAll(/\bid="([^"]+)"/g)].map(m => m[1]);
  const unique = new Set(ids);
  assert.equal(ids.length, unique.size);
  for (const [, id] of art.matchAll(/url\(#([^)]+)\)/g)) assert.ok(unique.has(id));
  const groups = ["video", "audio", "image", "archive", "pdf", "app", "disc", "torrent", "document", "code", "folder", "other"];
  for (const style of Object.keys(files.styles)) {
    for (const group of groups) assert.ok(unique.has("art-" + style + "-" + group));
  }
});

test("the file name, torrent state and requested media format select the appropriate artwork", () => {
  const { files } = icons();
  for (const [name, shape] of Object.entries({
    "Field.Mp4": "video", "Café.FLAC": "audio", "Art.webp": "image", "Backups.tar.gz": "archive",
    "Book.PDF": "pdf", "Installer.msix": "app", "System.iso": "disc", "Sample.torrent": "torrent",
    "Readme.md": "document", "test.rs": "code", ".hidden": "other", "Unknown": "other",
  })) assert.equal(files.kind({ name }), shape, name);
  assert.equal(files.kind({ name: "Trailer.mp4", quality: "audio" }), "audio");
  assert.equal(files.kind({ category: "archives" }), "archive");
  assert.equal(files.kind({ url: "magnet:?xt=urn:btih:example" }), "torrent");
  assert.equal(files.kind({ torrent: { multi: true }, status: "completed" }), "folder");
});

test("Outline is the default and a style switch repaints existing badges without copying file text", () => {
  const { files, badge } = icons();
  files.paint(badge, { name: "<header>.mp4", category: "unknown" });
  assert.equal(badge.dataset.art, "outline");
  assert.match(badge.innerHTML, /href="#art-outline-video"/);
  assert.doesNotMatch(badge.innerHTML, /<header>/);
  for (const style of ["matte", "violet", "outline"]) {
    files.setStyle(style);
    assert.equal(badge.dataset.art, style);
    assert.ok(badge.innerHTML.includes("#art-" + style + "-video"));
  }
  for (const style of [undefined, "", "constructor", "toString", "future"]) {
    assert.equal(files.styleOf(style), "outline");
  }
});
