<p align="center">
  <img src="extension/icon128.png" width="76" alt="">
</p>

<h1 align="center">Rill</h1>

<p align="center">
  <strong>Download anything, anywhere at <img src="docs/images/maximum.svg" alt="maximum" width="74" height="14"> speed</strong><br>
  A powerful, modern download accelerator and organizer for <a href="https://github.com/Rigsychu/Rill">Windows</a>, Linux and macOS
</p>

<p align="center">
  <strong><a href="https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Setup.exe">Download for Windows x64</a></strong>
  &nbsp; · &nbsp;
  <strong><a href="https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Linux-x64.deb">Linux x64</a></strong>
  &nbsp; · &nbsp;
  <strong><a href="https://github.com/Rigsychu/Rill/releases/latest/download/Rill-macOS-arm64.dmg">Mac (Apple silicon)</a></strong>
  &nbsp; · &nbsp;
  <strong><a href="https://github.com/Rigsychu/Rill/releases/latest/download/Rill-macOS-x64.dmg">Mac (Intel)</a></strong><br>
  <a href="#what-sets-rill-apart">What sets Rill apart</a>
  &nbsp; · &nbsp;
  <a href="#get-started">Portable builds</a>
  &nbsp; · &nbsp;
  <a href="#connect-your-browser">Browser setup</a>
  &nbsp; · &nbsp;
  <a href="https://github.com/Rigsychu/Rill/releases/latest">Release notes &amp; checksums</a>
</p>

> **[Try Rill Labs for Windows x64](https://raw.githubusercontent.com/Rigsychu/Rill/36b8797803c3b4b743889ef86a75a2935084b74d/Rill-Labs-Windows-x64.zip)** · [Test results](docs/TRANSFER-TRIALS.md) · [SHA-256](https://github.com/Rigsychu/Rill/blob/36b8797803c3b4b743889ef86a75a2935084b74d/Rill-Labs-Windows-x64.zip.sha256)
>
> Extract the ZIP and run **Rill Labs.exe** to try Adaptive transfers with a separate queue. Open **Results.html** to compare the local tests. The preview requires WebView2. Use the stable installer above for browser integration, media tools and in-app updates.

![Rill 0.6.1 in Obsidian with Outline icons, a speed graph and the selected file’s eight connections](docs/images/queue.png)

**New in [Rill 0.7.2](CHANGELOG.md)** · Paste Base64-encoded magnets directly, try extra trackers for stalled public magnets and choose a Gaming mode preset to keep other apps responsive.

Already using Rill on Windows? In 0.6.1 or later, choose **Check for updates** in the left sidebar. Pause or finish active and queued downloads, then choose **Update and restart**. Read earlier changes offline in **More actions → Changelog**.

## What sets Rill apart

[![Rill Labs. Fusion reuses intact blocks and downloads only the gaps. Finish by shows the speed you need. Instant Play lets you seek ahead while downloading.](docs/images/rill-labs.png)](docs/GUIDE.md#how-rill-compares)

**In our [repair test](tests/fusion_transfer.py), Rill downloaded just one 64 KiB block** to fix a damaged file. It reused all seven intact blocks, verified the new copy and left the original untouched.

The features pictured above and listed below are in **Rill 0.7.2**. Network experiments are off by default. If you're using **0.7.0**, you can already [refresh an expired link](docs/GUIDE.md#transfer-settings-and-recovery) without losing compatible partial data and [start five downloads together](docs/GUIDE.md#start-five-downloads-together) with a shared connection budget per server.

| When you want to… | Try this in Rill |
| --- | --- |
| **Repair a damaged copy** | [Fusion](docs/GUIDE.md#repair-or-update-a-file) finds reusable blocks in an older file, even if they've moved. Supply a trusted `.rillmap` and a direct link. Rill can combine local blocks, mirrors and a matching torrent, then verify a new copy while keeping the original. |
| **Have a file ready by morning** | Set **Finish by**. Rill adjusts the pace as bytes arrive. [Download Doctor](docs/GUIDE.md#read-a-live-transfer) shows the average speed you still need and warns when you're falling behind. Your speed limits stay in force. |
| **See whether more connections help** | [Shadow scheduler](docs/GUIDE.md#read-a-live-transfer) compares measurements from the transfer already in progress. **Adaptive memory** can remember the useful count for that site for up to a week. |
| **Keep a game responsive** | [Gaming mode](docs/GUIDE.md#rill-labs) backs off when HTTP responses slow down. You can watch the observed delay and resulting speed cap in Download Doctor. |
| **Use a second network sparingly** | [Choose two connections](docs/GUIDE.md#rill-labs) and budget how many MiB Rill can explicitly request on the second one per session. This allowance doesn't cover all traffic on the device. |
| **Jump ahead while a video downloads** | [Instant Play](docs/GUIDE.md#play-repeat-or-share) prioritizes the bytes at your new playback position on eligible HTTP videos and single-file torrents. Playback resumes when those bytes arrive. |

[See how Rill compares with IDM, Free Download Manager and aria2](docs/GUIDE.md#how-rill-compares) · [Try the transfer tests](docs/GUIDE.md#test-the-experiments-locally)

## Get started

| Platform | Install | Portable or app archive |
| --- | --- | --- |
| Windows x64 | [Run setup](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Setup.exe) | [Windows ZIP](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Core-Windows-x64.zip) |
| Linux x64 · Ubuntu 24.04 | [Debian package](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Linux-x64.deb) | [Linux ZIP](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Core-Linux-x64.zip) |
| macOS 13+ · Apple silicon | [Disk image](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-macOS-arm64.dmg) | [Mac arm64 ZIP](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Core-macOS-arm64.zip) |
| macOS 13+ · Intel | [Disk image](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-macOS-x64.dmg) | [Mac x64 ZIP](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Core-macOS-x64.zip) |

- **Windows** needs [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/). The unsigned installer leaves existing installations alone. Core installs offline. Choose **Add YouTube and X media tools** to download and verify about 150 MB of optional tools.
- **Linux** users can install the downloaded package with `sudo apt install ./Rill-Linux-x64.deb`. The portable ZIP needs GTK 3 and WebKitGTK 4.1. See the [installation guide](docs/GUIDE.md#installation) for dependencies.
- **Mac** users can drag Rill into Applications. The Mac builds are ad hoc signed and have no Apple notarization. macOS may block first launch. See [Apple’s guidance](https://support.apple.com/en-us/102445) and check the [published SHA-256 hashes](https://github.com/Rigsychu/Rill/releases/latest/download/SHA256SUMS.txt).
- **Optional media tools on Linux and Mac** come from your local installation of yt-dlp, FFmpeg and Deno. [See setup details](docs/GUIDE.md#optional-media-tools-on-linux-and-macos).

Open Rill and choose **New download** to add a link or torrent. Paste multiple links with **Ctrl+V** or import a text file with **Ctrl+O**. Use **⌘** in place of **Ctrl** on a Mac. To hand browser downloads straight to Rill, [connect the included extension](#connect-your-browser).

## Connect your browser

Every package includes the full extension. Load it once in Chrome, Edge or Helium from its permanent location. On a Mac, move Rill into Applications first. The separate Chrome Web Store edition excludes YouTube. Use one copy at a time.

1. In Rill, open **Browser extension** and choose **Set up Chrome** (also for Helium) or **Set up Edge instead**. Rill copies the extensions page address and shows the extension folder in your file manager.
2. Paste the address into your browser and press **Enter**. Turn on **Developer mode**, then drag the selected folder onto the page. You can also choose **Load unpacked** and select the same folder.
3. Pin Rill and open the toolbar popup. Look for **Connected**. Enable **Download buttons**, choose **YouTube and X** or **All websites**, then refresh the tabs you want to use.

<table>
  <tr>
    <td width="35%" align="center" valign="top">
      <img src="docs/images/extension.png" alt="Rill toolbar popup in Vice showing queue speed, media quality and handoff settings" width="330">
    </td>
    <td width="65%" valign="top">
      <img src="docs/images/download-button.png" alt="The on-page Download menu with video, GIF, audio and resolution options" width="620">
      <p><strong>Hover to download.</strong> Click <strong>Download</strong> for the best available video or open the arrow to check qualities, save audio or make a GIF. On other sites, the button works with directly linked images and videos.</p>
      <p><strong>Keep small files in Chrome.</strong> Set a minimum file size in the popup. For a one-time exception, right-click the toolbar icon and choose <strong>Keep next download in Chrome</strong>.</p>
    </td>
  </tr>
</table>

<table>
  <tr>
    <td width="45%" valign="top">
      <img src="docs/images/browser-queue.png" alt="Downloads view in the toolbar with Pause and Resume controls" width="368">
    </td>
    <td valign="top">
      <h3>Keep your tab open</h3>
      <p>Click <strong>Downloads</strong> in the toolbar popup to pause, resume or retry individual transfers. The list shows up to 24 unfinished items in a regular browser window.</p>
      <p>On the desktop, press <kbd>Ctrl</kbd> + <kbd>M</kbd> for a small always-on-top window. Switch files with the arrows or click a name to jump to the full queue.</p>
      <img src="docs/images/mini.png" alt="A single transfer in Rill’s always-on-top mini window" width="376">
    </td>
  </tr>
</table>

**Why does Chrome show “Cancelled”?** Rill pauses an eligible browser transfer, checks the link and saves the job. Once Rill confirms, the extension cancels Chrome’s copy. If confirmation fails, it tries to resume in the browser. Check both queues before retrying.

**Already connected?** The bundled extension picks up desktop updates when you return to the browser and the extension is idle. Older copies may need **Apply update** or **Reload** once. Refresh open media tabs to reconnect their buttons. See the [extension guide](extension/README.md) for details.

## Manage a busy queue

| When you want to… | In Rill |
| --- | --- |
| Start five files together | Paste five links or choose **Add rows**. Set **At once** to **5** for this batch. |
| Pick files from a webpage | Highlight links and right-click **Send selected links to Rill**. Filter, rename and check the selected files before starting. |
| Download from several servers | In **New download → Mirrors & SHA-256**, enter up to four alternate links to the same file. Add the publisher’s hash when available. |
| Rescue an expired link | Right-click a paused or failed partial file and choose **Refresh download link**. If you opted to remember source pages, **Get a fresh link** takes you back to the site. |
| Save just a few files | Use **Choose files** for a compatible remote ZIP or magnet, or open a local torrent file and select what you need. |
| Sort downloads automatically | Add a rule under **Settings → Folders** for a website, a file type or both. The first matching rule wins. |
| Finish one file sooner | Right-click it and choose **Finish this first**. Rill gives it priority over other resumable transfers. |
| See what’s slowing down | Click a row to inspect its connections. Point at the graph or use its arrow keys to check the last minute. Double-click a row for full details. |
| Leave bandwidth for a call | Right-click files to set individual caps or pick **1 MB/s for 15 minutes** in the overall speed menu. |
| Check a file before opening it | Add the publisher’s SHA-256 when starting a direct download. Rill checks it before saving the final file. |
| Follow downloads in the background | Each active file gets a tray percentage and a color matching the dot on its file icon. Click it to find that row. |
| Download a torrent | Paste a v1 magnet or select a `.torrent` file. Uploads are off by default. Enabling them applies to all active torrents, with a per-torrent rate limit. Sharing stops when the download finishes. |

Rill starts with eight parallel range requests shared by files on the same site and three simultaneous files. Parallel transfers and resume depend on the server’s range support and file version. The queue waits through network outages detected by your system and resumes when connectivity returns. Each batch has one completion summary.

In Rill 0.7.2, open **… → [Download recipes](docs/GUIDE.md#play-repeat-or-share)** to save a recurring list with checksums, folders and optional verified ZIP extraction. To send a file directly to a nearby computer, choose **… → [Rill LAN](docs/GUIDE.md#play-repeat-or-share)** and share a private, 30-minute invitation.

## Videos and playlists

With the optional media tools, paste a public YouTube playlist in **New download** and select **Choose videos**. Rill checks up to 500 entries. Each selected video gets its own place in the queue.

For one supported YouTube video or X post, click **Check qualities → Trim & subtitles** to keep a clip or embed an available subtitle track. Trimming downloads the full source first and encodes the selected interval locally. See the [media guide](docs/GUIDE.md#video-playlists-audio-and-gifs) for formats and limits.

## Download history

Open **More actions → Download statistics** to see completed files by day over the last 7, 30 or 90 days. Switch between file count and total size, then use the arrow keys to explore the chart. These figures come from entries still in your queue and exclude repeat traffic from retries.

![Download statistics in Harbor with daily totals and a breakdown by status, type and source](docs/images/statistics.png)

## Make it yours

Open **Settings → Appearance**. New installations start with Obsidian and **Outline** file icons. Switch to **Matte** or **Violet** without changing your theme. Pick from ten themes, match your system or change fourteen colors in **Palette Studio**. Save your changes and switch back to your browser. The toolbar icon, popup, progress and on-page controls follow the desktop theme.

![Rill’s Appearance settings in Paper, with Outline, Matte and Violet icon previews above the theme swatches](docs/images/appearance.png)

## Privacy and limits

- The extension talks to the local Rill app through native messaging. It sends the addresses needed for a handoff. It does not import browser cookies or authorization headers. Links that rely on a signed-in session can fail.
- Media tools support public videos, YouTube playlists and X posts. Available resolutions depend on the source. Protected media, live broadcasts and sign-in-only content are unsupported. Only download and share material you have permission to use.
- A site may ask Rill for verification even when the same video plays in your signed-in browser. Rill makes its own request without your browser session.
- Torrent peers and trackers can see your IP address even with uploads disabled. Rill supports BitTorrent v1 and hybrid magnets with a v1 hash.
- Queue history and settings stay in your local profile. The screenshots above use sample files. Read the [extension privacy details](docs/PRIVACY.md) and the [desktop guide](docs/GUIDE.md#data-and-removal).

## Build from source

On Windows x64, install Rust stable with the MSVC toolchain, Visual Studio C++ Build Tools, Windows SDK and WebView2. From a developer PowerShell in the project directory, run

```powershell
cargo build --locked --bins
.\target\debug\Rill.exe
```

On Linux and macOS, follow the [native build steps](docs/GUIDE.md#linux-and-macos-builds) to install the platform dependencies and package Rill.

The [build and test guide](docs/GUIDE.md#build-and-test) covers local fixtures, the browser bridge, packaging and optional media helpers. See the [changelog](CHANGELOG.md) for release highlights.

## Acknowledgments

Thanks to [anefzaoui](https://github.com/anefzaoui) for [Mister Download Manager](https://github.com/anefzaoui/misterdownloadmanager). Its approach to mirrors, file selection and queue controls inspired features in Rill 0.5.0. Rill implements them independently in its Rust engine and Windows interface.

## License

Rill is licensed under [Apache 2.0](LICENSE). Dependencies and [optional media tools](media-notices/README.md) retain their own licenses. Binary packages include third-party notices.
