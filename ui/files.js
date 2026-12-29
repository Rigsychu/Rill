// One sprite per window keeps drawings out of the virtual queue's update loop.
// All markup and fragment identifiers come from these fixed artwork tables.
window.RillFiles = (() => {
  "use strict";
  const styles = Object.freeze({ outline: "Outline", matte: "Matte", violet: "Violet" });
  const styleOf = (style) => Object.hasOwn(styles, style) ? style : "outline";
  const categories = new Map(Object.entries({
    video: "video", audio: "audio", images: "image", archives: "archive",
    documents: "document", programs: "app", folder: "folder", torrents: "torrent",
  }));
  const suffixes = new Map();
  for (const [kind, list] of Object.entries({
    pdf: "PDF",
    disc: "ISO IMG DMG CUE VHD VHDX NRG MDF VMDK",
    torrent: "TORRENT",
    code: "C H CC CPP HPP RS GO JAVA KT JS JSX TSX MJS CJS PY RB PHP JSON XML CSS SCSS HTML HTM SH PS1 YAML YML TOML SQL LUA SWIFT CS VUE",
    video: "MP4 WEBM MKV MOV M4V AVI MPEG MPG FLV WMV 3GP TS M2TS",
    audio: "FLAC AAC OPUS M4A OGG WAV MP3 WMA AIFF",
    image: "JPG JPEG PNG GIF SVG WEBP HEIC AVIF TIFF TIF BMP PSD ICO",
    archive: "ZIP RAR 7Z GZ TGZ TAR ZST BZ2 XZ CAB LZ4",
    document: "DOCX DOC ODT TXT MD EPUB PPTX XLSX CSV RTF PPT XLS",
    app: "EXE MSI MSIX APK APPIMAGE DEB RPM",
  })) {
    for (const suffix of list.split(" ")) suffixes.set(suffix, kind);
  }
  function kind(file) {
    if (file.torrent?.multi && file.status === "completed") return "folder";
    if (file.torrent || /^magnet:/i.test(file.url || "")) return "torrent";
    if (file.quality === "audio") return "audio";
    return suffixes.get(fmt.extension(file.name)) || categories.get(file.category) || (file.quality ? "video" : "other");
  }

  const outlines = {
    video: `<path d="M15 43H97V85Q97 95 87 95H25Q15 95 15 85ZM15 43L11 28Q10 23 16 22L84 8Q89 7 90 12L93 26Z"/><path d="M30 20L44 36M56 15L70 31M47 57V81L68 69Z"/>`,
    audio: `<path d="M15 61V52C15 -1 97 -1 97 52V64"/><path d="M29 56H22Q14 56 14 66V82Q14 92 25 92H29Q34 92 34 87V61Q34 56 29 56ZM83 56H90Q98 56 98 66V82Q98 92 87 92H83Q78 92 78 87V61Q78 56 83 56Z"/><path d="M46 57V70M56 45V78M66 53V65"/>`,
    image: `<rect x="13" y="20" width="86" height="72" rx="13"/><circle cx="71" cy="41" r="7.2"/><path d="M13 73L34 52Q39 47 45 53L76 86M65 75L80 61Q84 57 88 61L99 71"/>`,
    archive: `<path d="M51 11Q56 8 61 11L94 28Q98 30 98 35V77Q98 82 94 84L61 101Q56 104 51 101L18 84Q14 82 14 77V35Q14 30 18 28Z"/><path d="M16 31L56 51L96 31M56 52V101M76 20L36 41V59"/>`,
    pdf: `<path d="M22 57V22Q22 12 32 12H66L90 37V57M66 12V30Q66 37 73 37H90M19 97V68H29A9 9 0 0 1 29 86H19M49 68H54Q68 68 68 82Q68 96 54 96H49ZM80 97V68H97M80 82H94"/>`,
    app: `<rect x="12" y="16" width="88" height="80" rx="14"/><path d="M12 38H100M25 27H26M37 27H38"/><rect x="37" y="50" width="13.5" height="13.5" rx="3"/><rect x="59.5" y="50" width="13.5" height="13.5" rx="3" transform="rotate(15 66 57)"/><rect x="37" y="72" width="13.5" height="13.5" rx="3"/><rect x="59.5" y="72" width="13.5" height="13.5" rx="3"/>`,
    disc: `<circle cx="56" cy="56" r="44"/><circle cx="56" cy="56" r="11.5"/><path d="M25 52Q27 32 48 26M87 60Q85 80 64 86"/>`,
    torrent: `<g transform="rotate(38 56 56)"><path d="M21 20H41V59C41 80 71 80 71 59V20H91V60C91 108 21 108 21 60ZM22 38H40M72 38H90"/><path d="M58 13L51 29H61L54 46" fill="none" stroke-width="5"/></g>`,
    document: `<path d="M32 10H65L90 35V91Q90 102 80 102H32Q22 102 22 92V20Q22 10 32 10ZM65 10V29Q65 35 71 35H90"/><path d="M38 51H74M38 66H74M38 81H58"/>`,
    code: `<path d="M32 33L9 56L32 79M80 33L103 56L80 79M67 16L45 96" fill="none" stroke-width="8"/>`,
    folder: `<path d="M12 30Q12 20 22 20H43L55 33H88Q100 33 100 45V83Q100 93 90 93H22Q12 93 12 83ZM12 49H100M70 64H84"/>`,
    other: `<path d="M32 10H65L90 35V91Q90 102 80 102H32Q22 102 22 92V20Q22 10 32 10ZM65 10V29Q65 35 71 35H90"/><path d="M39 66H40M55 66H56M71 66H72" stroke-width="9"/>`
  };

  // Matte and violet use the same paths with different face colors.
  const color = {
    video:    { l: "#b5a7e2", m: "#806bc6", d: "#594898", k: "#352a60", p: "#e4e0ee" },
    audio:    { l: "#dba0b8", m: "#c06588", d: "#8d4463", k: "#562a3e", p: "#eee0e6" },
    image:    { l: "#a5cfc6", m: "#4f9f92", d: "#317066", k: "#214d49", p: "#e0eae7", sun: "#e2bd7c" },
    archive:  { l: "#dfb77f", m: "#c08d4e", d: "#946536", k: "#694523", p: "#f0e3cd" },
    pdf:      { l: "#dfa5a4", m: "#c05a5e", d: "#8d3e44", k: "#74303a", p: "#efe2e1" },
    app:      { l: "#a2bee0", m: "#5181bd", d: "#365c90", k: "#25406a", p: "#e0e7f0" },
    disc:     { l: "#becdd8", m: "#93abbc", d: "#5d788d", k: "#3b5163", p: "#e2e9ee" },
    torrent:  { l: "#a4cfaf", m: "#5da674", d: "#3f7b55", k: "#28543a", p: "#e1eae3" },
    document: { l: "#a9c0e4", m: "#6087c6", d: "#43659d", k: "#2f4a78", p: "#e2e7f0" },
    code:     { l: "#e6cb94", m: "#d0a154", d: "#a57837", k: "#6d4e24", p: "#f0e6d0" },
    folder:   { l: "#aab2e2", m: "#6d79c4", d: "#495291", k: "#333a6b", p: "#e3e5f0" },
    other:    { l: "#b7becb", m: "#7d8798", d: "#596273", k: "#3c4452", p: "#e4e7ec" }
  };
  const violet = { l: "#bfb0ea", m: "#8a74cf", d: "#6954a9", k: "#3b2f69", p: "#e7e2f3", sun: "#e7e2f3" };

  const P = (d, fill) => `<path d="${d}" fill="${fill}"/>`;
  const R = (x, y, w, h, r, fill) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="${r}" fill="${fill}"/>`;
  const C = (x, y, r, fill) => `<circle cx="${x}" cy="${y}" r="${r}" fill="${fill}"/>`;
  const S = (d, stroke, w, cap = "round") =>
    `<path d="${d}" fill="none" stroke="${stroke}" stroke-width="${w}" stroke-linecap="${cap}" stroke-linejoin="round"/>`;
  const G = (transform, ...a) => `<g transform="${transform}">${a.join("")}</g>`;

  // PDF and Other share the same page silhouette.
  const SHEET = "M29 8H66L92 34V95A9 9 0 0 1 83 104H29A9 9 0 0 1 20 95V17A9 9 0 0 1 29 8Z";
  const sheet = c => P(SHEET, c.m) + P("M66 34H92V60Z", c.d) + P("M66 8L92 34H73A7 7 0 0 1 66 27Z", c.l);

  const draw = {
    video(c, clip) {
      const arm = R(12, 24, 88, 16, 4, "#fff");
      return G("rotate(-13 15 40)",
          clip("arm", arm,
            R(12, 24, 88, 16, 0, c.d),
            ...[24, 52, 80].map(x => P(`M${x} 24H${x + 14}L${x + 4} 40H${x - 10}Z`, c.p)))) +
        P("M12 40H100V90A8 8 0 0 1 92 98H20A8 8 0 0 1 12 90Z", c.m) +
        R(12, 40, 88, 9, 0, c.d) +
        P("M46 61.5A3 3 0 0 1 50.6 59L70.4 71A3 3 0 0 1 70.4 76L50.6 88A3 3 0 0 1 46 85.5Z", c.p);
    },
    audio(c) {
      const cup = R(9, 57, 25, 40, 10, c.m) + R(27, 53, 14, 48, 6, c.l);
      return S("M21 62V50A35 35 0 0 1 91 50V62", c.m, 11, "butt") + cup + G("matrix(-1 0 0 1 112 0)", cup);
    },
    image(c, clip) {
      return R(24, 14, 80, 66, 9, c.d) +
        R(8, 26, 84, 72, 9, c.p) +
        clip("photo", R(15, 33, 70, 58, 4, "#fff"),
          R(15, 33, 70, 58, 0, c.l),
          C(67, 49, 7.5, c.sun),
          P("M10 86L39 53L72 91H10Z", c.m),
          P("M39 53L72 91H46Z", c.d),
          P("M44 91L68 68L94 91Z", c.k));
    },
    archive(c, clip) {
      const box = "M52.4 9.8A8 8 0 0 1 59.6 9.8L93.6 26.8A8 8 0 0 1 98 34V78A8 8 0 0 1 93.6 85.2L59.6 102.2A8 8 0 0 1 52.4 102.2L18.4 85.2A8 8 0 0 1 14 78V34A8 8 0 0 1 18.4 26.8Z";
      return clip("box", P(box, "#fff"),
        P("M0 0H112V60H0Z", c.l),
        P("M10 28L56 51V112H10Z", c.m),
        P("M102 28L56 51V112H102Z", c.d),
        P("M28 37L74 14L87 20.5L41 43.5V62L28 55.5Z", c.p),
        P("M68 78L88 68V75L68 85Z", c.l));
    },
    pdf(c) {
      return sheet(c) +
        R(10, 56, 92, 34, 6, c.p) +
        S("M25 82V64H32.5A5.75 5.75 0 0 1 32.5 75.5H25M49 64V82H54A9 9 0 0 0 54 64ZM76 82V64H88M76 73.5H86", c.k, 5.4);
    },
    app(c) {
      return R(10, 16, 92, 80, 10, c.m) +
        P("M20 16H92A10 10 0 0 1 102 26V36H10V26A10 10 0 0 1 20 16Z", c.l) +
        [22, 33, 44].map(x => C(x, 26, 3.2, c.d)).join("") +
        R(36, 46, 18, 18, 3.5, c.p) + R(58, 46, 18, 18, 3.5, c.p) +
        R(36, 68, 18, 18, 3.5, c.p) + R(58, 68, 18, 18, 3.5, c.l);
    },
    disc(c, clip) {
      const ring = (r, i) => `M56 ${56 - r}A${r} ${r} 0 1 1 56 ${56 + r}A${r} ${r} 0 1 1 56 ${56 - r}ZM56 ${56 - i}A${i} ${i} 0 1 0 56 ${56 + i}A${i} ${i} 0 1 0 56 ${56 - i}Z`;
      return clip("disc", P(ring(46, 8), "#fff"),
        C(56, 56, 46, c.l),
        P("M56 56L64 0H112V30ZM56 56L48 112H0V82Z", c.m),
        P(ring(19, 8), c.d)) +
        P(ring(12, 8), c.p);
    },
    torrent(c) {
      return G("translate(-5.5 5.5) rotate(45 56 56)",
        P("M20 32H42V60A14 14 0 0 0 56 74V96A36 36 0 0 1 20 60Z", c.m),
        P("M92 32H70V60A14 14 0 0 1 56 74V96A36 36 0 0 0 92 60Z", c.d),
        P("M23 12H39A3 3 0 0 1 42 15V32H20V15A3 3 0 0 1 23 12Z", c.p),
        P("M73 12H89A3 3 0 0 1 92 15V32H70V15A3 3 0 0 1 73 12Z", c.p));
    },
    document(c) {
      return R(32, 8, 66, 84, 9, c.d) +
        P("M23 18H60L82 40V95A9 9 0 0 1 73 104H23A9 9 0 0 1 14 95V27A9 9 0 0 1 23 18Z", c.p) +
        P("M60 18L82 40H67A7 7 0 0 1 60 33Z", c.m) +
        R(26, 36, 22, 7, 2, c.m) +
        R(26, 54, 44, 6, 2, c.l) + R(26, 68, 44, 6, 2, c.l) + R(26, 82, 29, 6, 2, c.l);
    },
    code(c) {
      const half = P("M31 27L40 36L20 56H2Z", c.m) + P("M2 56H20L40 76L31 85Z", c.d);
      return half + G("matrix(-1 0 0 1 112 0)", half) + P("M57 14H70L55 98H42Z", c.l);
    },
    folder(c) {
      return P("M18 18H41A8 8 0 0 1 47.4 21.2L53 28H94A8 8 0 0 1 102 36V80H10V26A8 8 0 0 1 18 18Z", c.d) +
        R(19, 36, 74, 40, 4, c.p) +
        P("M18 48H94A8 8 0 0 1 102 56V87A9 9 0 0 1 93 96H19A9 9 0 0 1 10 87V56A8 8 0 0 1 18 48Z", c.m) +
        R(68, 78, 22, 6, 2, c.l);
    },
    other(c) {
      return sheet(c) + [36, 56, 76].map(x => C(x, 73, 6, c.p)).join("");
    }
  };

  function sprite() {
    const symbols = [];
    for (const id of Object.keys(outlines)) {
      const symbol = (style, body) => `<symbol id="art-${style}-${id}" viewBox="0 0 112 112">${body}</symbol>`;
      symbols.push(symbol("outline", `<g stroke="currentColor" stroke-width="6.3" stroke-linecap="round" stroke-linejoin="round" fill="currentColor" fill-opacity=".085">${outlines[id]}</g>`));
      for (const style of ["matte", "violet"]) {
        const clip = (name, shape, ...paths) => {
          const key = `clip-${style}-${id}-${name}`;
          return `<defs><clipPath id="${key}">${shape}</clipPath></defs><g clip-path="url(#${key})">${paths.join("")}</g>`;
        };
        symbols.push(symbol(style, draw[id](style === "matte" ? color[id] : violet, clip)));
      }
    }
    return `<svg width="0" height="0" aria-hidden="true" focusable="false"><defs>${symbols.join("")}</defs></svg>`;
  }
  const badge = (id, style) => `<svg class="file-glyph" aria-hidden="true" focusable="false" viewBox="0 0 112 112"><use href="#art-${style}-${id}"/></svg>`;
  let current = "outline";
  function paint(el, job, style = current) {
    const id = kind(job);
    style = styleOf(style);
    if (el.dataset.shape === id && el.dataset.art === style) return;
    el.dataset.shape = id;
    el.dataset.art = style;
    el.innerHTML = badge(id, style);
  }
  function setStyle(style) {
    const next = styleOf(style);
    if (current === next) return;
    current = next;
    for (const el of document.querySelectorAll(".file-badge[data-shape]")) {
      if (Object.hasOwn(outlines, el.dataset.shape)) {
        el.dataset.art = current;
        el.innerHTML = badge(el.dataset.shape, current);
      }
    }
  }
  function sample(style) {
    return ["video", "archive", "image"].map(id =>
      `<span class="art-sample" data-shape="${id}" data-art="${styleOf(style)}">${badge(id, styleOf(style))}</span>`).join("");
  }
  document.getElementById("file-art").innerHTML = sprite();
  return Object.freeze({ styles, styleOf, kind, paint, setStyle, sample });
})();
