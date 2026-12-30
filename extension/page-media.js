// Optional isolated-world script. Only the public route and rendered links
// identify a clip. In particular, a <video> can have a blob URL or no src.
// Fixture hooks: capture the closed shadow on [data-rill-media] at attachShadow.
// Use .trigger, .options, .panel, .inspect, [data-quality], .close and .status.
(() => {
  "use strict";

  const xHost = /^(?:(?:www|m|mobile)\.)?(?:x|twitter)\.com$/;
  const youtube = typeof RILL_STORE_BUILD === "undefined" && /^(?:(?:www|m|music)\.)?youtube\.com$/.test(location.hostname);
  if (window !== window.top || chrome.extension?.inIncognitoContext || location.protocol !== "https:" || location.port ||
      (!youtube && !xHost.test(location.hostname)) || globalThis.__rillMedia) return;
  globalThis.__rillMedia = true;

  function youtubeUrl() {
    const page = new URL(location.href);
    const watch = /^\/watch\/?$/.test(page.pathname);
    const ids = page.searchParams.getAll("v");
    const route = /^\/(shorts|live)\/([\w-]{11})\/?$/.exec(page.pathname);
    const id = watch ? (ids.length === 1 && ids[0]) : route?.[2];
    if (!id || !/^[\w-]{11}$/.test(id) || id === "videoseries" || id === "live_stream") return;
    return page.origin + (watch ? "/watch?v=" : "/" + route[1] + "/") + id;
  }

  const article = 'article, [role="article"], [data-testid="tweet"]';
  const quote = '[data-testid="quoteTweet"], [role="link"]:not(a)';
  const component = '[data-testid="videoComponent"]';
  const player = '[data-testid="videoPlayer"]';
  const playable = youtube ? "video" : `video, ${component}, ${player}`;
  const ytPlayer = "#movie_player, .html5-video-player, ytd-player, ytm-player";
  const reel = "ytd-reel-video-renderer, ytm-reel-video-renderer";
  const previews = "ytd-video-preview, ytd-moving-thumbnail-renderer, ytd-thumbnail, ytd-miniplayer, " +
    "ytd-compact-video-renderer, ytd-rich-item-renderer, #video-preview, #related, #secondary, aside";
  const controls = 'button, [role="button"], [role="slider"]' +
    (youtube ? ", .ytp-chrome-controls, .ytp-progress-bar" : "");
  const permalink = 'a[href*="/status/"], a[href*="/statuses/"]';
  const viewer = '[role="dialog"], [aria-modal="true"]';
  const mediaArea = `${article}, ${viewer}`;
  const hidden = '[hidden], [aria-hidden="true"], [inert]';

  // X may render a quoted post as a link card instead of a nested article.
  function postOf(node) {
    const post = node.closest(article);
    if (!post) return;
    for (let card = node.closest(quote); card && card !== post && post.contains(card);
      card = card.parentElement.closest(quote)) {
      if (card.dataset.testid === "quoteTweet" || card.querySelector("time, " + permalink)) return card;
    }
    return post;
  }

  function status(href) {
    if (!href || href.length > 16384 || /[\\\x00-\x1f]/.test(href)) return;
    const route = href.split(/[?#]/, 1)[0];
    const match = /^(?:https?:\/\/([^/]+))?(\/(?:(?:\w+|i\/web)\/status|statuses)\/(\d{1,20})(?:\/(video|photo)\/(\d{1,20}))?)\/?$/.exec(route);
    if (!match) return;
    const [, domain, path, id, kind, index] = match;
    const host = domain?.toLowerCase() || location.hostname;
    const valid = n => BigInt(n) > 0n && BigInt(n) < 2n ** 64n;
    if (!xHost.test(host) || !valid(id) || (index && !valid(index))) return;
    return { id, kind, index, url: "https://" + host + path };
  }

  function postUrl(media, post) {
    const page = status(location.href);
    const modal = media.closest(viewer);
    const scope = post || modal;
    if (!scope) return;
    // Count distinct players, including off-screen ones, without counting the
    // wrappers around the same video or players in another (quoted) post.
    const players = [...scope.querySelectorAll(playable)].filter(node =>
      !node.querySelector(playable) && node.closest(viewer) === modal && postOf(node) === post);
    const own = players.filter(node => media.contains(node));
    if (own.length !== 1) return;
    let timestamp, wrapping, nearest = Infinity;
    const specific = [];
    const links = [];
    for (const a of scope.querySelectorAll(permalink)) {
      if (a.closest(hidden) || a.closest('[data-testid="tweetText"], [data-testid="socialContext"]') ||
          postOf(a) !== post || !a.getClientRects().length || getComputedStyle(a).visibility !== "visible") continue;
      const link = status(a.getAttribute("href"));
      if (!link) continue;
      if (a.contains(media) || media.contains(a)) {
        if (!link.kind) wrapping = link;
        else if (!players.some(other => other !== own[0] && a.contains(other))) specific.push(link);
      }
      // Some quote cards have no role. Prefer the timestamp sharing the
      // nearest container with this player, keeping document order on ties.
      if (a.querySelector("time")) {
        let distance = 0;
        for (let node = media; node !== scope && !node.contains(a); node = node.parentElement) distance++;
        if (distance < nearest) {
          timestamp = link;
          nearest = distance;
        }
      }
      links.push(link);
    }
    // X numbers *all* media, including photos. Never infer an index from the
    // order of <video> elements or reuse another player's indexed link.
    if (specific.length) {
      const [first] = specific;
      if (specific.every(link => link.id === first.id && link.index === first.index)) return first.url;
      return;
    }
    if (players.length > 1) return;
    // A detached X viewer needs an explicit item URL. Feed siblings outside
    // the viewer cannot determine which clip the user opened.
    if (!post) {
      if (page?.kind && (!wrapping || wrapping.id === page.id) && (!timestamp || timestamp.id === page.id)) return page.url;
      return;
    }
    const primary = timestamp || wrapping || links[0];
    if (!primary) {
      // Never assign the page's ID to an unrelated reply in a thread.
      if (page && (!page.kind || modal) && post.matches(article) && document.querySelectorAll(article).length === 1) return page.url;
      return;
    }
    if (!timestamp && !wrapping && links.some(link => link.id !== primary.id)) return;
    if (modal && page?.kind && page.id === primary.id) return page.url;
    const videos = links.filter(link => link.id === primary.id && link.kind === "video");
    if (videos.length) return videos.every(link => link.index === videos[0].index) ? videos[0].url : undefined;
    return primary.url;
  }

  const host = document.createElement("div");
  host.setAttribute("data-rill-media", "");
  host.lang = "en";
  const root = host.attachShadow({ mode: "closed" });
  globalThis.RillAppearance?.attach(root);
  function make(parent, tag, className, text = "") {
    const el = document.createElement(tag);
    el.className = className;
    el.textContent = text;
    if (tag === "button") el.type = "button";
    parent.append(el);
    return el;
  }
  make(root, "style", "", `
    :host { all:initial !important; position:fixed !important; inset:0 !important;
      z-index:2147483646 !important; pointer-events:none !important; direction:ltr !important; }
    * { box-sizing:border-box; }
    [hidden] { display:none !important; }
    button, section { font:600 13px/1.4 "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif;
      pointer-events:auto; color:var(--text,#eff5fd); }
    button { border:1px solid transparent; background:none; border-radius:7px; cursor:pointer;
      display:flex; align-items:center; justify-content:center; gap:6px; padding:7px 6px; }
    button:hover { background:var(--hover,#a9ceff0e); }
    button:focus-visible { outline:2px solid var(--focus,#7ae4ff); outline-offset:2px; }
    button[aria-disabled=true] { cursor:default; opacity:.6; }
    .split { position:absolute; display:flex; width:138px; height:34px; border-radius:7px;
      opacity:0; pointer-events:none; background:var(--button,#4bd6ff); color:var(--button-text,#04141e);
      border:1px solid transparent; box-shadow:0 2px 9px #0005; }
    .split[data-hover=true], .split[data-open=true], .split:hover,
    .split:focus-within { opacity:1; pointer-events:auto; }
    .split button { pointer-events:inherit; padding:0; border:0; color:inherit; }
    .split button:focus-visible { outline-color:currentColor; outline-offset:-4px; }
    .split button:hover, .split .options[aria-expanded=true] { background:var(--button-hover,#86e7ff); }
    .trigger { flex:1; border-radius:6px 0 0 6px; gap:7px; }
    .trigger::before, strong::before { content:""; width:16px; height:16px; background:currentColor;
      clip-path:polygon(38% 6%,62% 6%,62% 54%,83% 33%,100% 50%,50% 100%,0 50%,17% 33%,38% 54%); }
    .split[data-compact=true] .trigger::before { display:none; }
    .split[data-state=warning] .trigger { font-size:11px; background:var(--elev,#141c2a); color:var(--yellow,#ffca80); }
    .split[data-state=warning] .trigger::before { display:none; }
    .split .options { width:33px; border-radius:0 6px 6px 0; border-left:1px solid color-mix(in srgb,currentColor 25%,transparent); }
    .options::before { content:""; width:7px; height:7px; margin-top:-3px;
      border:solid currentColor; border-width:0 2px 2px 0; transform:rotate(45deg); }
    .options[aria-expanded=true]::before { transform:rotate(225deg); margin-top:3px; }
    .split [aria-disabled=true] { opacity:1; }
    .split:is([data-state=sent],[data-state=error]) .trigger { color:var(--green,#5bdcae); background:var(--elev,#141c2a); }
    .split[data-state=error] .trigger { color:var(--danger,#ff8b8d); }
    .split[data-state=error] .trigger:hover { box-shadow:inset 0 0 0 1px currentColor; }
    .reason { position:absolute; right:-1px; top:calc(100% + 5px); pointer-events:none;
      width:max-content; max-width:min(254px,100vw - 16px); border:1px solid var(--strong,#35445d);
      background:var(--elev,#141c2a); border-radius:7px; padding:7px 10px; box-shadow:0 2px 9px #0005;
      color:var(--danger,#ff8b8d); font:500 12px/1.4 "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif; overflow-wrap:anywhere; }
    .reason:empty, .split[data-open=true] .reason { display:none; }
    .split[data-above=true] .reason { top:auto; bottom:calc(100% + 5px); }
    .split:is([data-state=sent],[data-state=error]) .trigger::before {
      content:"✓"; background:none; clip-path:none; font:700 16px/16px "Segoe UI",system-ui,sans-serif; }
    .split[data-state=error] .trigger::before { content:"!"; }
    @media (hover:none), (pointer:coarse) { .split { opacity:1; pointer-events:auto; } }
    @media (prefers-reduced-motion:no-preference) {
      .split { transition:opacity .12s ease; }
      button { transition:background-color .14s,border-color .14s,box-shadow .18s; }
    }
    section { position:absolute; z-index:1; width:min(244px,100vw - 16px); max-height:calc(100vh - 16px);
      overflow:auto; overscroll-behavior:contain; background:var(--menu,#151e2d); border:1px solid var(--strong,#35445d);
      border-radius:12px; padding:12px; box-shadow:0 10px 36px #0006;
      scrollbar-color:var(--strong,#35445d) transparent; scrollbar-width:thin; }
    header { display:flex; align-items:center; gap:8px; margin:-12px -12px 10px; padding:8px 9px 8px 14px;
      border-bottom:1px solid var(--border,#1f2a3c);
      background:radial-gradient(circle at 22px 22px,transparent 10px,var(--side,#0c121d) 116px),
        repeating-radial-gradient(circle at 22px 22px,transparent 0 13px,var(--ring,#62b4ff21) 14px,transparent 15px),
        var(--side,#0c121d); }
    strong { display:flex; align-items:center; gap:8px; font:600 18px/1 Bahnschrift,"Segoe UI Variable Display","Segoe UI",sans-serif; }
    strong::before { color:var(--accent,#62dcff); }
    small, .status { color:var(--sub,#b0bed2); font:400 12px/1.45 "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif; }
    .close { margin-left:auto; width:28px; height:28px; font-size:20px; font-weight:400; color:var(--sub,#b0bed2); }
    .close:hover { color:var(--text,#eff5fd); }
    .title { display:-webkit-box; -webkit-box-orient:vertical; -webkit-line-clamp:2; overflow:hidden; }
    .title, .status { overflow-wrap:anywhere; margin:8px 3px; }
    .title:empty, .qualities:empty { display:none; }
    .status:empty { margin:0; }
    .choices, .qualities { display:grid; gap:6px; grid-template-columns:repeat(2,minmax(0,1fr)); }
    .choices button, .qualities button { background:var(--elev,#141c2a); border-color:var(--strong,#35445d); }
    :is(.choices,.qualities) button:not([aria-disabled=true]):hover {
      border-color:var(--accent,#62dcff); box-shadow:0 0 0 3px var(--tint,#43c8ff21); }
    .choices .best { grid-column:1/-1; background:var(--button,#4bd6ff); color:var(--button-text,#04141e); border-color:transparent; }
    .choices .best:not([aria-disabled=true]):hover { background:var(--button-hover,#86e7ff);
      border-color:transparent; box-shadow:0 0 0 4px var(--tint-hover,#43c8ff36); }
    .notice { display:block; margin:0 2px 8px; color:var(--yellow,#ffca80); }
    .check { display:flex; margin-top:6px; gap:4px; }
    .check button { flex:1; color:var(--accent,#62dcff); }
    .check button:hover, .manual { background:var(--tint,#43c8ff21); }
    .public-note { display:block; margin:2px 3px; }
    .manual { margin-top:8px; width:100%; color:var(--accent,#62dcff); }
    .manual:hover { background:var(--tint-hover,#43c8ff36); }
    .manual-note { display:block; margin-top:5px; }
    .qualities { margin-top:4px; }
    .status { margin-bottom:0; user-select:text; }
    .status.error { color:var(--danger,#ff8b8d); } .status.sent { color:var(--green,#5bdcae); }
    @media (forced-colors:active) {
      .split button, .choices .best, .reason, button, section { border:1px solid ButtonText; }
      .trigger::before, strong::before { forced-color-adjust:none; color:ButtonText; }
    }
  `);

  const panel = make(root, "section", "panel");
  panel.id = "rill-dialog";
  panel.hidden = true;
  panel.setAttribute("role", "dialog");
  panel.setAttribute("aria-label", "Download with Rill");
  const header = make(panel, "header", "");
  make(header, "strong", "", "Rill");
  make(header, "small", "", youtube ? "YouTube" : "X / Twitter");
  const dismiss = make(header, "button", "close", "×");
  dismiss.setAttribute("aria-label", "Close Rill");
  const title = make(panel, "div", "title");
  title.dir = "auto";
  const notice = make(panel, "small", "notice");
  notice.id = "rill-access";
  notice.setAttribute("role", "status");
  notice.hidden = true;
  const choices = make(panel, "div", "choices");
  const option = (parent, label, quality) => {
    const button = make(parent, "button", quality, label);
    button.dataset.quality = quality;
    return button;
  };
  const best = option(choices, "Best video", "best");
  option(choices, "Animated GIF", "gif").title = "Convert a clip up to 2 minutes long to an animated GIF";
  option(choices, "Audio only", "audio");
  const check = make(panel, "div", "check");
  const inspect = make(check, "button", "inspect", "Check qualities");
  const copy = make(check, "button", "copy", "Copy link");
  copy.hidden = true;
  // Bundled YouTube only. Opens the extension's own consent window.
  const signIn = typeof RILL_STORE_BUILD === "undefined" && youtube
    ? make(panel, "button", "manual sign-in", "Use my YouTube sign-in") : null;
  if (signIn) signIn.hidden = true;
  const qualities = make(panel, "div", "qualities");
  qualities.id = "rill-qualities";
  inspect.setAttribute("aria-controls", qualities.id);
  const publicNote = make(panel, "small", "public-note", typeof RILL_STORE_BUILD === "undefined"
    ? "Public videos only, unless you turn on your browser sign-in for YouTube in the Rill extension."
    : "Public videos only. Rill doesn’t use your browser sign-in.");
  const feedback = make(panel, "div", "status");
  feedback.setAttribute("role", "status");
  feedback.setAttribute("aria-live", "polite");
  const manual = make(panel, "button", "manual", "Open in Rill");
  const manualNote = make(panel, "small", "manual-note", "Requires rill:// links in Rill’s Browser extension panel. Review the link in Rill before starting.");
  manual.hidden = manualNote.hidden = true;
  // A send belongs to the public URL, not to a transient panel or feed cell.
  // Closing the menu or replacing a player cannot start a second copy.
  const transfers = new Map();
  // A temporary hint, never an automatic retry or a ban on a manual send.
  // Use the public URL so reused feed cells don't inherit another clip's state.
  const warnings = new Map();
  const targets = new Map();
  const triggers = new WeakMap();
  const listeners = new AbortController();
  const { signal } = listeners;
  let current;

  function blocked(transfer, quality) {
    return transfer?.state === "sending" || (transfer?.state === "sent" && quality === transfer.quality);
  }

  function setWarning(url, code) {
    const previous = warnings.get(url);
    if (previous) {
      clearTimeout(previous.timer);
      warnings.delete(url);
    }
    if (code) {
      const reason = code === "media-verification" ? "a bot check" : "sign-in or verification";
      const text = "Likely blocked. The site requested " + reason + " from Rill. " +
        (typeof RILL_STORE_BUILD === "undefined"
          ? "For YouTube, turn on your browser sign-in in the Rill extension and try again, or use the site’s download option."
          : "Your browser sign-in doesn’t apply. Use the site’s download option if available.");
      warnings.set(url, { text, timer: setTimeout(() => setWarning(url), 3 * 60 * 1000) });
    }
    for (const target of targets.values()) {
      if (target.url === url && target.button) renderButton(target);
    }
    if (current?.url === url) updateChoices();
  }

  function needsVerification(reply) {
    return reply?.code === "media-verification" || reply?.code === "media-signin";
  }

  function renderButton(target) {
    const { button, group, url } = target;
    const transfer = transfers.get(url);
    const warning = warnings.get(url);
    const rendered = transfer || warning;
    if (target.rendered === rendered) return;
    target.rendered = rendered;
    if (transfer) group.dataset.state = transfer.state;
    else if (warning) group.dataset.state = "warning";
    else delete group.dataset.state;
    const labels = { sending: "Sending…", sent: "Queued", error: "Try again" };
    target.reason.textContent = transfer?.state === "error" ? transfer.text : "";
    button.textContent = labels[transfer?.state] || (warning ? "Likely blocked" : "Download");
    button.title = transfer?.text || (warning ? "Download best quality with Rill · " + warning.text : "Download best quality with Rill");
    button.setAttribute("aria-label", button.title);
    button.setAttribute("aria-disabled", String(blocked(transfer, "best")));
  }

  function makeControl(target) {
    const group = target.group = make(root, "div", "split");
    const button = target.button = make(group, "button", "trigger");
    button.setAttribute("aria-live", "polite");
    const options = target.options = make(group, "button", "options");
    target.reason = make(group, "div", "reason");
    options.title = "Download options";
    options.setAttribute("aria-label", options.title);
    options.setAttribute("aria-haspopup", "dialog");
    options.setAttribute("aria-controls", panel.id);
    options.setAttribute("aria-expanded", "false");
    triggers.set(button, target);
    triggers.set(options, target);
    target.rendered = null;
  }

  function close(restore = false) {
    if (!current) return;
    const { options, group } = current.target;
    current = null;
    panel.hidden = true;
    options.setAttribute("aria-expanded", "false");
    delete group.dataset.open;
    if (restore) options.focus({ preventScroll: true });
  }

  function positionPanel() {
    if (!current) return;
    const { top, bottom, right } = current.target.spot;
    // The title and list of heights can grow. Scroll within the same panel
    // instead of jumping across the button or covering the transport bar.
    let below = top + 34 + 6;
    let room = Math.min(innerHeight - 8, bottom - 50) - below;
    const above = top - 14;
    const after = innerHeight - bottom - 14;
    if (room < 190 && after > Math.max(room, above)) {
      below = bottom + 6;
      room = after;
    }
    const flip = room < 190 && above > room;
    panel.style.maxHeight = Math.max(0, flip ? above : room) + "px";
    panel.style.top = flip ? "auto" : below + "px";
    panel.style.bottom = flip ? innerHeight - top + 6 + "px" : "auto";
    panel.style.right = Math.max(8, Math.min(right, innerWidth - 244 - 8)) + "px";
  }

  function updateChoices() {
    const transfer = transfers.get(current.url);
    const warning = warnings.get(current.url);
    notice.hidden = copy.hidden = !warning;
    if (signIn) signIn.hidden = !warning;
    if (notice.textContent !== (warning?.text || "")) notice.textContent = warning?.text || "";
    publicNote.hidden = !!warning;
    const checkLabel = warning ? "Retry check" : "Check qualities";
    if (inspect.textContent !== checkLabel) inspect.textContent = checkLabel;
    manual.hidden = manualNote.hidden = !!warning || current.tone !== "error";
    for (const button of panel.querySelectorAll("button")) {
      if (button.dataset.quality) button.setAttribute("aria-describedby", warning ? notice.id : "");
      if (button !== dismiss) button.setAttribute("aria-disabled",
        String(blocked(transfer, button.dataset.quality) || ((button === inspect || button === copy) && !!current.checking)));
    }
  }
  function report(text, tone = "") {
    current.copying = null;
    feedback.className = "status " + tone;
    feedback.textContent = text;
    current.tone = tone;
    updateChoices();
    positionPanel();
  }

  function open(target) {
    const toggle = current?.target === target;
    close(toggle);
    if (toggle) return;
    current = { target, url: target.url };
    target.group.dataset.open = "true";
    target.options.setAttribute("aria-expanded", "true");
    title.textContent = "";
    qualities.replaceChildren();
    inspect.setAttribute("aria-expanded", "false");
    panel.hidden = false;
    panel.scrollTop = 0;
    const transfer = transfers.get(target.url);
    report(transfer?.verification ? "" : transfer?.text || "", transfer?.state);
    best.focus({ preventScroll: true });
  }

  async function request(message) {
    try {
      return await chrome.runtime.sendMessage(message);
    } catch (error) {
      if (/context invalidated|receiving end does not exist/i.test(error?.message || "")) {
        return { ok: false, error: "The extension was reloaded. Refresh this tab to reconnect." };
      }
      // An unanswered content-script message must never resend an untracked job.
    }
  }

  function showTransfer(url, transfer) {
    if (transfer) transfers.set(url, transfer);
    else transfers.delete(url);
    for (const target of targets.values()) {
      if (target.url === url && target.button) renderButton(target);
    }
    if (current?.url !== url) return;
    if (!transfer) return updateChoices();
    current.checking = null;
    report(transfer.verification ? "" : transfer.text, transfer.state);
  }

  function errorText(reply) {
    return typeof reply?.error === "string" && reply.error.trim().slice(0, 240);
  }

  async function send(url, quality) {
    const previous = transfers.get(url);
    if (blocked(previous, quality)) return;
    if (previous) clearTimeout(previous.timer);
    const pending = { state: "sending", text: "Sending to Rill…", quality };
    showTransfer(url, pending);
    const reply = await request({ type: "rill-media", action: "media", url, quality });
    if (signal.aborted || transfers.get(url) !== pending) return;
    const verification = reply?.ok !== true && needsVerification(reply);
    if (verification) setWarning(url, reply.code);
    const result = reply?.ok === true
      ? { state: "sent", text: "Added to queue", quality }
      : { state: "error", text: errorText(reply) || "No confirmation. Check Rill before retrying.", quality, verification };
    showTransfer(url, result);
    result.timer = setTimeout(() => showTransfer(url, null), result.state === "sent" ? 2500 : 10000);
  }

  async function checkQualities() {
    const session = current;
    const { url } = session;
    if (session.checking || blocked(transfers.get(url))) return;
    const message = session.checking = { type: "rill-media", action: "inspect", url };
    report("Checking qualities…");
    const reply = await request(message);
    if (current !== session || session.checking !== message) return;
    session.checking = null;
    if (needsVerification(reply) && reply?.ok !== true) {
      setWarning(url, reply.code);
      report("");
    } else if (reply?.ok !== true) {
      report(errorText(reply) || "Couldn’t check qualities. Try Best video.", "error");
    } else {
      if (warnings.has(url)) setWarning(url);
      if (transfers.get(url)?.verification) {
        clearTimeout(transfers.get(url).timer);
        showTransfer(url, null);
      }
      if (typeof reply.title === "string") title.textContent = reply.title.trim().slice(0, 180);
      const heights = Array.isArray(reply.heights) ? [...new Set(reply.heights)]
        .filter(n => Number.isInteger(n) && n > 0 && n <= 16384).sort((a, b) => b - a) : [];
      qualities.replaceChildren();
      for (const h of heights) option(qualities, h + "p", "height:" + h);
      inspect.setAttribute("aria-expanded", String(heights.length > 0));
      report(heights.length ? "Choose a resolution to download." : "No resolutions found. Try Best video.");
      if (root.activeElement === inspect) qualities.firstElementChild?.focus();
    }
  }

  async function copyLink(session) {
    const attempt = session.copying = {};
    try {
      await navigator.clipboard.writeText(session.url);
      if (current === session && session.copying === attempt) report("Link copied.");
    } catch {
      if (current === session && session.copying === attempt) report("Copy this link manually. " + session.url);
    }
  }

  // The grant needs a click in an extension window. This page only asks the
  // worker to open it, then checks again once the preference turns on.
  async function askSignIn(session) {
    const reply = await request({ type: "rill-session" });
    if (current !== session) return;
    if (reply?.ok !== true) return report(errorText(reply) || "Open the Rill extension and turn on “Use my YouTube sign-in”.", "error");
    if (reply.enabled) signedIn();
    else report("Answer the Rill window that just opened.");
  }

  function signedIn() {
    for (const url of [...warnings.keys()]) setWarning(url);
    if (current && !current.checking) void checkQualities();
  }

  let frame = 0;
  function schedule() {
    if (!frame && !signal.aborted) frame = requestAnimationFrame(update);
  }

  // Keep the host outside the site's player/React tree. A portrait video can
  // be much narrower than its wrapper, with black bars inside the video too.
  function anchor(media, shorts = false) {
    if (document.fullscreenElement || !media.isConnected || media.closest(hidden) ||
        getComputedStyle(media).visibility !== "visible") return;
    const area = youtube ? media.closest(ytPlayer) || media : media;
    const video = media.matches("video") ? media : media.querySelector("video") || media.querySelector(player) || media;
    if (video !== media && (video.closest(hidden) || getComputedStyle(video).visibility !== "visible")) return;
    let { left, right, top, bottom } = video.getBoundingClientRect();
    if (video.videoWidth && video.videoHeight && getComputedStyle(video).objectFit === "contain") {
      const ratio = video.videoWidth / video.videoHeight;
      const dx = Math.max(0, (right - left - (bottom - top) * ratio) / 2);
      const dy = Math.max(0, (bottom - top - (right - left) / ratio) / 2);
      left += dx;
      right -= dx;
      top += dy;
      bottom -= dy;
    }
    // Leave space for the Shorts top toolbar and the transport bar below.
    const x = Math.min(innerWidth, right) - 10;
    const y = Math.max(0, top) + (shorts ? 56 : 10);
    const width = Math.min(138, Math.floor(x - Math.max(left, 0) - 5));
    if (width < 112 || y + 34 > Math.min(innerHeight - 5, bottom - 50)) return;
    // IntersectionObserver cannot see site dialogs or individual player buttons.
    // Sample both halves of the control, ignoring our own closed shadow host.
    for (const offset of [width - 12, width / 2, 17]) {
      const front = document.elementsFromPoint(x - offset, y + 17).find(el => el !== host);
      if (!front || front.contains(video)) continue;
      if (!area.contains(front) || front.closest(controls)) return;
    }
    const size = (Math.min(innerWidth, right) - Math.max(0, left)) *
      (Math.min(innerHeight, bottom) - Math.max(0, top));
    return { area, top: y, bottom, right: innerWidth - x, width, size };
  }

  // Watch pages may contain unrelated previews. Shorts keeps nearby players
  // mounted while scrolling. Only the current, rendered player gets a control.
  function youtubePlayer(url) {
    if (!url) return;
    const shorts = url.includes("/shorts/");
    let chosen;
    for (const target of targets.values()) {
      const { media } = target;
      if (!target.visible || media.closest(previews)) continue;
      const short = media.closest(reel);
      const watch = media.closest("ytd-watch-flexy, ytm-watch");
      if ((!shorts && short) || (shorts && watch && !short) || short?.getAttribute("is-active") === "false") continue;
      const owner = short || watch;
      const videoId = owner?.getAttribute("video-id") || owner?.getAttribute("data-video-id");
      if (videoId && videoId !== url.slice(-11)) continue;
      const spot = anchor(media, shorts);
      if (!spot) continue;
      const priority = short?.matches("[is-active]") ? 3 : media.closest("#movie_player") ? 2 :
        owner || spot.area !== media ? 1 : 0;
      if (!chosen || priority > chosen.priority || (priority === chosen.priority && spot.size > chosen.spot.size)) {
        chosen = { target, spot, priority };
      }
    }
    return chosen;
  }

  function update() {
    frame = 0;
    if (!host.isConnected) document.documentElement.append(host);
    const seen = new Map();
    const url = youtube && youtubeUrl();
    const active = youtube && youtubePlayer(url);
    for (const [media, target] of targets) {
      let spot = youtube ? active?.target === target && active.spot : target.visible && anchor(media);
      if (youtube) target.url = url;
      else if (spot && target.dirty) {
        target.post = postOf(media);
        target.url = postUrl(media, target.post);
        target.dirty = false;
      }
      if (!youtube && spot && target.url) {
        if (!seen.has(target.post)) seen.set(target.post, new Set());
        const urls = seen.get(target.post);
        if (urls.has(target.url)) spot = null;
        else urls.add(target.url);
      }
      if (current?.target === target && (!spot || current.url !== target.url)) close();
      if (!spot || !target.url) {
        if (target.group && !target.group.hidden) target.group.hidden = target.button.hidden = target.options.hidden = true;
        continue;
      }
      if (!target.group) makeControl(target);
      const { group } = target;
      if (group.hidden) group.hidden = target.button.hidden = target.options.hidden = false;
      const hover = String(spot.area.matches(":hover, :focus-within"));
      if (group.dataset.hover !== hover) group.dataset.hover = hover;
      if (target.spot?.width !== spot.width) {
        group.style.width = spot.width + "px";
        group.dataset.compact = String(spot.width < 130);
      }
      if (target.spot?.top !== spot.top) group.style.top = spot.top + "px";
      if (target.spot?.right !== spot.right) group.style.right = spot.right + "px";
      // The message is wider than the button. Keep it on-screen even on a
      // narrow feed column, and flip it above a near-bottom control.
      const inset = Math.max(8 - spot.right, Math.min(-1, innerWidth - spot.right - 262));
      if (target.inset !== inset) {
        target.inset = inset;
        target.reason.style.right = inset + "px";
      }
      const above = String(innerHeight - spot.top < 135 && spot.top > 100);
      if (group.dataset.above !== above) group.dataset.above = above;
      target.spot = spot;
      renderButton(target);
    }
    positionPanel();
  }

  // One listener, exclusively inside the closed root. Re-resolve at click time
  // in case a recycled feed cell or SPA navigation beat the next paint.
  root.addEventListener("click", event => {
    event.stopPropagation();
    const button = event.target.closest("button");
    if (!event.isTrusted || event.detail > 1 || !button || button.hidden || button.getAttribute("aria-disabled") === "true" || signal.aborted) return;
    if (button === dismiss) return close(true);
    const trigger = triggers.get(button);
    const target = trigger || current?.target;
    if (!target || targets.get(target.media) !== target || target.group.hidden) return;
    const { media, url } = target;
    const fresh = youtube ? youtubeUrl() : postUrl(media, postOf(media));
    const active = youtube && youtubePlayer(fresh);
    const spot = youtube ? active?.target === target && active.spot : anchor(media);
    // A scroll can move the clip before the next frame moves our overlay.
    if (url !== fresh || !target.visible || !spot ||
        Math.abs(spot.top - target.spot.top) > 1 || Math.abs(spot.right - target.spot.right) > 1) {
      close();
      target.dirty = true;
      schedule();
      return;
    }
    if (button === copy) {
      if (current?.url === fresh && !current.checking && warnings.has(fresh)) void copyLink(current);
    } else if (signIn && button === signIn) {
      if (current?.url === fresh && !current.checking && warnings.has(fresh)) void askSignIn(current);
    } else if (button === manual) {
      // Only the revalidated, public post/watch URL can reach the optional
      // confirmation dialog. No automatic launch or clipboard access.
      if (current?.target !== target || manual.hidden || panel.hidden) return;
      location.assign("rill://add?url=" + encodeURIComponent(fresh));
      report("Confirm the link in Rill. If nothing opens, check rill:// links in the app.");
    } else if (button === target.button) {
      close();
      void send(url, "best");
    } else if (button === target.options) open(target);
    else if (button === inspect) void checkQualities();
    else if (button.dataset.quality) void send(url, button.dataset.quality);
  }, { signal });
  for (const name of ["keydown", "keyup", "pointerdown", "mousedown"]) {
    root.addEventListener(name, event => {
      event.stopPropagation();
      if (name === "keydown" && event.key === "Escape" && current) {
        event.preventDefault();
        close(true);
      }
    }, { signal });
  }
  // Recheck hover only when crossing a player boundary. The split's own
  // :hover and :focus-within bridge the move into the separate shadow tree.
  const hoverArea = youtube ? `video, ${ytPlayer}` : playable;
  for (const name of ["pointerdown", "pointerover", "pointerout", "focusin", "focusout"]) {
    document.addEventListener(name, event => {
      if (current && event.target !== host && (name === "pointerdown" || name === "focusin")) close();
      if (name === "pointerdown") return;
      const area = event.target.closest?.(hoverArea);
      if (event.target === host || (area && !area.contains(event.relatedTarget))) schedule();
    }, { capture: true, passive: true, signal });
  }

  const resize = new ResizeObserver(schedule);
  const viewport = new IntersectionObserver(entries => {
    for (const entry of entries) {
      const target = targets.get(entry.target);
      if (target) {
        target.visible = entry.isIntersecting;
        target.dirty = true;
      }
    }
    schedule();
  });
  function track(node) {
    if (!youtube && !node.closest(mediaArea)) return;
    // One control even when both lazy-player wrappers and the video are present.
    const media = youtube ? node : node.closest(component) || node.closest(player) || node;
    if (targets.has(media)) return;
    targets.set(media, { media, dirty: true });
    viewport.observe(media);
    resize.observe(media);
  }
  function scan(node) {
    if (node.matches(playable)) track(node);
    for (const child of node.querySelectorAll(playable)) track(child);
  }

  function refresh() {
    for (const target of targets.values()) target.dirty = true;
    schedule();
  }
  const changes = new MutationObserver(records => {
    // Ignore text-only updates (e.g. elapsed time). Scan only inserted trees,
    // and re-read links only in posts affected by structural or link changes.
    let removed = false, layout = false, all = false;
    const posts = new Set();
    for (const record of records) {
      let changed = record.type === "attributes";
      for (const node of record.removedNodes) {
        if (node.nodeType === 1) removed = changed = true;
      }
      for (const node of record.addedNodes) {
        if (node.nodeType !== 1 || node === host) continue;
        scan(node);
        changed = true;
      }
      if (!changed) continue;
      layout = true;
      if (youtube) continue;
      const post = record.target.closest?.(mediaArea);
      if (post) posts.add(post);
      else if (record.type === "attributes" || status(location.href)) all = true;
    }
    if (!layout) return;
    for (const [media, target] of targets) {
      if (removed && (!media.isConnected || (!youtube && !media.closest(mediaArea)))) {
        if (current?.target === target) close();
        viewport.unobserve(media);
        resize.unobserve(media);
        target.group?.remove();
        targets.delete(media);
      } else if (!youtube && (all || posts.has(media.closest(mediaArea)) || (removed && !target.post?.contains(media)))) {
        target.dirty = true;
      }
    }
    schedule();
  });
  scan(document.documentElement);
  changes.observe(document, { childList: true, subtree: true, attributes: true,
    attributeFilter: ["hidden", "aria-hidden", "inert", ...(youtube ? ["video-id", "data-video-id", "is-active"] : ["href"])] });
  resize.observe(document.documentElement);
  window.addEventListener("scroll", schedule, { capture: true, passive: true, signal });
  document.addEventListener("loadedmetadata", schedule, { capture: true, signal });
  if (youtube) document.addEventListener("yt-navigate-finish", refresh, { signal });
  window.navigation?.addEventListener("currententrychange", refresh, { signal });
  window.addEventListener("popstate", refresh, { signal });
  window.addEventListener("pageshow", refresh, { signal });
  window.addEventListener("resize", schedule, { signal });
  document.addEventListener("fullscreenchange", schedule, { signal });
  const preferences = chrome.storage.local.onChanged;
  function disable(changed) {
    if (typeof RILL_STORE_BUILD === "undefined" && youtube && changed.youtubeSession?.newValue === true &&
        warnings.size) signedIn();
    if (changed.pageButtons?.newValue !== false) return;
    listeners.abort();
    preferences.removeListener(disable);
    changes.disconnect();
    viewport.disconnect();
    resize.disconnect();
    cancelAnimationFrame(frame);
    close();
    for (const transfer of transfers.values()) clearTimeout(transfer.timer);
    transfers.clear();
    for (const warning of warnings.values()) clearTimeout(warning.timer);
    warnings.clear();
    targets.clear();
    host.remove();
    delete globalThis.__rillMedia;
  }
  preferences.addListener(disable);
  schedule();
})();
