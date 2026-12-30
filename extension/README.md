# Rill for Chromium

This optional extension sends links and media to Rill on Windows, macOS and Linux. **Take over downloads** is on by default. Right-click the Rill toolbar icon and check **Keep next download in Chrome** to skip just one eligible file. Switch off **Take over downloads** in the toolbar popup to keep normal downloads in the browser and use Rill only when you choose.

## Choose an edition

The copy included with the desktop app is the **bundled edition**. The setup instructions below use that copy. The **Chrome Web Store edition** excludes YouTube downloads, including handoffs from supported YouTube domains. Both editions support direct downloads, the toolbar queue, X and Twitter controls and optional site access. The desktop app needs the optional media tools for video quality selection, GIFs and audio.

Keep one edition enabled at a time. If the Store listing is unavailable, use **Set up Chrome** for the bundled copy. See the [privacy notice](https://github.com/Rigsychu/Rill/blob/main/docs/PRIVACY.md) for what the extension shares with Rill.

For optional media tools, use the media option in the Windows installer. On macOS or Linux, install current versions of yt-dlp and FFmpeg, including ffprobe. Add Deno for YouTube in the bundled edition.

## Set up

1. Keep Rill in its permanent folder. On macOS, move `Rill.app` to Applications first. In Rill’s **Browser extension** panel, choose **Set up Chrome** (also for Helium) or **Set up Edge instead**. Rill enables the native messaging bridge for your account if needed, copies `chrome://extensions` or `edge://extensions`, and shows the `extension` folder in your file manager.
2. Paste the address into your browser’s address bar and press **Enter**. Turn on **Developer mode** and drag the selected folder onto the extensions page. If dragging fails, choose **Load unpacked** and select the same folder containing `manifest.json`.
3. Pin **Rill** to the toolbar and open it. Look for **Connected**. If it says **Offline**, check the **Browser extension** panel in Rill and click **Retry**. You can also enable the separate `rill://` protocol in that panel for the **Open Rill** fallback.

On macOS, the bundled folder is `Rill.app/Contents/Resources/extension`. In Finder, use **Show Package Contents** to reach it. On Linux, look beside the `Rill` and `rill-bridge` executables. Setup registers Chrome, Chromium and Edge in your account and checks for existing browser folders such as Brave, Vivaldi and Helium. Start a derivative browser once before setup. A sandboxed browser or custom profile location may prevent it from finding or starting the host.

If you move Rill, run setup again and load the extension from the new location. Before removing Rill, disable the native bridge and optional link handler in the desktop app, then remove the extension in your browser. On macOS the system may still open the app for `rill://` links while it is installed. Rill declines those links while the handler is off.

## Updates

After Rill updates in place, return to your browser. The bundled extension checks the local files on browser startup, when you switch back to the browser and when you open the popup. It reloads automatically once the popup is closed and handoffs have finished. It keeps saved preferences and waits for **Keep next download in Chrome** to be used or cleared. Refresh already open media tabs if their buttons stop responding.

When upgrading from an older copy, you may need **Apply update** in the toolbar popup or **Reload** on the extensions page once to activate automatic updates. The Chrome Web Store edition follows the browser’s own update schedule.

## Match the desktop theme

In Rill, open **Settings → Appearance**, choose a preset or customize the palette and save. Switch back to the browser or open the popup. The toolbar icon, popup, progress bar and page buttons use the saved colors. The extension checks with the local bridge on startup, installation, browser focus and when you open the popup. A theme check sends no page address. It caches only the resulting colors and light/dark mode for this feature.

## Manage downloads from the toolbar

Open the popup to see combined progress and speed while Rill is downloading. In a regular window, choose **Downloads** to see up to 24 unfinished files from the running desktop app. Active transfers come first. Choose **Pause** on an active or queued file, **Resume** on a paused file or **Retry** on a failed file. A broken progress line means the total size is unknown.

Use **Refresh** to check again or **Back** to return to your link. The ↗ shortcut opens the full desktop queue, including scheduled and completed files. If Rill is closed, use that shortcut to start it. Reading the list does not start Rill.

If the connection briefly drops, the popup keeps the last list visible and disables its controls. It tries to read the queue twice more. Choose **Refresh** if the list is still out of date. The popup never repeats a pause, resume or retry command on its own.

The default queue summary contains only an active count, speed and combined progress. The detailed view asks the local app for file names, random IDs, status, byte counts and speeds. It clears the list when you go back or hide the popup. It sends no queue details to websites, page buttons or browser storage. See [how Rill handles your data](https://github.com/Rigsychu/Rill/blob/main/docs/PRIVACY.md).

## Send a link

To collect a batch, highlight links or written URLs on a regular web page, then right-click **Send selected links to Rill**. This one-time action uses access to the current tab. It works with **Download buttons** off. The desktop shows a review with counts for repeats and unsupported addresses. Filter by file type, edit direct file names and select the files to keep. **Check files** contacts the selected sites for metadata and may consume a one-time link. Simply opening the review makes no file request.

For several files, **At once** sets this batch’s concurrency. Use **Speed limit** to set a cap for each file. Update both the app and extension for these features.

- Right-click an HTTP or HTTPS link and choose **Download link with Rill**. On a linked image, **Download image with Rill** selects the image itself. Direct audio and video addresses work the same way.
- In a regular window, right-click a BitTorrent v1 magnet link and choose **Download link with Rill**. Review it in Rill’s **New download** window and confirm to start. The extension leaves ordinary magnet clicks alone, even with **Take over downloads** on. Private windows cannot send magnets.
- On a YouTube video or X/Twitter post, right-click the page background and choose **Save media with Rill**. This sends the page address. A player’s own menu can hide the browser menu.
- To choose a format, open **Rill** on the toolbar. With Rill’s media tools available, use **Check qualities** to see resolutions, choose a video quality, animated GIF, or audio only, then click **Download in Rill**. You can also paste a direct link here.
- A successful native handoff opens no browser tab. If Rill doesn’t confirm, check the app before trying again. For HTTP and HTTPS links, choose **Open Rill** in the fallback window and accept the browser prompt, or **Copy link** and paste it into Rill. For magnets, copy the original link from the page and paste it directly into Rill. Press **Esc** to dismiss the window.

Chrome can also show the command on unsupported links. A magnet must fit within 16 KiB and include one `xt=urn:btih:` topic with 40 hexadecimal or 32 base32 characters. Rill uses the v1 hash in hybrid links. Trackers can use HTTP, HTTPS or UDP. UDP trackers need an explicit port.

## Download buttons

Turn on the optional **Download buttons** switch in Rill’s toolbar popup. By default, it requests access only to supported YouTube and X/Twitter sites. Refresh existing tabs after granting access.

- Hover over a public video on YouTube or in an X post. Click **Download** once to queue the best available quality. The adjacent chevron opens **Download options** for a specific resolution, audio only, or an animated GIF (clips up to two minutes).
- For other sites, click **All websites** under **Download buttons** and choose **Allow** in Chrome’s prompt. Refresh existing pages. Hover over a public image or video and click **Download** to send its direct HTTP or HTTPS address to Rill’s queue without using the clipboard.

If you see the old dropdown, go to `chrome://extensions`, reload Rill once and reopen the popup. The new version has two buttons, **YouTube and X** and **All websites**. With the switch off, you can preselect the sites before turning it on.

If sending a media request gets interrupted, the extension asks Rill for a yes/no receipt. It repeats the request once, with the original ID, only when Rill reports it missing. Check the queue first if a problem persists. On a post, the arrow next to **Try again** shows the reason and an **Open in Rill** fallback. This requires the optional `rill://` integration. Confirm the link inside Rill to start the download.

Buttons appear only on the main page, outside embedded frames. Protected media is unsupported. On sites outside YouTube and X/Twitter, Rill skips `blob:` streams.

## Capture and privacy

**Remember source pages** starts off. When you turn it on, Rill can retain an eligible referring page for future automatic handoffs. Only the origin and path are kept. These may still identify a private page. If the link expires, use **Get a fresh link** on the partial file to return to the website. Rill clears the saved page from its queue and regular backup when the download finishes or you remove the job.

Capture pauses eligible HTTP and HTTPS downloads, sends the original and final URL, filename and known size to the local `com.rill.downloads` host, and cancels the browser transfer only after Rill confirms. If confirmation fails, the extension tries to resume the browser download. Check both queues before retrying. Private windows, other extensions’ downloads and files that finish too quickly stay in the browser.

Rill allows six seconds to check the file with the server. If that check times out and Chrome resumes the download, the toolbar shows **!**. Open the popup for the reason and check Chrome’s Downloads for progress.

Magnet links may include private tracker credentials. The right-click command sends the complete link to the local native host. The extension keeps the link and tracker details out of the fallback window, browser history and `rill://` requests.

URLs can contain private query parameters. Rill receives no authorization headers. It receives browser cookies only after you turn on **Use my YouTube sign-in**, which requests the optional `cookies` permission for youtube.com and sends only YouTube cookies with YouTube videos you send to Rill. Turning it off removes the permission and deletes Rill's saved copy. Other links that need a signed-in browser session may fail. The extension uses `contextMenus` for right-click commands, `activeTab` for the toolbar, `nativeMessaging` for Rill, and `downloads` and `storage` for capture and its preferences. The optional page buttons use `scripting` to find supported posts, images and videos. They send a URL only when you choose an action. Turn off **Download buttons** to revoke that optional access.

## Manual checks

1. With capture off, try a normal file download and verify the browser handles it. Right-click the same link and send it to Rill. Check for one matching address in the app and no new browser tab.
2. Try a linked image and compare the link and image commands. Check that **Save media with Rill** appears on a YouTube video or X/Twitter post and stays hidden on unrelated sites.
3. With native integration off and `rill://` enabled, right-click a link containing `?sig=a%2Bb+c&part=1&part=2`. Verify **Copy link** preserves the exact address. Try **Open Rill** and confirm the query in Rill. Reloading the fallback window should show an expired link.
4. Re-enable native integration. Turn capture on and download a large, public file over HTTPS. Verify Rill receives it once. Restore your preferred capture setting.
5. With **Download buttons** on and default site access, refresh YouTube or X. Verify **Download** queues one job and the chevron opens **Download options**.
6. With **All websites** enabled, refresh another site. Download a public image or video. Verify the file URL reaches the queue and the clipboard stays unchanged. Restore your preferred site access.
7. Right-click a v1 magnet link and choose **Download link with Rill**. Check that Rill asks for confirmation, then cancel. With native integration off, repeat the command and verify the message shows no magnet address, tracker details or **Open Rill** button.
8. With two unfinished files, open **Downloads** in the toolbar. Pause one and check its status in Rill. Resume it and verify the second file stays untouched. Choose **Back** and check that reopening the popup shows only the combined summary. Use ↗ to open the desktop queue.
