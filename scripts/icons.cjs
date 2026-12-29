// Build the live window/tray mask and the static installer/browser icons.
// npm install --prefix .tools --no-save @resvg/resvg-js@2.6.2
const { Resvg } = require("../.tools/node_modules/@resvg/resvg-js");
const fs = require("node:fs");
// Rasterize the actual sidebar artwork once. Red and green carry the accent
// and arrow weights, blue the white highlights. Black is implicit in shadows.
const mark = fs.readFileSync("ui/index.html", "utf8").match(/<svg class="brand-icon"[\s\S]*?<\/svg>/)[0]
    .replace("<svg ", '<svg xmlns="http://www.w3.org/2000/svg" ')
    .replaceAll("var(--button)", "red")
    .replaceAll("var(--button-text)", "lime")
    .replaceAll('"white"', '"blue"');
const mask = new Resvg(mark, {fitTo: {mode:"width", value:64}}).render();
if (mask.width !== 64 || mask.height !== 64) throw Error("Invalid Rill icon size");
// resvg premultiplies edge pixels. Windows icon constructors expect straight RGBA.
const weights = mask.pixels;
for (let i = 0; i < weights.length; i += 4) {
    const a = weights[i + 3];
    if (a && a < 255) for (let c = i; c < i + 3; c++)
        weights[c] = Math.min(255, Math.round(weights[c] * 255 / a));
}
fs.writeFileSync("extension/mark.rgba", weights);
if (process.argv.includes("--mask-only")) process.exit(0);

const svg = fs.readFileSync("assets/rill.svg");
const sizes = [16, 24, 32, 48, 64, 128, 256];
const index = Buffer.alloc(6 + sizes.length * 16);
index.writeUInt16LE(1, 2);
index.writeUInt16LE(sizes.length, 4);
let pos = index.length;
const frames = sizes.map((width, i) => {
    const image = new Resvg(svg, {fitTo: {mode:"width", value:width}}).render();
    const png = image.asPng(), entry = 6 + i * 16;
    index[entry] = index[entry + 1] = width % 256;
    index.writeUInt16LE(1, entry + 4);
    index.writeUInt16LE(32, entry + 6);
    index.writeUInt32LE(png.length, entry + 8);
    index.writeUInt32LE(pos, entry + 12);
    pos += png.length;
    if ([16,32,48,128].includes(width)) fs.writeFileSync("extension/icon" + width + ".png", png);
    return png;
});
fs.writeFileSync("assets/rill.ico", Buffer.concat([index,...frames]));
