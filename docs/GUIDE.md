# Rill

Rill is a Rust download manager for Windows x64. Core includes the desktop app, browser extension, ordinary file downloads, BitTorrent v1 and magnets. The Windows installer offers optional tools for public YouTube videos and X / Twitter media.

## Start

1. Run **Rill-Setup.exe** from the [latest release](https://github.com/Mikethe3rd/Rill/releases/latest). For video quality selection, audio and GIFs, select **Add YouTube and X media tools (optional)** before clicking **Install and open Rill**. Setup downloads about 150 MB from GitHub for those tools and checks each file. Core installs offline. Rill installs for your Windows account and adds a Start menu shortcut. For a portable setup, extract the entire Core ZIP into a permanent folder and open `Rill.exe`.
2. In **Browser extension**, click **Set up Chrome** (also for Helium) or **Set up Edge instead**. Rill registers the bridge for your account, copies the extensions page address, and selects the extension folder in Explorer.
3. Paste the address into the browser and press **Enter**. Turn on **Developer mode** and drag the selected folder onto the page. You can also click **Load unpacked** and select that folder. Chrome requires this step for the local build. If it’s already loaded from this folder, choose **Apply update** in Rill’s toolbar popup or **Reload** on its extensions-page card. Refresh your open tabs.
4. Pin Rill and open its toolbar popup. **Connected** confirms the bridge works. **Take over downloads** starts enabled. Turn on **Download buttons** if you want to save videos and pictures directly from a page.

The desktop requires the Microsoft Edge WebView2 Runtime. You can also use Rill on its own. Press **Ctrl+N** to add a link, **Ctrl+V** to paste from the clipboard, or **Ctrl+O** to import a UTF-8 text list. Use one HTTP or HTTPS link per line. Rill deduplicates links within a batch.

## Appearance

Open **Settings → Appearance** or **More actions → Themes**. Preview Blurple, Harbor, Vice, Ember, Paper, Obsidian, Inlet or Ocean. The original dark and light themes and **Match Windows** are also available. **Palette Studio** lets you start from any preset, adjust fourteen colors and save a custom palette. A warning flags low contrast. **Cancel** or **Esc** restores the previous look.

Your accent colors the Rill logo, active percentages, progress bars and speed graph. File types use related shades in the sidebar, queue and download details. Paused, completed and failed transfers use the palette’s status colors.

After you save a theme, switch back to the browser or open the Rill toolbar popup. The extension uses your saved colors on its icon, progress display, popup and media buttons. It keeps a local copy of the last colors it received, so a temporary disconnect leaves the theme in place. Unsaved previews stay in the desktop app.

## Faster transfers

Each active download gets a Windows tray icon. Its number is the percentage, and its color matches the folded corner of the file icon in Rill. An arrow means the server hasn’t supplied a size. Hover for the filename, progress and speed, or click to find the row in the queue. Right-click any icon for the queue controls. Windows may place extra icons in the tray overflow. When all transfers stop, just the themed Rill icon remains.

The segments beside each active percentage show overall progress. A repeating pattern means the size is unknown. Click the file name to see the individual ranges. The graph at the bottom covers the last minute of combined transfer speed. Point to the line to check a sample.

- Rill checks whether the server supports ranges and supplies a file version. When it does, Rill can fetch several pieces at once, save progress, and resume after a restart. During a temporary network outage, Rill waits and retries with the same connection count. Server throttling can reduce it. It rechecks the original link if a signed redirect expires. It reuses bytes across a refreshed signature only with the same source, destination origin and path, strong ETag and size. A server that only supports a single stream may require starting over after a pause. Speed varies by server, network, and storage.
- **Settings** starts with eight connections per file and three simultaneous files. Adjust these independently. Changing **Connections per file** takes effect on active segmented transfers. Rill starts extra requests when there are enough pending pieces. Lowering the limit lets requests already in progress finish before starting more. When a host accepts some requests but throttles others, Rill remembers a lower connection count for ten minutes. It keeps this hint in memory and clears it when you change the connection setting.
- Right-click a transfer and choose **Finish this first** to give it priority. Rill yields resumable transfers and lets non-resumable streams and media continue. **Restore queue** ends priority early. Manually paused jobs stay paused.
- Open the speed menu at the bottom for a permanent cap or **1 MB/s for 15 minutes**. The temporary limit applies immediately to direct files and clears on exit. Media helpers take the current limit when they start. Changing a limit during a video transfer affects subsequent media jobs.
- Click a filename to inspect its segments, speed, source, save location and errors. Provide an expected SHA-256 in **New download** to reject a mismatched direct download before it becomes visible. You can also calculate a checksum after a download.
- Use **Retry failed downloads** in the queue menu to restart failed jobs together. **Start** can queue a job for later. Rill must be running when the scheduled time arrives. With **Use the system tray** enabled, browser downloads start quietly and closing the window leaves active and scheduled work running. Double-click Rill or use **Show Rill** in the tray to see the queue. **Ctrl+Q** exits completely.
- **Keep the PC awake while downloading** is off by default. Turn it on to request that Windows stay awake while connecting, downloading or finishing a file. The display may still turn off. Rill releases the request when all work is paused, idle, waiting for a retry or scheduled.
- Removing an item clears its history and any owned partial data. Rill retries locked temporary files even after a restart. Pausing a stream that cannot resume releases unusable data. Finished files remain on disk. Name collisions receive a numbered suffix.

## Torrents and magnet links

- Choose **New download → Torrent file** or paste a single `magnet:` link. After downloading a `.torrent` through Rill, choose **Add torrent** in its row. In Chrome, right-click a magnet link in a regular window and select **Download link with Rill**. Review the destination and upload setting before starting. Cancelling discards the request. Rill leaves your existing Windows associations and normal browser clicks alone.
- **Upload while downloading** starts off. This switch affects **all torrents**. With it on, peers may request finished pieces during a download. In **Settings**, set the **Upload cap per torrent**. The default is 256 KB/s per active torrent (256 KiB/s). Enter **0** for unlimited or **16** and above for a limit. A new cap takes effect while downloading. Switching uploads on or off reconnects peers and rechecks partial data. Rill stops sharing when the transfer ends and never keeps a finished torrent seeding.
- Peers and trackers can see your IP address even with file uploads off. Magnet links can contain private tracker credentials. Only use links you trust and content you may download and share. Rill uses the supplied trackers to resolve magnets that have them. Trackerless magnets require public DHT lookup. Known private torrents require a tracker and skip DHT. Rill does not request router port forwarding.
- Click a torrent’s name to see the info hash, file count, connected peers and uploaded bytes. Pause, resume, scheduling and queue priority work as for direct files. When resuming, Rill checks saved pieces against the torrent hashes. The download speed setting applies separately to each torrent with a minimum nonzero limit of 16 KiB/s. The HTTP connections setting has no effect on torrent peers.
- Rill accepts BitTorrent v1 and the v1 portion of hybrid magnets. It downloads the whole selection into one file or a new folder and leaves existing files in place. Pure v2 links, symlinks, Windows-incompatible names, metadata over 8 MiB and bundles over 10,000 files are unsupported. Rill keeps the source metadata protected for your Windows account while the transfer is pending.

## Browser handoff

The extension pauses an eligible file in Chrome while Rill checks the direct address. After the desktop saves the job, Chrome cancels its copy. A cancelled entry in Chrome is normal. If the browser cannot confirm the handoff, the extension tries to resume its copy. Open the extension popup to see combined progress and speed. **Open queue** brings up the desktop window. Only counts, speed and percent are returned for the activity display. Check Rill before retrying an ambiguous transfer. A site can change a URL or revoke access after handoff.

In the popup, choose **All file sizes** or a minimum from 1 MB to 1 GB under **Take over downloads**. With a minimum set, Chrome keeps smaller downloads and files of unknown size. This does not affect manually submitted links.

Right-click the Rill toolbar icon and check **Keep next download in Chrome** to make a one-file exception for the next eligible download. Uncheck it to cancel. Switch off **Take over downloads** to leave all downloads in Chrome. Right-click individual links, images or videos to send them to Rill. Very short downloads, private windows, other extensions’ downloads and non-web addresses such as `blob:` normally stay in the browser. Links that depend on a sign-in, form submission, browser cookies, headers or a one-use token can fail. Use the original site in Chrome with takeover off for those.

## Video, audio and GIFs

With **Download buttons** enabled, hover over a video or photo on X, or a YouTube video. Click **Download** to send it straight to the queue. For YouTube or X videos, the main button selects the best available quality. Click the arrow next to it for resolutions, GIF or audio. You can choose **All websites** to include direct public images and videos on other HTTP and HTTPS pages. Chrome asks before granting that wider access. Refresh tabs after enabling. Buttons skip small icons and embedded frames. Generic pages need a direct file address, so a player using a `blob:` stream may have no button.

If Rill loses a reply, the extension checks whether the app already saved that request. Only an explicit negative receipt allows a single repeat with the same ID. If you still see **Try again**, read the message and check Rill’s queue. Click the arrow and choose **Open in Rill** to use the optional `rill://` confirmation dialog without copying a post link. A queued job can still fail if the site refuses the subsequent transfer.

Open an individual public YouTube video, Short, or X / Twitter post, then click the Rill extension. You can also paste a public page address into Rill. **Check qualities** lists available resolutions. **Best available** chooses a source automatically. Resolution choices set a maximum, and actual formats depend on the site. Requests that need separate audio and video are merged where available. MP4 is preferred. The details panel shows the selected source height when supplied.

Choose **Animated GIF** for a looping image. Clips up to 15 seconds use up to 720 pixels on the longest edge at 15 fps. Longer clips up to 45 seconds use 540 pixels at 12 fps. Clips up to two minutes use 420 pixels at 10 fps. Rill keeps smaller frames at their original size. **Audio only** produces M4A when audio exists.

Use **Play in Rill** on a finished MP4, WebM or supported audio file to play and seek locally. Playback depends on WebView2 codec support. Right-click a completed item and choose **Open file**. Review the app in the confirmation. For media registered to MPC-HC where Windows resolves to its packaged player, Rill offers MPC-HC directly. To pick another app use **Open with…**. If a launch takes unusually long, check for a pending Windows prompt before trying again.

Rill processes a single accessible item at a time per link. Live broadcasts, protected media and videos requiring account access or verification are unsupported. Use content you have permission to save. Sites can change their formats or reject requests. The bundled tools do not import browser sessions.

On first media use in each process, Rill checks the bundled executables and libraries against embedded SHA-256 checksums. If a check fails, restore the complete matching media folder from a verified backup or reinstall with the media option selected. The app keeps those files open and checks the folder contents again before each use. Normal file downloads and extension status checks skip this work.

## Data and removal

Rill stores settings, a Windows user-protected job list and its backup under `%LOCALAPPDATA%\Rill`. The WebView profile lives here too. Work files stay in a per-job `.rill-…` folder on the destination drive. Saved files use ordinary Windows file permissions. Rill attempts to apply Windows’ internet-zone marker on supporting volumes and never opens files automatically. Review downloaded files before opening them.

Rill retries brief file locks. It shows a warning if it recovers the queue from the previous snapshot, repairs settings, or skips invalid rows. Older unencrypted queues are upgraded with pending transfers paused. If both queue copies are unreadable, Rill offers to keep the originals in a recovery subfolder and open a fresh queue. Choose **No** to exit without changes.

The bridge accepts only the bundled extension ID and, in paired builds, the publisher’s verified Store ID. Rill starts no web server. The separate `rill://` handler is optional and opens a confirmation dialog. To disconnect, switch off both integrations in Rill and remove the extension from Chrome. To remove the app, exit Rill, then remove the application folder and its Start menu shortcuts. Leave the data folder intact if you want to keep your queue.

## Build and test

Use Windows x64, Rust stable with the MSVC toolchain, Visual Studio C++ Build Tools, the Windows SDK, WebView2, Python 3.11+ and Node.js 22+ with npm for packaging and tests. Run in a developer PowerShell from the source folder.

```powershell
cargo build --locked --bins --example driver
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all -- --check
node --test tests/*.cjs
python -B tests/fixture.py --self-test
python -B tests/test_queue.py
python -B tests/test_recovery.py
python -B tests/torrent_fixture.py --self-test
python -B tests/torrent_transfer.py
python -B tests/benchmark.py
```

The torrent tests use generated files, a local tracker and loopback peers with public discovery disabled. They exercise metadata exchange, file and folder downloads, resume, upload consent and rate changes.

The benchmark uses a loopback origin with an artificial delay per connection. It verifies all outputs, live cap changes, pause and resume. It measures Rill against itself at different connection counts.

```powershell
python -B scripts/fetch_media.py
python -B scripts/fetch_media.py --verify
python -B tests/media.py
npm.cmd ci --ignore-scripts
.\scripts\release.ps1
python -B tests/release_privacy.py
python -B tests/release_desktop.py
python -B tests/desktop_tray.py
python -B scripts/package.py
python -B scripts/setup.py --web
python -B tests/setup_web.py
python -B scripts/setup.py
python -B tests/package_smoke.py
python -B tests/release_privacy.py dist/*.zip dist/Rill-Setup.exe dist/Rill-Setup-Web.exe
python -B tests/release_source.py
```

The release script builds optimized Rust executables, remaps local source paths and shortens local identifiers in the embedded desktop scripts. Chrome scripts and the editable project stay readable. The ZIPs omit debug symbols, source maps, build caches and Node dependencies. These steps reduce exposed build details. They cannot make a binary impossible to reverse engineer. A normal debug build needs no npm installation.

The desktop smoke test uses an isolated Windows desktop and a temporary queue. It checks both a foreground launch and a tray-only capture, then verifies a second launch opens the running app. It checks the optional sleep request if Windows allows reading the power report.

Media tests generate local HLS fixtures with FFmpeg, including split audio and video, silent portrait video, and multiple resolutions. To package Core, the extension and source without the full installer, skip the media steps and use `python -B scripts/package.py --core-only`. Packages go into `dist`. The source archive excludes the build toolchain, dependencies, binaries and user data.

The installer builder uses Windows’ .NET Framework 4.x compiler. The `--web` build embeds Core and offers the optional download from upstream. It produces `dist/Rill-Setup-Web.exe`, named `Rill-Setup.exe` on GitHub. Run `python -B tests/setup_web.py --online` to check the pinned downloads. The default builder produces a local offline installer containing the media binaries. Keep it separate from public release assets. Both builds support `--verify` and refuse to replace an existing installation. Release builds are unsigned. Compare the public download with `SHA256SUMS.txt` from the same release.

For a Web Store draft upload, use **Rill-Chrome-Web-Store.zip**. See `scripts/store/README.md` in the source package for the publishing checklist, pairing step and privacy page. The Store ZIP alone cannot connect to an unpaired desktop build.

The portable app accepts a single HTTP(S) link, magnet link or local `.torrent` file on the command line. `Rill.exe --enable-browser` and `Rill.exe --disable-browser` manage the current user's bridge registration. The extension and Windows executable must be from matching builds. Re-enable the bridge if you move the app and reload the unpacked extension if its folder changes.

After packaging, `.\scripts\install.ps1` installs a fresh per-user copy in `%LOCALAPPDATA%\Programs\Rill`. It checks the ZIP, registers the bridge and creates **Rill** and **Set up Rill for Chrome** in Start. The latter runs `Rill.exe --setup-chrome` and works while an earlier copy is downloading. Run with `-WhatIf` to preview the destination, `-Core` to install Core, or `-NoBridge` or `-NoShortcut` to skip those steps. Existing installations stay untouched. If only an identical extension folder is already staged there, `-UseStagedExtension` checks each file against the ZIP and keeps the folder in place.

### Optional interface tests

The end-to-end tests use Python Playwright and Chromium for Testing. They require a debug build, an interactive Windows session, and a test account with no existing Rill bridge for the Chromium checks. The desktop driver uses an isolated data directory and a debug-only loopback WebView2 test port. Chromium tests use disposable browser profiles, temporarily register this build's bridge for the test account, and unregister it when done.

```powershell
python -m pip install playwright
python -m playwright install chromium
python -B tests/desktop_flows.py
python -B tests/desktop_large.py
python -B tests/desktop_priority.py
python -B tests/desktop_setup.py
python -B tests/desktop_themes.py
python -B tests/extension_update.py
python -B tests/desktop_playback.py
python -B tests/desktop_badges.py
python -B tests/desktop_torrent.py
python -B tests/bridge_assets.py target/debug
python -B tests/chromium_hover.py
python -B tests/chromium_handoff.py
python -B tests/chromium_benchmark.py
```

`tests/chromium_pages.py` additionally asks for live public X metadata. It uses a separate test copy of the manifest with site access already granted because the headless browser cannot complete interactive permission prompts. The shipping extension keeps host permissions optional.

With both binaries built, `python -B tests/release_torrent.py` schedules a local magnet in a temporary profile with the debug driver. Only the release app connects to the loopback tracker and peers, with DHT disabled. It checks the exact folder contents, zero uploads and background operation.

With the matching bridge already installed, `python -B tests/browser_media.py --browser chromium --mode lost-reply` exercises the page buttons, a lost native reply and queue deduplication in an isolated profile. Other modes are `normal` and `disconnected`. Use `--browser helium` for a standard per-user Helium installation. The pages and media addresses are fixtures. The test checks the queue without fetching internet media.

After installation, run `python -B tests/release_chrome.py` to check a cold handoff and the popup with the registered bridge. This uses a temporary browser profile and download folder on a separate Windows desktop. It leaves the registration and your normal Chrome profile unchanged.

See `THIRD-PARTY-NOTICES.txt` in the binary archives and `media-notices/README.md` in the full and source packages for third-party notices, versions and source references. Each third-party project retains its own license. Rill’s source is licensed under Apache-2.0. See `LICENSE`.
