// Opt-in, top-frame isolated world. Only the current hover is observed.
(() => {
  "use strict";

  // Mirror page-controls.js in this isolated world. URL canonicalizes numeric
  // IP spellings. Don't probe hosts or resolve DNS just to show a button.
  function publicHost(host) {
    host = host.replace(/\.$/, "");
    if (host.startsWith("[")) {
      const [prefix, subnet] = host.slice(1, -1).split(":").map(n => parseInt(n || "0", 16));
      return prefix >= 0x2000 && prefix < 0x4000 && prefix !== 0x2002 &&
        !(prefix === 0x2001 && (subnet < 0x200 || subnet === 0xdb8)) &&
        !(prefix === 0x3fff && subnet < 0x1000);
    }
    if (/^\d+\.\d+\.\d+\.\d+$/.test(host)) {
      const [a, b, c] = host.split(".").map(Number);
      return !(a === 0 || a === 10 || a === 127 || a >= 224 ||
        (a === 100 && b >= 64 && b < 128) || (a === 169 && b === 254) ||
        (a === 172 && b >= 16 && b <= 31) ||
        (a === 192 && (b === 168 || (b === 0 && [0, 2].includes(c)) || (b === 88 && c === 99))) ||
        (a === 198 && (b === 18 || b === 19 || (b === 51 && c === 100))) ||
        (a === 203 && b === 0 && c === 113));
    }
    return host.includes(".") && host.split(".").every(label => /^[a-z0-9_-]+$/.test(label)) &&
      !/\.(?:localhost|local|localdomain|internal|lan|home|onion|arpa)$/.test(host);
  }

  function webUrl(value) {
    const raw = value?.trim();
    if (!raw || raw.length > 16384 || /[\\\x00-\x1f\x7f-\x9f]/.test(raw) ||
        /^(?:https?:)?\/\/[^/?#]*@/i.test(raw) || /^https?:(?!\/\/[^/])/i.test(raw)) return;
    try {
      const url = new URL(raw, document.baseURI);
      if (typeof RILL_STORE_BUILD !== "undefined" &&
          /(^|\.)(?:youtube\.com|youtube-nocookie\.com|youtu\.be|googlevideo\.com|ytimg\.com|youtubeeducation\.com)\.?$/i.test(url.hostname)) return;
      if (/^https?:$/.test(url.protocol) && !url.username && !url.password &&
          url.href.length <= 16384 && publicHost(url.hostname)) return url;
    } catch { /* A malformed or unresolved source has no direct download. */ }
  }

  if (window !== window.top || chrome.extension?.inIncognitoContext || globalThis.__rillHover ||
      !webUrl(location.href)) return;
  globalThis.__rillHover = true;
  const domain = location.hostname.replace(/\.$/, "");
  const x = /(^|\.)(?:x|twitter)\.com$/.test(domain);
  const youtube = typeof RILL_STORE_BUILD === "undefined" && /(^|\.)(?:youtube\.com|youtube-nocookie\.com|youtu\.be)$/.test(domain);
  const named = chrome.runtime.getManifest?.().optional_host_permissions?.includes(location.origin + "/*") ??
    (location.protocol === "https:" && !location.port && (x || youtube));

  // Only change the size on a known X photo route. URLSearchParams.set would
  // also re-encode unrelated parameters, including signed escapes.
  function originalPhoto(url) {
    if (url.hostname !== "pbs.twimg.com" || url.port ||
        !/^\/media\/[\w-]+(?:\.(?:jpe?g|png|webp|gif|avif))?(?::\w+)?$/i.test(url.pathname) ||
        /[?&](?:sig(?:nature)?|token|x-amz-[^=&]+|expires)=/i.test(url.search)) return url.href;
    const original = url.href;
    const sizes = url.searchParams.getAll("name");
    const suffix = /:(?:thumb|tiny|small|medium|large|\d+x\d+)$/;
    if (url.pathname.includes(":")) {
      if (!sizes.length) url.pathname = url.pathname.replace(suffix, ":orig");
    } else if (!sizes.length) {
      url.search += (url.search ? "&" : "?") + "name=orig";
    } else if (sizes.length === 1 && !sizes[0].includes(":") && suffix.test(":" + sizes[0])) {
      url.search = url.search.replace(/(^\?|&)name=[^&]*/, "$1name=orig");
    }
    return url.href.length <= 16384 ? url.href : original;
  }

  const avatar = '[class*="avatar" i], [id*="avatar" i], [data-testid*="avatar" i], [alt="avatar" i]';
  const player = 'video, [data-testid="videoPlayer"], [data-testid="videoComponent"], ' +
    '[data-testid="videoPoster"], a[href*="/video/"]' + (typeof RILL_STORE_BUILD === "undefined" ?
    ', .html5-video-player, #movie_player, ytd-player, ytm-player, ' +
    'ytd-video-preview, ytd-moving-thumbnail-renderer, ytd-thumbnail, ytd-miniplayer, #video-preview, ' +
    'yt-thumbnail-view-model, .ytp-cued-thumbnail-overlay, a[href*="/watch?"], a[href*="/shorts/"]' : "");
  const manifestType = /mpegurl|dash\+xml|vnd\.mpeg\.dash/i;
  function direct(url) {
    if (!url) return false;
    try {
      if (/\.(?:m3u8?|mpd|isml?|f4m|pls|xspf|asx|smil)(?:[;/]|$)/i.test(decodeURIComponent(url.pathname))) return false;
      for (const [key, value] of url.searchParams) {
        if (/^(?:type|format|ext|mime)$/i.test(key) &&
            (/^(?:hls|dash|m3u8?|mpd)$/i.test(value) || manifestType.test(value))) return false;
      }
      return true;
    } catch { return false; }
  }

  function source(media, kind) {
    const selected = media.currentSrc || media.getAttribute("src") || media.src;
    const url = webUrl(selected);
    if (selected && !direct(url)) return;
    if (kind === "image") {
      if (!url || media.closest(avatar) || /\/(?:profile_images|avatars?|emoji|(?:\w+_)?video_thumb)\//i.test(url.pathname) ||
          /(^|\.)ytimg\.com$/.test(url.hostname) && /^\/(?:vi|an|sb|s_p)(?:_webp)?\//.test(url.pathname) ||
          (x || youtube) && media.closest(player)) return;
      if (x && url.hostname.endsWith(".twimg.com") &&
          !(url.hostname === "pbs.twimg.com" && url.pathname.startsWith("/media/"))) return;
      return originalPhoto(url);
    }

    // A selected blob, MediaStream or manifest must never fall through to a
    // different rendition. A non-preloaded video may only have <source>s.
    if (x || youtube || media.srcObject || manifestType.test(media.getAttribute("type"))) return;
    for (const child of media.querySelectorAll("source[src]")) {
      if (url) {
        if (child.src === url.href && manifestType.test(child.type)) return;
      } else {
        if (manifestType.test(child.type) || child.type && !media.canPlayType(child.type) ||
            child.media && !matchMedia(child.media).matches) continue;
        const fallback = webUrl(child.getAttribute("src"));
        if (direct(fallback)) return fallback.href;
      }
    }
    return url?.href;
  }

  const listeners = new AbortController();
  const { signal } = listeners;
  const requests = new Map();
  let host, button, status, active, pressed, point, frame = 0;
  const width = 112, height = 34, inset = 8;

  const interactive = 'button, a[href], input, select, textarea, summary, [role="button"], [role="link"], ' +
    '[role="slider"], [role="menuitem"], [role="checkbox"], [role="switch"], [contenteditable="true"], [tabindex]';
  const probes = [
    [width - 5, height / 2], [width / 2, height / 2], [5, height / 2], [width / 4, height / 2], [width * 3 / 4, height / 2],
    [width - 9, 6], [width / 2, 6], [9, 6], [width - 9, height - 6], [width / 2, height - 6], [9, height - 6],
  ];
  const videoWrapper = '.video-js, [data-vjs-player], .plyr, .jwplayer, .video-player, [data-video-player], ' +
    '[data-testid="videoPlayer"], [data-testid="videoComponent"], .html5-video-player';

  // Video.js and other players sometimes put a separate <picture> or <img>
  // over the video. Resolve the player first, even if its source is a blob.
  function behindPoster(image, stack) {
    const wrapper = image.closest(videoWrapper);
    let video = stack.find(node => node.matches("video"));
    if (wrapper && wrapper !== document.body && wrapper !== document.documentElement && !wrapper.contains(video)) {
      video = wrapper.querySelector("video");
    }
    if (!video) return image;
    const tile = video.parentElement;
    if ((video.poster && video.poster === (image.currentSrc || image.src)) ||
        (wrapper && image.closest(".vjs-poster, .plyr__poster, .jw-preview"))) return video;
    if (!wrapper?.contains(video) && (!tile?.contains(image) || image.closest("a[href]") ||
        tile === document.body || tile === document.documentElement)) return image;
    const a = image.getBoundingClientRect(), b = video.getBoundingClientRect();
    const overlap = Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left)) *
      Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top));
    const area = rect => (rect.right - rect.left) * (rect.bottom - rect.top);
    return overlap >= Math.max(area(a), area(b)) / 2 ? video : image;
  }

  // Hit-test through player controls and linked-photo overlays, never through
  // unrelated page furniture or an open dialog. Some feeds disable pointer
  // events on the img itself, so also check the immediately enclosing tile.
  function tileMedia(front, stack, x, y) {
    const media = stack.find(node => node.matches("img, video"));
    if (media) {
      if (front === media || front.contains(media) || media.contains(front)) return media;
      if (front.closest('dialog, [role="dialog"], [aria-modal="true"]') !==
          media.closest('dialog, [role="dialog"], [aria-modal="true"]')) return;
      const tile = media.closest("picture")?.parentElement || media.parentElement;
      if (tile && tile !== document.body && tile !== document.documentElement && tile.contains(front)) return media;
      return;
    }
    for (const tile of [front, front.parentElement]) {
      if (!tile || tile === document.body || tile === document.documentElement || tile.childElementCount > 16) continue;
      for (const child of tile.children) {
        const item = child.matches("picture") ? child.querySelector("img") : child;
        if (!item?.matches("img, video")) continue;
        const r = item.getBoundingClientRect();
        if (x >= r.left && x < r.right && y >= r.top && y < r.bottom) return item;
      }
    }
  }

  function at(x, y, placing = false) {
    let stack = document.elementsFromPoint(x, y);
    let front = stack.find(node => node !== host);
    if (!front || front.hasAttribute("data-rill-media")) return;
    if (front.shadowRoot) {
      stack = front.shadowRoot.elementsFromPoint(x, y);
      front = stack[0] || front;
    }
    const hit = tileMedia(front, stack, x, y);
    if (!hit) return;
    const media = hit.matches("img") ? behindPoster(hit, stack) : hit;
    if (placing) {
      for (const node of stack) {
        if (node === media) break;
        if (node === host) continue;
        const control = node.closest(interactive);
        if (control && !control.contains(media)) return;
      }
    }
    return media;
  }

  function target(media) {
    if (!media?.isConnected || document.fullscreenElement || document.hidden ||
        media.closest("[hidden], [inert]")) return;
    const style = getComputedStyle(media);
    // X uses transparent img elements over a background rendering the same photo.
    if (style.visibility !== "visible" || (!x && (style.opacity === "0" || media.closest('[aria-hidden="true"]')))) return;
    const rect = media.getBoundingClientRect();
    const firstRow = Math.max(0, rect.top) + inset;
    const left = Math.min(innerWidth, rect.right) - width - inset;
    if (rect.bottom - rect.top < 80 || left < Math.max(0, rect.left) + inset ||
        firstRow + height + inset > Math.min(innerHeight, rect.bottom) ||
        media.naturalWidth && (media.naturalWidth < 32 || media.naturalHeight < 32)) return;
    const kind = media.matches("img") ? "image" : "video";
    const url = source(media, kind);
    if (!url) return;
    // Leave the site's own Save, Like and Close targets clickable. A link
    // wrapping the entire photo is fine. A separate link over it takes priority.
    const rows = [firstRow, firstRow + height + inset];
    // Entering our shadow button can turn off a tile's CSS :hover and hide
    // its actions. Don't jump away from the pointer when that happens.
    if (point?.onButton && active?.media === media && active.top === rows[1]) rows.reverse();
    for (const top of rows) {
      if (top + height + inset > Math.min(innerHeight, rect.bottom)) continue;
      if (probes.every(([dx, dy]) => at(left + dx, top + dy, true) === media)) return { media, url, kind, top, left };
    }
  }

  function create() {
    host = document.createElement("div");
    host.setAttribute("data-rill-hover", "");
    host.lang = "en";
    const root = host.attachShadow({ mode: "closed" });
    globalThis.RillAppearance?.attach(root);
    const style = document.createElement("style");
    style.textContent = `
      :host { all:initial !important; position:fixed !important; inset:0 !important;
        direction:ltr !important; z-index:2147483645 !important; pointer-events:none !important; }
      [hidden] { display:none !important; }
      .trigger, .status { position:absolute; box-sizing:border-box;
        font:600 13px/1.4 "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif;
        background:var(--elev,#141c2a); color:var(--text,#eff5fd);
        border:1px solid var(--strong,#35445d); box-shadow:0 2px 9px #0005; }
      .trigger { pointer-events:auto; display:flex; align-items:center; justify-content:center;
        width:${width}px; height:${height}px; border-radius:7px; gap:7px; padding:0; cursor:pointer;
        color:var(--button-text,#04141e); background:var(--button,#4bd6ff); border-color:transparent; }
      .trigger::before { content:""; width:16px; height:16px; background:currentColor;
        clip-path:polygon(38% 6%,62% 6%,62% 54%,83% 33%,100% 50%,50% 100%,0 50%,17% 33%,38% 54%); }
      .trigger[aria-disabled=false]:hover { background:var(--button-hover,#86e7ff);
        box-shadow:0 0 0 4px var(--tint-hover,#43c8ff36),0 2px 9px #0005; }
      .trigger:focus-visible { outline:2px solid currentColor; outline-offset:-4px; }
      .trigger[aria-disabled=true] { cursor:default; }
      .trigger:is([data-state=sent],[data-state=error]) { background:var(--elev,#141c2a);
        border-color:var(--strong,#35445d); color:var(--green,#5bdcae); }
      .trigger[data-state=error] { color:var(--danger,#ff8b8d); }
      .trigger[data-state=error]:hover { background:var(--elev,#141c2a); border-color:currentColor; }
      .trigger:is([data-state=sent],[data-state=error])::before {
        content:"✓"; background:none; clip-path:none; font:700 16px/16px "Segoe UI",system-ui,sans-serif; }
      .trigger[data-state=error]::before { content:"!"; }
      .status { width:1px; height:1px; clip-path:inset(50%); overflow:hidden; }
      .status.error { clip-path:none; width:max-content; height:auto; max-width:min(260px, 100vw - 16px);
        padding:6px 9px; border-radius:7px; color:var(--danger,#ff8b8d); font-size:12px; overflow-wrap:anywhere; }
      @media (prefers-reduced-motion:no-preference) {
        .trigger { transition:background-color .14s,box-shadow .18s; }
      }
      @media (forced-colors:active) {
        .trigger, .status { border-color:ButtonText; }
        .trigger::before { forced-color-adjust:none; color:ButtonText; }
      }
    `;
    button = document.createElement("button");
    button.type = "button";
    button.className = "trigger";
    status = document.createElement("div");
    status.setAttribute("role", "status");
    root.append(style, button, status);
    root.addEventListener("click", click, { signal });
    for (const name of ["pointerdown", "mousedown", "keydown", "keyup"]) {
      root.addEventListener(name, event => {
        event.stopPropagation();
        if (!event.isTrusted) return;
        if (name === "pointerdown" || name === "keydown" && [" ", "Enter"].includes(event.key)) pressed = active;
        if (event.key === "Escape") leave();
      }, { signal });
    }
  }

  function report({ state = "ready", error = "" } = {}) {
    const label = "Download " + active.kind + " with Rill";
    button.setAttribute("aria-label", label);
    button.setAttribute("aria-disabled", String(state === "sending" || state === "sent"));
    button.dataset.state = state;
    button.title = error || label;
    button.textContent = { ready: "Download", sending: "Sending…", sent: "Sent", error: "Try again" }[state];
    status.className = error ? "status error" : "status";
    status.textContent = error || (state === "sent" ? "Sent to Rill" : state === "sending" ? "Sending to Rill…" : "");
  }

  async function click(event) {
    event.stopPropagation();
    if (!event.isTrusted || event.target !== button || event.button > 0 || event.detail > 1 ||
        signal.aborted || !active || !host.isConnected || button.hidden) return;
    const down = pressed;
    pressed = null;
    const previous = requests.get(active.url);
    if (previous && previous.state !== "error") return;
    // Recheck the identity and position before sending. A feed cell can be
    // reused between pointerdown and click, before observers run.
    const now = target(active.media);
    if ((down && down !== active) || !now || now.url !== active.url ||
        now.left !== active.left || now.top !== active.top) return leave();
    const { kind, url } = active;
    if (previous) clearTimeout(previous.timer);
    const request = { state: "sending" };
    requests.set(url, request);
    report(request);
    let reply;
    try {
      reply = await chrome.runtime.sendMessage({ type: "rill-file", kind, url });
    } catch (error) {
      if (/context invalidated|receiving end does not exist/i.test(error?.message || ""))
        reply = { ok: false, error: "The extension was reloaded. Refresh this tab to reconnect." };
    }
    if (signal.aborted) return;
    const sent = reply?.ok === true;
    request.state = sent ? "sent" : "error";
    const error = typeof reply?.error === "string" && reply.error.trim().slice(0, 240);
    if (!sent) request.error = error || "No confirmation. Check Rill before retrying.";
    request.timer = setTimeout(() => {
      requests.delete(url);
      if (active?.url === url) report();
    }, sent ? 2500 : 6000);
    if (active?.url === url) report(request);
  }

  const resize = new ResizeObserver(schedule);
  const changes = new MutationObserver(schedule);
  function hide() {
    if (!active) return;
    active = null;
    resize.disconnect();
    changes.disconnect();
    button.hidden = status.hidden = true;
  }
  function leave() {
    point = pressed = null;
    hide();
  }
  function update() {
    frame = 0;
    if (!point || signal.aborted) return;
    const next = target(at(point.x, point.y));
    if (!next) return hide();
    if (!host) create();
    if (!host.isConnected) document.documentElement.append(host);
    if (active?.media !== next.media || active.url !== next.url) {
      hide();
      active = next;
      resize.observe(next.media);
      changes.observe(next.media.closest("picture") || next.media, { subtree: true, childList: true,
        attributes: true, attributeFilter: ["src", "srcset", "sizes", "type", "media", "hidden"] });
      button.hidden = status.hidden = false;
      report(requests.get(next.url));
    } else if (active.top === next.top && active.left === next.left) return;
    active = next;
    button.style.left = next.left + "px";
    button.style.top = next.top + "px";
    status.style.right = Math.max(inset, Math.min(innerWidth - next.left - width, innerWidth - 268)) + "px";
    const below = next.top < innerHeight / 2;
    status.style.top = below ? next.top + height + 4 + "px" : "auto";
    status.style.bottom = below ? "auto" : innerHeight - next.top + 4 + "px";
  }
  function schedule() {
    if (point && !frame && !signal.aborted) frame = requestAnimationFrame(update);
  }
  const capture = { capture: true, passive: true, signal };
  for (const name of ["pointerover", "pointermove"]) {
    document.addEventListener(name, event => {
      if (!event.isTrusted || event.pointerType === "touch") return;
      point = { x: event.clientX, y: event.clientY, onButton: event.target === host };
      schedule();
    }, capture);
  }
  document.addEventListener("pointerout", event => {
    if (event.isTrusted && !event.relatedTarget) leave();
  }, capture);
  for (const name of ["load", "loadedmetadata", "emptied"]) {
    document.addEventListener(name, event => {
      if (event.isTrusted && point && (active ? event.target === active.media : event.target.matches?.("img, video"))) schedule();
    }, capture);
  }
  for (const name of ["scroll", "resize"]) window.addEventListener(name, schedule, capture);
  for (const name of ["blur", "pagehide"]) window.addEventListener(name, leave, { signal });
  for (const name of ["visibilitychange", "fullscreenchange", "pointercancel"]) {
    document.addEventListener(name, leave, { signal });
  }
  const preferences = chrome.storage.local.onChanged;
  function disable(changed) {
    if (changed.pageButtons?.newValue !== false && (named || changed.pageScope?.newValue !== "sites")) return;
    listeners.abort();
    preferences.removeListener(disable);
    cancelAnimationFrame(frame);
    leave();
    for (const request of requests.values()) clearTimeout(request.timer);
    requests.clear();
    host?.remove();
    delete globalThis.__rillHover;
  }
  preferences.addListener(disable);
})();
