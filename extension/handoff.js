const heading = document.getElementById("heading");
const detail = document.getElementById("detail");
const address = document.getElementById("address");
const statusLine = document.getElementById("status");

document.getElementById("close").addEventListener("click", () => window.close());
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") window.close();
});

async function showHandoff() {
  const ticket = location.hash.slice(1);
  const data = await chrome.runtime.sendMessage({ ticket }).catch(() => null);
  const selectionNotices = {
    selectionPrivate: ["Use a regular window", "Sending a selection of links to Rill is unavailable in private windows."],
    selectionUnavailable: ["Couldn’t read the selection", "Select links on a regular web page and try again, or copy the addresses into New download in Rill."],
    selectionEmpty: ["No supported links selected", "Highlight the links or their HTTP or HTTPS addresses, then right-click the selection."],
    selectionLarge: ["Selection too large", "Select fewer or shorter links. Rill accepts up to 1,000 links, 16 KiB per address and 128 KiB per message."],
    selectionFailed: ["No confirmation from Rill", "Check for the New download window before retrying. If it’s missing, update Rill and enable browser integration."],
  };
  if (Object.hasOwn(selectionNotices, data?.notice)) {
    [heading.textContent, detail.textContent] = selectionNotices[data.notice];
    return;
  }
  // Bundled extension only. The page button cannot show Chrome's permission
  // prompt, so the click that grants access happens in this window.
  const session = typeof RillSession !== "undefined" && RillSession?.available ? RillSession : null;
  if (data?.notice === "session" && session) {
    const enable = document.getElementById("enable");
    const note = document.getElementById("consent-status");
    heading.textContent = session.prompt.heading;
    detail.textContent = session.prompt.detail;
    enable.textContent = session.label;
    document.getElementById("consent").hidden = false;
    enable.addEventListener("click", async (event) => {
      if (!event.isTrusted || enable.disabled) return;
      enable.disabled = true;
      const on = await session.turnOn().catch(() => false);
      note.textContent = on ? session.prompt.done : session.prompt.refused;
      enable.disabled = on;
      if (on) setTimeout(() => window.close(), 900);
    });
    enable.focus();
    return;
  }
  if (data?.notice === "unsupported") {
    heading.textContent = "Rill can’t open this link";
    detail.textContent = "Choose an HTTP or HTTPS link, or a BitTorrent v1 magnet link with a valid info hash.";
    return;
  }
  if (data?.notice === "magnet") {
    heading.textContent = "No confirmation from Rill";
    detail.textContent = "Check for the Add window in Rill. If it’s missing, copy the original magnet link and paste it into Rill.";
    return;
  }
  // Only web links can use the optional rill:// fallback.
  if (typeof data?.url !== "string" || !/^https?:\/\//i.test(data.url)) {
    heading.textContent = "This link has expired";
    detail.textContent = "Right-click the original link or media to send it to Rill again.";
    return;
  }

  const { url, error } = data;
  heading.textContent = error ? "Rill couldn’t add this link" : "No confirmation from Rill";
  detail.textContent = error || "Check Rill before trying again to avoid adding this link twice.";
  address.value = url;
  document.getElementById("options").hidden = false;

  document.getElementById("open").addEventListener("click", () => {
    statusLine.textContent =
      "Allow the browser prompt if one appears. If Rill stays closed, copy the link and paste it into Rill.";
    location.assign("rill://add?url=" + encodeURIComponent(url));
  });

  document.getElementById("copy").addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(url);
      statusLine.textContent = "Link copied. Paste it into Rill.";
    } catch {
      address.focus();
      address.select();
      statusLine.textContent = "Copy the selected link with Ctrl+C or ⌘C.";
    }
  });
}

showHandoff();
