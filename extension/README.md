# Rill for Chromium

This optional Windows companion sends links and media to Rill. **Take over downloads** is on by default. Right-click the Rill toolbar icon and check **Keep next download in Chrome** to skip just one eligible file. Switch off **Take over downloads** in the toolbar popup to keep normal downloads in the browser and use Rill only when you choose.

## Set up

1. Keep Rill in its permanent folder. In Rill’s **Browser extension** panel, choose **Set up Chrome** (also for Helium) or **Set up Edge instead**. Rill enables the native messaging bridge for your Windows account if needed, copies `chrome://extensions` or `edge://extensions`, and selects the `extension` folder in File Explorer.
2. Paste the address into your browser’s address bar and press **Enter**. Turn on **Developer mode** and drag the selected folder onto the extensions page. If dragging fails, choose **Load unpacked** and select the same folder containing `manifest.json`.
3. Pin **Rill** to the toolbar and open it. Look for **Connected**. If it says **Offline**, check the **Browser extension** panel in Rill and click **Retry**. You can also enable the separate `rill://` protocol in that panel for the **Open Rill** fallback.

After a local update, open the toolbar popup and choose **Apply update**. If that button is missing, click **Reload** for Rill on the extensions page. Refresh affected tabs. The extension keeps its saved preferences.

## Match the desktop theme

In Rill, open **Settings → Appearance**, choose a preset or customize the palette and save. Switch back to the browser or open the popup. The toolbar icon, popup, progress bar and page buttons use the saved colors. The extension checks with the local bridge on startup, installation, browser focus and when you open the popup. A theme check sends no page address. It caches only the resulting colors and light/dark mode for this feature.

## Send a link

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

Capture pauses eligible HTTP and HTTPS downloads, sends the original and final URL, filename and known size to the local `com.rill.downloads` host, and cancels the browser transfer only after Rill confirms. If confirmation fails, the extension tries to resume the browser download. Check both queues before retrying. Private windows, other extensions’ downloads and files that finish too quickly stay in the browser.

Magnet links may include private tracker credentials. The right-click command sends the complete link to the local native host. The extension keeps the link and tracker details out of the fallback window, browser history and `rill://` requests.

URLs can contain private query parameters. Rill receives no browser cookies or authorization headers. Links that need a signed-in browser session may fail. The extension uses `contextMenus` for right-click commands, `activeTab` for the toolbar, `nativeMessaging` for Rill, and `downloads` and `storage` for capture and its preferences. The optional page buttons use `scripting` to find supported posts, images and videos. They send a URL only when you choose an action. Turn off **Download buttons** to revoke that optional access.

## Manual checks

1. With capture off, try a normal file download and verify the browser handles it. Right-click the same link and send it to Rill. Check for one matching address in the app and no new browser tab.
2. Try a linked image and compare the link and image commands. Check that **Save media with Rill** appears on a YouTube video or X/Twitter post and stays hidden on unrelated sites.
3. With native integration off and `rill://` enabled, right-click a link containing `?sig=a%2Bb+c&part=1&part=2`. Verify **Copy link** preserves the exact address. Try **Open Rill** and confirm the query in Rill. Reloading the fallback window should show an expired link.
4. Re-enable native integration. Turn capture on and download a large, public file over HTTPS. Verify Rill receives it once. Restore your preferred capture setting.
5. With **Download buttons** on and default site access, refresh YouTube or X. Verify **Download** queues one job and the chevron opens **Download options**.
6. With **All websites** enabled, refresh another site. Download a public image or video. Verify the file URL reaches the queue and the clipboard stays unchanged. Restore your preferred site access.
7. Right-click a v1 magnet link and choose **Download link with Rill**. Check that Rill asks for confirmation, then cancel. With native integration off, repeat the command and verify the message shows no magnet address, tracker details or **Open Rill** button.
