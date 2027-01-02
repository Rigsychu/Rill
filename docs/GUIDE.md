# Rill

Rill runs on Windows x64, Linux x64 and macOS on Apple silicon and Intel. Every Core package includes the desktop app, browser extension, direct downloads, ZIP file selection, BitTorrent v1 and magnets. Optional media tools add quality choices, playlists, clips, subtitles, audio extraction and GIFs for supported public videos.

## Installation

Get the package for your system from the [latest GitHub release](https://github.com/Rigsychu/Rill/releases/latest). The release includes `SHA256SUMS.txt`. Check a download with `Get-FileHash` on Windows, `sha256sum` on Linux or `shasum -a 256` on macOS.

### Windows

Run **Rill-Setup.exe** from the [latest release](https://github.com/Rigsychu/Rill/releases/latest). For public videos, playlists, subtitles, trimming, audio and GIFs, select **Add YouTube and X media tools (optional)** before clicking **Install and open Rill**. Setup downloads about 150 MB from GitHub for those tools and checks each file. Core installs offline. Rill installs for your Windows account and adds a Start menu shortcut. For a portable setup, extract the entire Core ZIP into a permanent folder and open `Rill.exe`.
The Windows desktop uses Microsoft Edge WebView2. If you have Rill already, see [Updating Rill](#updating-rill).

### Linux

The x64 builds target Ubuntu 24.04. In the folder containing the download, install with `sudo apt install ./Rill-Linux-x64.deb`. Start **Rill** from your applications menu. The package installs under `/opt/rill` and offers Rill as a handler for magnet links and torrent files.

For a portable copy, extract `Rill-Core-Linux-x64.zip` into a permanent, writable folder. Keep `Rill`, `rill-bridge` and `extension` together and retain the executable permissions from the ZIP. On Ubuntu 24.04 install the following runtime dependencies and launch the app as your normal user.

```sh
sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0t64 libxdo3 libayatana-appindicator3-1 \
    libssl3t64 xdg-utils gstreamer1.0-libav gstreamer1.0-plugins-good
./Rill/Rill
```

Tray integration depends on the desktop supporting an AppIndicator or StatusNotifier host. Without a tray, Rill keeps a window available for incoming browser downloads. For saving and resuming files, use a local filesystem with exclusive rename support.

### macOS

Choose `arm64` for Apple silicon or `x64` for Intel. The minimum system version is macOS 13. Open the disk image and drag **Rill** to Applications before launching it. Eject the image. If you use the ZIP, move the entire extracted `Rill.app` to Applications. Leave its contents together.

The app has an ad hoc signature. It has no Developer ID signature or Apple notarization. macOS may block a first launch. Review [Apple’s instructions for safely opening apps](https://support.apple.com/en-us/102445) before deciding whether to open the downloaded copy. You can also [build the app locally](#linux-and-macos-builds).

Use **⌘** instead of **Ctrl** for Rill shortcuts on a Mac. For example, **⌘+N** opens New download.

### Optional media tools on Linux and macOS

Install a current `yt-dlp` with its default components and FFmpeg including `ffprobe`. Add Deno for YouTube. On macOS with Homebrew you can run `brew install yt-dlp ffmpeg deno`. On Linux, install FFmpeg with your package manager and follow the [yt-dlp installation guide](https://github.com/yt-dlp/yt-dlp/wiki/Installation) and [Deno instructions](https://docs.deno.com/runtime/getting_started/installation/). Rill needs a recent version of yt-dlp that supports the JavaScript runtime and remote-component options. FFmpeg should include the libx264 encoder for standard video clips and libsvtav1 for high-bit-depth clips.

Rill looks in `~/.local/bin`, `~/.deno/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, `/opt/local/bin` and `/usr/bin`. Keep `ffmpeg` and `ffprobe` together. Install updates for these tools through their original source. A desktop update leaves them alone.

## Start

1. Open Rill. The browser extension is optional.
2. In **Browser extension**, click **Set up Chrome** (also for Helium) or **Set up Edge instead**. Rill registers the bridge for your account, copies the extensions page address, and shows the extension folder in your file manager. On macOS it lives in `Rill.app/Contents/Resources/extension`. Browsers installed in containers may lack access to the local host.
3. Paste the address into the browser and press **Enter**. Turn on **Developer mode** and drag the selected folder onto the page. You can also click **Load unpacked** and select that folder. Chrome requires this step for the local build. An older installation may need **Apply update** in Rill’s toolbar popup or **Reload** on its extensions-page card once to enable automatic updates.
4. Pin Rill and open its toolbar popup. **Connected** confirms the bridge works. If the extension is already installed, you can register the bridge manually under **Browser extension → Enable browser integration**. **Take over downloads** starts enabled. Turn on **Download buttons** if you want to save videos and pictures directly from a page.

Press **Ctrl+N** for **New download**, **Ctrl+V** to paste from the clipboard, or **Ctrl+O** to import a UTF-8 text list. Use one HTTP or HTTPS link per line. Rill deduplicates links within a batch.

### Start five downloads together

Paste five links into Rill, or choose **New download → Add rows** and enter them one at a time. **Enter** moves to the next row. **Paste** and **Import** keep the links you've already entered. Check the rows, choose **5** under **At once**, then click **Download 5 files** or press **Ctrl+Enter**.

**At once** applies only to this batch, including after pausing or restarting Rill. **Default** follows **Settings → Active downloads**. Choosing a higher number makes extra slots available to this batch. Downloads already running count toward the total and keep their place. Choosing **1** runs the batch in sequence and leaves other slots available.

Rill skips repeated links in the list. **In queue** is a warning. Choose **Review files** to skip a match or keep another copy. A video quality choice applies to supported YouTube and X links in the list. Direct files stay unchanged. Open magnets and whole playlists separately to choose their contents.

For longer lists, **Text view** accepts up to 1,000 links. Rill switches to it automatically above 50 rows. The number of files running at once is separate from the number of connections each file can use.

### Review a selection before downloading

In a regular Chrome window, highlight a group of links or written web addresses, right-click the selection and choose **Send selected links to Rill**. Rill opens **Review files** with the links in page order and counts for repeats and unsupported addresses. If you already have a draft open, finish or cancel that draft first. The selection waits for you.

- Use the file-type filter to find PDFs, images, archives, videos or audio. **Keep only matches** selects just that group. A filter on its own changes only what you see.
- Click a direct file's name to edit it. Rill selects the stem so you can type a new name and keep the extension. Video page names come from the media tools.
- **Check files** asks the servers for names, sizes and resume support for up to 50 selected direct links on the current page. Rill also shows available space when it can read the destination. A check can consume a one-time link, so skip this step for those links. A server can change its answer before the transfer starts.
- **Skip duplicates** clears likely matches in the filtered group. Rill compares links and, when available, file names and sizes. Leave a box checked to keep both. Rill chooses a free name if a file already exists.

Only **Download** adds the checked rows. The browser handoff accepts up to 1,000 links within its 128 KiB message limit. Split larger selections into smaller groups.

<a id="updating-from-042"></a>

### Updating Rill

**Windows 0.6.1 or later, portable Linux and macOS**. Select **Check for updates** in the left sidebar. Rill shows the installed version, the latest stable version and the release notes. If a new release is available, finish or pause any active and queued downloads, then choose **Update and restart**. You can cancel while the package downloads. After Rill verifies the files and checks the queue again, it saves your queue, replaces Core in the same folder and opens the new version. Preferences, downloads, future schedules and optional media tools stay in place.

**Linux Debian packages** use system-managed updates. Choose **Open GitHub release** when Rill finds a new version, download the new `Rill-Linux-x64.deb`, exit Rill and run the same `sudo apt install ./Rill-Linux-x64.deb` command. Rill does not request administrator access.

For portable Linux and Mac updates, keep the application directory and its parent writable. The update exchanges a complete app folder on the same volume. If an installation contains extra files or the volume cannot swap folders, use a fresh copy from the release page instead. Do not store personal files in the application folder.

The desktop contacts [GitHub’s public release API](https://docs.github.com/en/rest/releases/releases#get-the-latest-release) only when you check or install. It sends an ordinary HTTPS request identifying the Rill version, without your queue, links or GitHub credentials. Rill checks the portable ZIP against the release’s SHA-256 list and [GitHub’s asset digest](https://docs.github.com/en/rest/releases/assets#get-a-release-asset). Both come from GitHub. Neither check establishes an independent publisher identity. A changed release requires a new check.

**More actions → Changelog** shows the releases included with this copy of Rill, even offline.

**Manual updates for 0.6.0 and earlier**. Exit Rill with **Ctrl+Q** and wait for it to close. The installer leaves existing installations alone. To install again at the same location, keep a backup of your old program folder under a different name, then run setup and choose the same media option. Keep `%LOCALAPPDATA%\Rill` in place for your queue and settings. For a portable copy, extract the new ZIP to a clean folder.

The bundled extension checks for matching local updates when the browser starts, regains focus or opens the Rill popup. Close the popup and let pending handoffs finish so it can reload automatically. Refresh existing tabs if their download buttons need to reconnect. The Chrome Web Store edition updates through the browser.

If the program moved, open the new Rill and enable browser integration again. If you moved to a new folder, remove the old unpacked extension and load the current one. Use desktop and extension versions 0.6.0 or later together for **Send selected links to Rill** and **Remember source pages**.

## Automatic folders

Open **Settings → Folders → Add rule**. Enter a **Website** such as `example.com`, select a **File type**, or set both. Choose a local folder under **Save to**, then click **Save changes**. Website rules include subdomains. If you specify both conditions, both must match.

Rill checks the original address and initial filename of each new download. The first enabled match wins, so use the arrows to put specific rules first. Unmatched files use your default folder. To override the rules for one download or batch, clear **Use folder rules** in **New download** or choose a folder there. Existing jobs keep their destinations.

## Appearance

Rill starts with the **Obsidian** theme and **Outline** file icons. Upgrading keeps your saved theme. Under **Settings → Appearance → File icons**, choose **Outline**, **Matte** or **Violet**. The queue and file-type menu preview your choice together. Click **Save changes** to keep it.

Open **Settings → Appearance** or **More actions → Themes**. Preview Blurple, Harbor, Vice, Ember, Paper, Obsidian, Inlet or Ocean. The original dark and light themes and **Match system** are also available. **Palette Studio** lets you start from any preset, adjust fourteen colors and save a custom palette. A warning flags low contrast. **Cancel** or **Esc** restores the previous look.

Your accent colors the logo, active percentages, progress bars and speed graph. After saving, switch to your browser or open the toolbar popup to apply the same palette to the extension. It keeps the last saved colors locally through temporary disconnects.

## Follow the queue

Click a row to see its progress, speed, source, save location and available actions in the left sidebar. Double-click the row, press **Enter** on it or choose **Details** to open the full dialog. Use the checkboxes for bulk actions. You can combine any status tab with **All file types** and search.

The graph above the queue shows the last minute. The top line is the combined speed of every download, even those hidden by filters. The shaded area follows the active file in the left sidebar. Point at the graph or focus it and use **←** and **→** to inspect a sample. **Esc** returns to live readings.

Speed is smoothed over a few seconds. **Time left** waits for about five seconds of progress and uses a longer history so that short gaps have less effect. If no bytes arrive for three seconds, the speed falls to zero and the estimate clears until enough new data arrives. The overall estimate covers active downloads and waits for each of them to have an estimate.

Press **Ctrl+M** or choose **More actions → Mini mode** for an always-on-top window. Use the left and right arrows to switch downloads, then pause, resume or retry the displayed item. Click its name to find it in the full queue. **Esc** or **Ctrl+M** restores the full window.

Open **More actions → Download statistics** to compare daily **Count** or **Size** over 7, 30 or 90 days. Point at a bar or use the arrow keys to inspect a day. The chart uses local completion dates and final file sizes. The status, file type and source breakdowns cover all dates. Removing an entry also removes it from these local statistics.

On Windows, each active download gets a tray icon showing its percentage or an arrow for unknown size. Its color matches the dot on the file icon in Rill. Hover for the filename, progress and speed, click to find the row, or right-click for queue controls. Check the tray overflow for hidden icons.

The segments beside each active percentage show overall progress. A repeating pattern means the size is unknown. For parallel HTTP downloads, the left sidebar shows how far each connection has progressed through its range and its current speed. When paused, the panel shows saved progress instead.

## Direct downloads and mirrors

**Settings → General → Find alternate download sources** is on by default. Rill starts the original transfer while checking for copies. You can turn discovery off for future starts and resumes. Adding your own alternate links skips discovery.

- For a public Internet Archive file, Rill sends the item identifier to the [Archive metadata API](https://archive.org/developers/md-read.html) to get the storage directory and [available data nodes](https://archive.org/developers/md-record.html). It checks only those nodes and skips signed links.
- For other sites, Rill can use a limited set of [Metalink/HTTP duplicate links](https://datatracker.ietf.org/doc/html/rfc6249). The links must use HTTPS on the same origin, keep the filename and omit queries. The server’s whole-file SHA-256 must match the hash you entered.

For a single direct file, open **New download → Mirrors & SHA-256**. Under **Alternate links**, paste up to four different links to identical copies, one per line. Use HTTPS mirrors for an HTTPS source. For a whole-file check, paste the publisher’s 64-digit hash under **Verify with SHA-256**. Rill discards the download if the hash differs.

Rill checks mirrors for files of at least 1 MiB that support parallel downloads. Each server must support byte ranges and provide a strong ETag or stable Last-Modified date. Rill compares file sizes and 4 KiB samples from the beginning, middle and end. Without a supplied hash, it also requires matching strong ETags. Rill skips unsuitable mirrors and can continue with the original link.

Open **Details** to see how many mirrors matched. Rill measures incoming bytes and gives faster sources more of the remaining work. It occasionally tries slower ones again. If a mixed download fails SHA-256 verification and retries are enabled, Rill makes a clean attempt with the original link alone.

When one range slows down and no speed cap is active, a free connection can take over part of the remaining work. Saved bytes stay in place. Actual speed depends on the server, network and storage.

## How Rill compares

Choosing a download manager often comes down to what happens when a transfer slows down or a file needs repair. These examples compare documented features with workflows you can try in Rill 0.7.3. They aren't speed rankings or claims of exclusivity.

| Familiar feature | What you can do in Rill |
| --- | --- |
| [IDM dynamically divides work between connections](https://www.internetdownloadmanager.com/support/segmentation.html) | See how a transfer is using its connections. **Download Doctor** reports splits and endgame races. On eligible transfers, **Shadow scheduler** shows an estimate based on different connection counts and **Adaptive memory** can reuse the result on your next download. |
| [Free Download Manager offers scheduling, traffic controls and previews](https://www.freedownloadmanager.org/features.htm) | Set a **finish time** and see the average speed still needed. If you start a game, **Gaming mode** can ease off as HTTP delays rise. When you seek ahead in an eligible video, **Instant Play** prioritizes that part of the file. |
| [aria2 combines sources and verifies chunks with Metalink](https://aria2.github.io/manual/en/html/README.html) | Give **Fusion** a trusted block map and a damaged or older copy. It can reuse matching blocks even when they've changed position, fill gaps from a direct link, mirrors or compatible peers, and save a separate verified copy. |

## Rill Labs

Open **… → Rill Labs** to change the optional experiments. Compare the result on your own transfers with **right-click → Download Doctor**. A server can impose a fixed speed limit regardless of connection count.

Under **Transfer tuning**, choose a preset and click **Save**. Updating keeps your existing settings. These three choices control Smart ranges, Predictive splitting, Disk-aware buffering and the Shadow scheduler.

- **Standard** uses Rill’s regular transfer engine with those four options off. This is the default in normal builds.
- **Adaptive** enables the four together. Try this if you want Rill to adjust connections, request sizes and disk writes automatically.
- **Custom** lets you choose them individually. If you select all four or clear them all, Rill shows the matching preset next time.

Changing presets leaves Gaming mode, site memory, racing, network routes and manual limits alone. Use **Site memory and racing** and **Use two networks** for the other experiments.

| Control | What changes |
| --- | --- |
| Smart ranges | Rill can request larger chunks when a site responds slowly, open more connections sooner when a brief transfer could benefit, and start on the original link while checking mirrors. Selecting two network addresses disables this feature. |
| Adaptive memory | Rill learns connection counts from previous transfers. It stores up to 128 hashed origins, timestamps and connection counts in `connection-memory.json`. Entries are used for up to seven days. Turning memory off clears the cache. |
| Predictive splitting | A free worker can take part of a slow range to shorten a long tail. |
| Endgame racing | A second verified mirror can race a small remaining range. Both requests may use data. |
| Disk-aware buffering | Rill adjusts the write buffer in response to observed disk write times. |
| Shadow scheduler | Download Doctor estimates an alternative connection count from measured samples. The estimate doesn't start another transfer. |
| Protocol racing | Rill compares response times on different scheduled ranges. Standard builds include HTTP/1.1 and HTTP/2. For an experimental HTTP/3 build, set `RUSTFLAGS="--cfg reqwest_unstable"` and add `--features http3` to the Cargo build command. |
| Gaming mode | Start with **Balanced** (40 ms) for most games. **Competitive** (15 ms) slows downloads sooner, while **Speed first** (100 ms) lets downloads run faster for longer. Choose **Off** to disable it. **Advanced** lets you set a custom delay from 5 to 250 ms. |
| Primary and secondary network | Select addresses on two different connections. Only eligible ranges use the second address. The allowance is in MiB per running app session and includes canceled or failed requests. Restarting resets the allowance. It excludes protocol overhead, probes, full streams and traffic routed by the OS. Either connection may incur charges. |

The last route, gaming cap and HTTP delay in Download Doctor describe app-wide activity. For a direct download, open **New download → Mirrors & SHA-256 · Finish by** and enter a local time. You can also right-click a row to set, change or clear its deadline. Earlier deadlines take priority for free slots. Once the size is known, Rill paces the remaining bytes with 15% headroom and releases the pacing target in the last 30 seconds. Existing speed limits remain in effect. A deadline can't guarantee completion.

### Read a live transfer

Right-click an unfinished download and choose **Download Doctor**.

- **How much could I resume?** **Last resume point** shows the bytes recorded in the last successfully saved range map. It can trail the live counter. Restarting still requires the same file and a server that supports resume. After all data arrives, **Finishing** includes the time Rill spends saving it to disk.
- **Why does the sidebar show a range?** When recent speeds fluctuate, Rill shows the time left at faster and slower recent speeds. The table keeps one estimate. Hover over that estimate or open Details to see the range. It clears after a stall or pause.
- **Did the mirror help?** Watch **Saved during mirror checks** for the amount received from the original link before Rill finished checking other sources. This number measures the original link’s head start. Rill checks the other file’s size, version and sample bytes before asking it for download data.
- **Can it finish on time?** With 3.6 GB left and one hour to go, you need an average of 1 MB/s. Check **Average needed** against your current speed and file limit. If your limit is 500 KB/s, move the deadline or raise the limit. Rill won't override it.
- **Would more connections help?** Enable **Shadow scheduler** before a large, uncapped direct download. Rill needs enough ranges and time to compare two connection counts. **Shadow estimate** uses those measurements without downloading a second copy. A short transfer may finish before a comparison is possible.
- **Why did speed fall during a game?** Check **Added HTTP delay** and **Gaming cap**. Rill measures download server response times. A slow server can trigger the same response as a busy connection. Choose **Off** under Gaming mode to stop automatic slowdowns. Any speed limits you set separately still apply.

### Repair or update a file

1. Obtain a trusted block map from the publisher, or use **… → Fusion & file repair → Create a block map** on a known-good copy. Rill writes a `.rillmap` next to the selected file. A map of an already damaged file would describe the damaged bytes.
2. Enter a direct link for the desired version and choose its map. Optionally select the old or damaged file for local reuse. Rill can recognize matching blocks at block boundaries even when reordered. The original stays intact.
3. Optionally add mirrors and a known SHA-256, or select matching public single-file v1 torrent metadata. Peers and trackers can see your IP. Fusion disables uploads and uses HTTP alone when capped.
4. Start the transfer. Rill verifies blocks and checks the final SHA-256 before publishing the new file. Download details show local and peer contributions. Repeated blocks of the same length and SHA-256 can share one verified copy. If part of a file is damaged, another intact occurrence can repair it locally.

### Play, repeat or share

- **Instant Play** appears on eligible in-progress MP4, M4V and WebM files from resumable HTTP or a single-file torrent. Use the row menu or Details. Seeking waits for written ranges or verified pieces. Whole-file checksum jobs wait until verification finishes. Playback depends on system codecs.
- **… → Download recipes** stores reusable groups of up to 100 public HTTP(S) links with optional checksums and relative subfolders. Use stable links without credentials or temporary tokens. Rill accepts the query options `download=1` and `raw=1`. Optional ZIP extraction requires a matching SHA-256. It supports Stored and Deflate entries with limits of 10,000 entries, 4 GiB expanded and 200× expansion. Existing files are preserved. Deleting a recipe leaves its queued downloads in place.
- **… → Rill LAN** sends a single selected file to another running instance on the same private IPv4 subnet. Choose the address, start sharing and send the 30-minute invitation privately. The first device to pair has exclusive access. The recipient reviews the name, size and checksum before choosing a folder. This encrypted transfer is separate from the queue. Keep both apps open for pause and resume. Stop sharing to revoke access.

### Test the experiments locally

After the [build setup](#build-and-test), run these commands from the project root. Use `python3` if that's your Python launcher.

```sh
cargo build --locked --example driver
python -B tests/labs_soak.py
python -B tests/adaptive_benchmark.py --compare-labs --cases uniform tail slowdown primary mirror --repeats 4
```

The [combined tests](../tests/labs_soak.py) delay server responses, change speed limits, restart transfers and check the resulting bytes. The [benchmark](../tests/adaptive_benchmark.py) alternates default runs with predictive splitting, endgame racing, disk-aware buffering and protocol selection enabled. Each run starts with a fresh queue. It uses a synthetic 64 MiB file on local servers. These timings can't predict your internet speed or establish a win over another app.

For a smaller example, [the Fusion repair test](../tests/fusion_transfer.py) damages one 64 KiB block in a file of 448 KiB plus 23 bytes. It checks that the server receives just one request for that block, that the original remains unchanged and that the repaired file matches its SHA-256.

The [transfer trials guide](TRANSFER-TRIALS.md) covers the preview build, paired timing runs, interrupted queues, changing server latency and desktop checks.

## Transfer settings and recovery

- Servers with range support and a stable file version allow parallel requests and resume after a restart. A single stream may need to start over after a pause. During a temporary outage Rill waits and retries. If a signed redirect expires, Rill rechecks the original link. Reusing saved bytes requires the same source, destination origin and path, strong ETag and size.
- If a direct link expires, right-click the paused or failed partial transfer and choose **Refresh download link**. Paste a fresh link to the same file. Rill checks the file path, size, strong ETag, range support and samples of saved bytes. A mismatch leaves the partial download in place.
- To return to the original site, turn on **Remember source pages** in the browser popup before downloading. For eligible files, choose **Get a fresh link → Open source page** in Rill. Request the download again with takeover enabled, or paste a replacement link. Rill can automatically reconnect one unambiguous expired browser download when only its signing parameters changed. A manual pause stays in effect until you resume or explicitly refresh it.
- **Settings → General** starts with eight **Connections per site** and three **Active downloads**. Direct files share parallel range requests at the final server after redirects. A different server has its own allowance. Initial checks and single-stream downloads are separate. Lowering the setting lets current requests finish. Rill can reduce parallelism after a server asks it to slow down.
- On long uncapped transfers with at least four connections available, Rill compares the useful bytes received with fewer and more connections. It keeps fewer connections on a near tie and periodically tries more again. The number you choose remains the maximum. A manual change during a transfer takes priority.
- **Offline** means Windows reports no Internet access or Linux or macOS cannot find an IP route. Pending Internet jobs wait without spending retries. Local addresses can still run. Rill resumes the queue automatically when connectivity returns. A long server delay shows **Retry pending** and frees a slot for another file. Open Details for the retry time.
- Right-click a transfer and choose **Finish this first** to give it priority. Rill yields resumable transfers and lets non-resumable streams and media continue. **Restore queue** ends priority early. Manually paused jobs stay paused.
- Open the speed menu at the bottom for a permanent cap or **1 MB/s for 15 minutes**. The temporary limit clears on exit. Direct files and remote ZIP entries share the overall allowance. Each torrent has its own allowance. Each video helper reads its limit at startup.
- Use **Speed limit** in New download, or select unfinished downloads and right-click **Speed limit…**. Enter KB/s for each file, or **0** to clear the extra cap. For example, **512** limits each selected file to 512 KB/s. Direct files, ZIP entries and torrents take the change while running. A running video helper takes it on the next start. For a torrent the minimum nonzero cap is 16 KB/s. A file limit can only lower the overall allowance.
- **Download notifications** in Settings gives you a single count of completed and failed items once a batch has finished. A paused item keeps its batch open. The summary omits names and links. With Rill in the background, alerts follow the permissions and notification settings of your desktop.
- Use **Retry failed downloads** in the queue menu to restart failed jobs together. **Start** can queue a job for later. Rill must be running when the scheduled time arrives. With **Use the system tray** enabled, browser downloads start quietly and closing the window leaves active and scheduled work running. Double-click Rill or use **Show Rill** in the tray to see the queue. **Ctrl+Q** exits completely.
- **Keep the PC awake while downloading** is off by default. Turn it on to request that the computer stay awake while connecting, downloading or finishing a file. The display may still turn off. Rill releases the request when all work is paused, idle, waiting for a retry or scheduled.
- Removing an item clears its history and any owned partial data. Rill retries locked temporary files even after a restart. Pausing a stream that cannot resume releases unusable data. Finished files remain on disk. Name collisions receive a numbered suffix.

## Choose files inside a ZIP

Paste a single direct `.zip` link in **New download**. Choose **Download** for the whole archive or **Choose files** to inspect a ZIP or ZIP64 archive. Select up to 500 files per batch. In long lists, filter by name and use **All matches** to select the results. **Use whole ZIP** returns to the original download.

Rill can fetch the local header and data for a small selected file in one request. If the site rejects the larger request, Rill can retry the two parts separately. The same length and CRC checks still apply.

Each selected file gets its own queue entry. Rill fetches the required ranges, checks the extracted size and CRC-32, and saves the file without its internal folders. Duplicate names get numbered suffixes. Allow space for both compressed and extracted data.

Selection needs a single-volume archive and a server with byte ranges plus a strong ETag or stable Last-Modified date. Rill supports regular, unencrypted files stored directly or compressed with Deflate. It skips unsupported entries. The archive directory can contain up to 10,000 records and occupy up to 8 MiB. If the archive changes or the preview expires, choose the files again.

## Torrents and magnet links

- Choose **New download → Torrent file** or **Add torrent** on a downloaded `.torrent` row. For a multi-file torrent, all files start selected. Uncheck unwanted files, or choose **Clear** and pick the ones you want. The selection stays together as one job and preserves the torrent’s folder structure. Rill may temporarily fetch bytes from skipped files to verify shared pieces.
- Paste one magnet link or right-click it in a regular Chrome window and select **Download link with Rill**. Rill also recognizes a Base64-encoded v1 magnet when you paste it and shows the decoded link for review. Choose **Download** for the whole torrent or **Choose files** to request the file list from peers. This lookup can reveal your IP address before you start the transfer. Use **Cancel lookup** to stop waiting. Review the destination and upload setting before confirming.
- **Allow uploads for all active torrents** starts off. Turning it on lets peers request finished pieces during current and future downloads. Under **Settings → General**, set the **Upload cap per torrent**. The default is 256 KB/s per active torrent (256 KiB/s). Enter **0** for unlimited or **16** and above for a limit. A new cap takes effect while downloading. Switching uploads on or off reconnects peers and rechecks partial data. Rill stops sharing when the transfer ends.
- **Getting info** means Rill is waiting for a peer to supply the file list. It starts with the magnet’s trackers, or public DHT for a trackerless magnet. After 15 seconds or an early connection failure, **More trackers** means Rill is trying up to three extra endpoints from a built-in selection of [public trackers](https://github.com/ngosang/trackerslist). This also applies to **Choose files**. There must still be a reachable peer with the data.
- Automatic fallback is limited to trackerless magnets and links containing only recognized public tracker addresses. For a paused or failed magnet with an unknown tracker, use **⋯ → Retry with public trackers** only if you know it’s public. This permission applies to future retries of that magnet. For private downloads, use the original `.torrent` file. Known private torrents skip DHT and public fallback. Setting `RILL_TORRENT_NO_DHT=1` disables both DHT and automatic tracker expansion.
- Peers and trackers can see your IP address even with file uploads off. Magnet links can contain private tracker credentials. Only use links you trust and content you may download and share. Rill does not request router port forwarding.
- Click a torrent’s name to see the info hash, file count, connected peers and uploaded bytes. Pause, resume, scheduling and queue priority work as for direct files. When resuming, Rill checks saved pieces against the torrent hashes. The download speed setting applies separately to each torrent with a minimum nonzero limit of 16 KiB/s. The HTTP connections setting has no effect on torrent peers.
- Rill accepts BitTorrent v1 and the v1 portion of hybrid magnets. It downloads the whole selection into one file or a new folder and leaves existing files in place. Pure v2 links, symlinks, Windows-incompatible names, metadata over 8 MiB and bundles over 10,000 files are unsupported. Rill stores source metadata in your protected local queue while the transfer is pending.
- Rill skips padding entries when listing and saving files. If an Internet Archive magnet previously failed at 0 B with “A torrent filename is unsafe on Windows”, choose **Retry** in Rill 0.6.3 or later. If the error appeared in the file picker, reopen the `.torrent` file. Rill still checks the names of all files, including files you deselect.

## Browser handoff

The included extension supports direct files and, with optional media tools, public YouTube and X links. The separate Chrome Web Store build excludes YouTube. Use **Set up Chrome** for the bundled extension if the Store listing is unavailable. Enable just one copy to avoid duplicate handoffs.

The extension pauses an eligible file in Chrome while Rill checks the direct address. After the desktop saves the job, Chrome cancels its copy. A cancelled entry in Chrome is normal. If the browser cannot confirm the handoff, the extension tries to resume its copy. Check both queues before retrying. A site can change a URL or revoke access after handoff.

The toolbar popup shows combined progress and speed. In a regular browser window, choose **Downloads** to see up to 24 unfinished items from the running desktop app, with active transfers first. Use **Pause**, **Resume** or **Retry** on a row. **Refresh** updates the list. **Back** or closing the popup clears the detailed view. Choose **↗** to open Rill’s full queue, including scheduled and completed downloads.

In the popup, choose **All file sizes** or a minimum from 1 MB to 1 GB under **Take over downloads**. With a minimum set, Chrome keeps smaller downloads and files of unknown size. This does not affect manually submitted links.

Right-click the Rill toolbar icon and check **Keep next download in Chrome** to make a one-file exception for the next eligible download. Uncheck it to cancel. Switch off **Take over downloads** to leave all downloads in Chrome. Right-click individual links, images or videos to send them to Rill. Very short downloads, private windows, other extensions’ downloads and non-web addresses such as `blob:` normally stay in the browser. Links that depend on a sign-in, form submission, browser cookies, headers or a one-use token can fail. Use the original site in Chrome with takeover off for those.

## Video, playlists, audio and GIFs

If **Check qualities** reports a sign-in or bot check, the site requested verification from Rill's media tool. Your browser can still be signed in. Rill does not copy browser cookies. Retry later or use the site's own download option where available.

With **Download buttons** enabled, hover over a video or photo on X, or a YouTube video. Click **Download** to send it straight to the queue. For YouTube or X videos, the main button selects the best available quality. Click the arrow next to it for resolutions, GIF or audio. You can choose **All websites** to include direct public images and videos on other HTTP and HTTPS pages. Chrome asks before granting that wider access. Refresh tabs after enabling. Buttons skip small icons and embedded frames. Generic pages need a direct file address, so a player using a `blob:` stream may have no button.

If a reply is lost, the extension checks whether Rill saved the request. If you see **Try again**, check the queue first. Click the arrow and choose **Open in Rill** to use the optional `rill://` confirmation dialog.

Open an individual public YouTube video, Short, or X / Twitter post, then click the Rill extension. You can also paste a public page address into Rill. **Check qualities** lists available resolutions. **Best available** chooses a source automatically. Resolution choices set a maximum, and actual formats depend on the site. Requests that need separate audio and video are merged where available. MP4 is preferred. The details panel shows the selected source height when supplied.

### Choose videos from a playlist

Paste one public YouTube playlist link into the desktop **New download** dialog and click **Choose videos**. A watch link shared from a playlist defaults to that video alone. Rill checks the first 500 entries, skipping duplicates and known unavailable items. Select videos individually or filter a long list and choose **All matches**. One quality setting applies to the selection. Each video gets a separate queue entry that you can pause or retry independently.

### Trim a video or embed subtitles

In the desktop app, paste a single video or post link. Click **Check qualities**, choose **Best available** or a resolution, then open **Trim & subtitles**.

- Set **Start at**, **End at** or both. Use seconds, `mm:ss` or `hh:mm:ss`, with up to three decimal places. For example, `01:10.500` to `01:25.500` keeps 15 seconds. A blank start means the beginning. A blank end keeps the rest of the video.
- Under **Embed subtitles**, pick one available language. Tracks marked **Automatic** come from the site. Rill embeds the timed text in the MP4. If the chosen track is unavailable or the selected interval contains no cues, choose a different range or track.

Trimming downloads the full source first, then re-encodes the selected interval locally. Allow space for both files. The queue shows editing progress and Rill saves one finished MP4. These options apply to individual videos. To edit a playlist item, add its watch link separately.

### Other formats and playback

On Windows, drag a completed video, animated GIF or image by its **icon or filename** from the download list or left sidebar into a Discord chat or another app that accepts files. Rill offers one file at a time in its original format, including GIF, PNG, JPEG and WebP. It leaves the saved file in its folder. Press **Esc** to cancel a drag. In Discord, review the attachment before sending it.

Choose **Animated GIF** for a looping image. Clips up to 15 seconds use up to 720 pixels on the longest edge at 15 fps. Longer clips up to 45 seconds use 540 pixels at 12 fps. Clips up to two minutes use 420 pixels at 10 fps. Rill keeps smaller frames at their original size. **Audio only** produces M4A when audio exists.

Use **Play in Rill** on a finished MP4, WebM or supported audio file to play and seek locally. Playback depends on the codecs available to WebView2 on Windows, WebKitGTK on Linux or WebKit on macOS. Right-click a completed item and choose **Open file**. Review the app in the confirmation. For media registered to MPC-HC where Windows resolves to its packaged player, Rill offers MPC-HC directly. To pick another app use **Open with…**. If a launch takes unusually long, check for a pending Windows prompt before trying again.

Each post link saves one accessible video. Live broadcasts, protected media and videos requiring account access or verification are unsupported. Use content you have permission to save. Sites can change their formats or reject requests. The bundled tools do not import browser sessions.

On Windows, the first media request in each process checks the bundled executables and libraries against embedded SHA-256 checksums. If a check fails, restore the complete matching media folder from a verified backup or reinstall with the media option selected. The app keeps those files open and checks the folder contents again before each use. Normal file downloads and extension status checks skip this work.

## Data and removal

Rill stores settings, queue records and their backup in your user profile. Work files stay in a per-job `.rill-…` folder on the destination drive. Rill never opens a completed file automatically. Review downloads before opening them.

| System | Default data folder | Protection of saved job details and browser messages |
| --- | --- | --- |
| Windows | `%LOCALAPPDATA%\Rill` | Windows DPAPI for your account |
| Linux | `$XDG_DATA_HOME/Rill` or `~/.local/share/Rill` | AES-256-GCM with a local key |
| macOS | `~/Library/Application Support/Rill` | AES-256-GCM with a local key |

On Unix the per-profile `queue.key` file is readable and writable only by its owner. Keep it with the queue when backing up the profile. Losing it prevents recovery of encrypted records. Anyone who can read the key and queue together can read those records. Rill marks downloads with Windows’ internet zone or macOS quarantine where supported. On Linux it removes executable permissions on saved files.

Rill retries brief file locks. It shows a warning if it recovers the queue from the previous snapshot, repairs settings, or skips invalid rows. Older unencrypted queues are upgraded with pending transfers paused. If both queue copies are unreadable, Rill offers to keep the originals in a recovery subfolder and open a fresh queue. Choose **No** to exit without changes.

**Recovered Windows queues.** If your data folder contains `active-profile.txt`, the desktop app and browser bridge use the subfolder named there. Back up that subfolder and the selector together. The subfolder must be directly inside the data folder and contain `queue.json` or `queue.json.bak`. Rill stops if the selected queue is missing so you can restore it before making changes. An explicit `RILL_DATA_DIR` overrides the selector for that process.

The bridge accepts only the bundled extension ID and, in paired builds, the publisher’s verified Store ID. Rill starts no web server. The separate `rill://` handler is optional and opens a confirmation dialog. To disconnect, switch off both integrations in Rill and remove the extension from Chrome. To remove the app, exit Rill, then remove the application folder and its shortcuts. For a Debian installation use `sudo apt remove rill`. On macOS remove the app from Applications. Leave the data folder intact if you want to keep your queue.

## Build and test

### Linux and macOS builds

Use a native Rust toolchain, Python 3.11 or newer and Node.js 22 or newer. The [native build recipe](https://github.com/Rigsychu/Rill/blob/main/.github/workflows/native.yml) records the tested versions. On Ubuntu 24.04 install the following packages.

```sh
sudo apt install build-essential cmake pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev \
    libayatana-appindicator3-dev libxdo-dev libssl-dev libdbus-1-dev libwayland-dev \
    libxkbcommon-dev librsvg2-bin dbus-x11 desktop-file-utils dpkg-dev xvfb xauth openbox x11-utils unzip
```

On macOS install the Xcode Command Line Tools and either `librsvg` or the `resvg` command for the app icon. Use the native toolchain for the Mac architecture you want to distribute. Then run the following commands from the repository root.

```sh
npm ci --ignore-scripts
cargo build --locked --bins --example driver
cargo test --locked --all-targets
node --test tests/*.cjs
python3 tests/native_desktop.py
python3 tests/native_bridge.py
RILL_TORRENT_NO_DHT=1 python3 tests/native_transfers.py
python3 scripts/package_unix.py
python3 tests/native_package.py --desktop
```

The desktop tests require a graphical session. On a headless Linux machine, use the native build recipe to start Xvfb and Openbox for window sizing tests. The browser-host and packaged app tests can use `dbus-run-session -- xvfb-run -a` as a prefix. The installer and matching ZIP appear in `dist`. The `--desktop` option runs a download through the packaged bridge and app. Package tests also verify the executable permissions, bridge registration, updater extraction, rollback and replacement in temporary folders. Run `python3 tests/media.py` with media tools installed for generated local clips.

### Windows builds

Use Windows x64, Rust stable with the MSVC toolchain, Visual Studio C++ Build Tools, the Windows SDK, WebView2, Python 3.11+ and Node.js 22+ with npm for packaging and tests. Run in a developer PowerShell from the source folder.

```powershell
cargo build --locked --bins --example driver
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all -- --check
npm.cmd ci --ignore-scripts
node --test tests/*.cjs
python -B tests/fixture.py --self-test
python -B tests/test_queue.py
python -B tests/connectivity.py
python -B tests/file_limits.py
python -B tests/host_budget.py
python -B tests/test_recovery.py
python -B tests/adaptive_transfers.py
python -B tests/http_labs.py
python -B tests/fusion_transfer.py
python -B tests/mirrors_recovery.py
python -B tests/zip_selection.py
python -B tests/torrent_fixture.py --self-test
python -B tests/torrent_transfer.py
python -B tests/torrent_selection.py
python -B tests/benchmark.py
python -B tests/adaptive_benchmark.py
```

The torrent tests use generated files, a local tracker and loopback peers with public discovery disabled. They exercise metadata exchange, file selection, shared pieces, resume, upload consent and rate changes.

The benchmarks use loopback servers to exercise different connection counts, speed caps, pause and resume, slow ranges and mirror selection. Timings describe these local test conditions.

```powershell
python -B scripts/fetch_media.py
python -B scripts/fetch_media.py --verify
python -B tests/media.py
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

The release script builds optimized Rust executables, remaps local source paths and shortens local identifiers in the embedded desktop scripts. The Store build removes the YouTube integration at packaging time. Extension scripts and the editable project stay readable. The ZIPs omit debug symbols, source maps, build caches and Node dependencies. These steps reduce exposed build details. They cannot make a binary impossible to reverse engineer. A normal debug build needs no npm installation.

The desktop smoke test uses an isolated Windows desktop and a temporary queue. It checks both a foreground launch and a tray-only capture, then verifies a second launch opens the running app. It checks the optional sleep request if Windows allows reading the power report.

Media tests use generated local playlists, HLS streams and captions to check format selection, trimming, subtitle timing and single-file output. To package Core, the extension and source without the full installer, skip the media steps and use `python -B scripts/package.py --core-only`. Packages go into `dist`. The source archive excludes the build toolchain, dependencies, binaries and user data.

The installer builder uses Windows’ .NET Framework 4.x compiler. The `--web` build embeds Core and offers the optional download from upstream. It produces `dist/Rill-Setup-Web.exe`, named `Rill-Setup.exe` on GitHub. Run `python -B tests/setup_web.py --online` to check the pinned downloads. The default builder produces a local offline installer containing the media binaries. Keep it separate from public release assets. Both builds support `--verify` and refuse to replace an existing installation. Release builds are unsigned. Compare the public download with `SHA256SUMS.txt` from the same release.

For a Web Store draft upload, use **Rill-Chrome-Web-Store.zip**. See `scripts/store/README.md` in the source package for the publishing checklist, pairing step and privacy page. The Store ZIP alone cannot connect to an unpaired desktop build.

The portable app accepts a single HTTP(S) link, magnet link or local `.torrent` file on the command line. `Rill.exe --enable-browser` and `Rill.exe --disable-browser` manage the current user's bridge registration. The extension and Windows executable must be from matching builds. Re-enable the bridge if you move the app and reload the unpacked extension if its folder changes.

After packaging, `.\scripts\install.ps1` installs a fresh per-user copy in `%LOCALAPPDATA%\Programs\Rill`. It checks the ZIP, registers the bridge and creates **Rill** and **Set up Rill for Chrome** in Start. The latter runs `Rill.exe --setup-chrome` and works while an earlier copy is downloading. Run with `-WhatIf` to preview the destination, `-Core` to install Core, or `-NoBridge` or `-NoShortcut` to skip those steps. Existing installations stay untouched. If only an identical extension folder is already staged there, `-UseStagedExtension` checks each file against the ZIP and keeps the folder in place.

### Update checks

After packaging, run the offline check against the Core ZIP. This exercises unpacking, rollback after a file lock or launch failure, and a successful replacement in a disposable directory.

```powershell
$env:RILL_TEST_CORE = (Resolve-Path .\dist\Rill-Core-Windows-x64.zip).Path
cargo test --locked --lib local_release_matches_updater -- --ignored
```

To verify the actual public GitHub package the same way, run `cargo test --locked --lib github_release_matches -- --ignored`. Both tests leave the installed copy alone. Publish a stable `vX.Y.Z` tag with the Core ZIP and `SHA256SUMS.txt` containing its SHA-256, two spaces and the exact filename. The updater expects the file list in `assets/core-files.txt` and a matching extension version. Keep this layout compatible with older updaters.

### Optional interface tests

The end-to-end tests use Python Playwright and Chromium for Testing. They require a debug build, an interactive Windows session, and a test account with no existing Rill bridge for the Chromium checks. The desktop driver uses an isolated data directory and a debug-only loopback WebView2 test port. Chromium tests use disposable browser profiles, temporarily register this build's bridge for the test account, and unregister it when done.

```powershell
python -m pip install playwright
python -m playwright install chromium
python -B tests/desktop_flows.py
python -B tests/desktop_labs.py
python -B tests/desktop_instant.py
python -B tests/desktop_recipes.py
python -B tests/desktop_lan.py
python -B tests/desktop_overview.py
python -B tests/desktop_updates.py
python -B tests/desktop_add.py
python -B tests/desktop_batch.py
python -B tests/desktop_preflight.py
python -B tests/desktop_controls.py
python -B tests/bridge_review.py
python -B tests/chromium_selection.py
python -B tests/desktop_selection.py
python -B tests/desktop_mini.py
python -B tests/desktop_stats.py
python -B tests/routing.py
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
