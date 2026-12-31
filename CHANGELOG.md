# Rill releases

## [0.7.3](docs/GUIDE.md#rill-labs)

- Choose Standard, Adaptive or Custom under **… → Rill Labs**. Updating keeps your current settings. Adaptive can start on the original link while Rill checks mirrors, use larger requests on slow sites and adjust the number of connections sooner.
- Download Doctor shows the last saved resume point and progress during mirror checks. When speeds vary, the sidebar and Details show a range for the time left.
- Gaming mode can gradually recover after one server settles at a higher delay. Rill keeps backing off if delays rise across multiple sites.
- Fusion can fetch one copy of a repeated block and fill the other positions locally. Selective ZIP downloads need fewer requests for small files.
- Downloads show Finishing while Rill saves the last data to disk.
- Files from the same site share stalled connections more evenly. If several requests fail together, a shorter retry delay can no longer override a longer one.

## [0.7.2](docs/GUIDE.md#rill-labs)

- Paste Base64-encoded magnet links to review them before downloading. Rill can try up to three more trackers when public magnets stall. For unfamiliar trackers, choose **Retry with public trackers** only if you know the torrent is public.
- Gaming mode offers three presets and a custom delay. Slow HTTP ranges get help sooner.
- Try Rill Labs, Download Doctor and deadlines. The optional network experiments start off.
- Fusion verifies blocks from a local copy, direct links and compatible torrents. Rill LAN shares a selected file with a paired device on a private network.
- Download recipes save reusable file lists. Instant Play can start supported videos while they download.
- The extension distinguishes queue acceptance from a finished download and explains sign-in, verification and other media failures. Rill continues to use separate requests without your browser sign-in.

## [0.7.0](docs/GUIDE.md#installation)

- Rill now runs on Linux and macOS, including Intel and Apple Silicon Macs. These editions use system media tools and keep their own queue and settings in your profile.
- Large downloads share connections more fairly when a host stalls. A pinned queue item keeps its place through a temporary connection loss.
- Torrent speed and time left follow received bytes, including when pieces take several seconds to finish. Stalled peers back off so other downloads get a turn.
- Browser handoffs allow more time for Rill to start. Retrying a delayed confirmation keeps the same request ID.
- This release also fixes clip end times, keyboard focus, queue selection and updates on slow connections.

## [0.6.3](docs/GUIDE.md#torrents-and-magnet-links)

- Fixed a false “A torrent filename is unsafe on Windows” error for Internet Archive torrents and magnets. Rill recognizes their padding entries and leaves them out of the file list, saved folder and progress total.
- Choose **Retry** on a magnet that failed at 0 B, or reopen the `.torrent` file if it failed during preview.

## [0.6.2](docs/GUIDE.md#direct-downloads-and-mirrors)

- Adaptive connections compare how many bytes arrive at different connection counts on long downloads. Rill favors fewer connections when extra ones do little and tests again as conditions change.
- Find alternate download sources automatically for supported public Internet Archive files. Set your preference under **Settings → General**. Your own alternate links take priority.
- Rill sends more work to faster matching mirrors, rechecks slower ones and keeps written bytes when a source fails.
- The speed meter smooths short bursts. Time left uses a longer history, waits for an initial reading and clears when a transfer stalls.

## [0.6.1](https://github.com/Rigsychu/Rill/releases/tag/v0.6.1)

- Find **New download**, file types, the selected file’s details, browser integration and settings together on the left. The speed graph and queue stay on the right.
- Choose **Check for updates** to see the latest stable GitHub release. Read the notes, then choose **Update and restart** when the queue is idle.
- See this release and earlier changes offline under **More actions → Changelog**.
- Updates check the Core ZIP against GitHub’s SHA-256 digest and the release checksums. Rill keeps your queue, preferences and optional media tools in place.

The in-app updater starts with this version. For 0.6.0 and earlier, use the [manual update instructions](docs/GUIDE.md#updating-rill).

## [0.6.0](https://github.com/Rigsychu/Rill/releases/tag/v0.6.0)

### Desktop

- Inspect a download alongside the queue, compare its speed with the total over the last minute, and see progress and speed for each active HTTP range.
- Use Outline file icons by default or switch to Matte or Violet in Appearance. New installs start in Obsidian. Existing themes are preserved.
- Paste multiple links, edit rows and choose how many files to run at once for this batch.

### Browser and transfers

- Send selected links from Chrome to a review screen. Filter, rename and skip possible duplicates. Check sizes, resume support and disk space on request.
- Share parallel range requests among files from the same server. Let other downloads use a slot during long retry delays.
- Wait for Internet connectivity to return without exhausting retries during a confirmed outage.
- Optionally remember a browser download's source page to help recover an expired link. This starts off and requires the matching desktop and extension update.
- Set per-file speed limits, change them in progress and get a single count-only completion summary for a batch.

[Windows installer](https://github.com/Rigsychu/Rill/releases/download/v0.6.0/Rill-Setup.exe) · [Portable Core ZIP](https://github.com/Rigsychu/Rill/releases/download/v0.6.0/Rill-Core-Windows-x64.zip) · [SHA-256 checksums](https://github.com/Rigsychu/Rill/releases/download/v0.6.0/SHA256SUMS.txt) · [Update instructions](docs/GUIDE.md#updating-rill)

## [0.5.0](https://github.com/Rigsychu/Rill/releases/tag/v0.5.0)

### Transfers and recovery

- A free connection can split the remaining work on a slow range. Add up to four mirrors to download matching ranges from multiple servers. Supplying a trusted SHA-256 lets Rill verify the complete file.
- Refresh expired links on paused or failed partial transfers. Rill checks the replacement and saved bytes before resuming. Matching browser downloads can also reconnect to an expired transfer.
- Select individual files from compatible remote ZIPs, local torrents and magnets. Torrent uploads remain off by default.

### Desktop and browser

- Press **Ctrl+M** for an always-on-top mini window. Use **Download statistics** to see 7, 30 or 90 days of completed files.
- Route downloads by website and file type in **Settings → Folders**.
- Select videos from public YouTube playlists, trim a single video or embed an available subtitle track with the optional media tools.
- Pause, resume and retry individual transfers from **Downloads** in the toolbar popup.
- The Windows packages include the full unpacked extension. The separate Chrome Web Store build excludes YouTube and has its own verified extension ID.

### Installation

[Rill-Setup.exe](https://github.com/Rigsychu/Rill/releases/download/v0.5.0/Rill-Setup.exe) installs Core offline and offers verified media tools from their upstream projects. The [portable Core ZIP](https://github.com/Rigsychu/Rill/releases/download/v0.5.0/Rill-Core-Windows-x64.zip) includes the extension. Both packages are for Windows x64 and are unsigned.

See the [update instructions](docs/GUIDE.md#updating-from-042), [checksums](https://github.com/Rigsychu/Rill/releases/download/v0.5.0/SHA256SUMS.txt) and [privacy notice](docs/PRIVACY.md).

Thanks to [anefzaoui’s Mister Download Manager](https://github.com/anefzaoui/misterdownloadmanager) for feature inspiration.

## [0.4.2](https://github.com/Rigsychu/Rill/releases/tag/v0.4.2)

This release includes the Windows x64 desktop app, its Chromium extension and a portable Core ZIP.

### Browser and desktop

- Saved themes now carry through to the extension toolbar icon, popup, progress bars and on-page Download controls. Switch back to the browser or open the popup to pick up a saved change.
- Rill can offer MPC-HC for video and audio files when Windows returns its packaged player and the file type is registered with MPC-HC. The confirmation identifies the choice and a delayed launch leaves **Open with…** available.
- The queue supports parallel HTTP transfers, pause and resume where available, priority, scheduling, checksums, and BitTorrent v1 downloads with optional uploads.

### Installing

- **Rill-Setup.exe** installs Core and can download verified media tools from their upstream projects. Select the optional box during setup to enable YouTube and X quality selection, audio and GIFs.
- **Rill-Core-Windows-x64.zip** includes the extension and works without the media tools. Extract the whole directory before starting Rill.
- To update an already-loaded extension after replacing its files, use **Apply update** in the popup or **Reload** on the extensions page, then refresh media tabs.

See the [setup guide](README.md#get-started) and [release checksums](https://github.com/Rigsychu/Rill/releases/download/v0.4.2/SHA256SUMS.txt).
