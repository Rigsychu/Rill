<p align="center">
  <img src="extension/icon128.png" width="76" alt="">
</p>

<h1 align="center">Rill</h1>

<p align="center">
  <strong>Download anything, anywhere at <img src="docs/images/maximum.svg" alt="maximum" width="74" height="14"> speed</strong><br>
  A powerful, modern download accelerator and organizer for <a href="https://github.com/Rigsychu/Rill">Windows</a>
</p>

<p align="center">
  <strong><a href="https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Setup.exe">Download for Windows x64</a></strong>
  &nbsp; · &nbsp;
  <a href="https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Core-Windows-x64.zip">Portable ZIP</a>
  &nbsp; · &nbsp;
  <a href="#connect-your-browser">Browser setup</a>
  &nbsp; · &nbsp;
  <a href="https://github.com/Rigsychu/Rill/releases/latest">Release notes &amp; checksums</a>
</p>

![Rill 0.6.1 in Obsidian with Outline icons, a speed graph and the selected file’s eight connections](docs/images/queue.png)

**New in [Rill 0.6.3](CHANGELOG.md)** · Internet Archive torrents with padding files now open correctly. If a magnet failed at 0 B with “A torrent filename is unsafe on Windows”, choose **Retry** after updating. Direct downloads also get adaptive connections, automatic mirror discovery and steadier speed estimates.

On Rill 0.6.1 or later, choose **Check for updates** in the left sidebar. Pause or finish active and queued downloads, then choose **Update and restart**. Read earlier changes offline in **More actions → Changelog**.

Highlight links in Chrome, review them in Rill and [start five together](docs/GUIDE.md#start-five-downloads-together). Click a file to compare its speed with the total and see each connection. New installations use Obsidian and Outline icons.

Rill shares connections across files from the same server, waits out network outages and helps [refresh expired links](docs/GUIDE.md#transfer-settings-and-recovery). You can set a speed limit per file and get one completion summary for a batch. [See what changed](CHANGELOG.md).

## Get started

1. **[Run the Windows installer](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Setup.exe).** Select **Add YouTube and X media tools** if you want video quality choices, audio extraction or GIFs. This downloads about 150 MB from the upstream projects on GitHub and verifies the files. This option gives you the full edition. Core installs offline.
2. Choose **Install and open Rill**. Press <kbd>Ctrl</kbd> + <kbd>N</kbd> to add a link or a torrent. Paste a batch with <kbd>Ctrl</kbd> + <kbd>V</kbd> or import a text file with <kbd>Ctrl</kbd> + <kbd>O</kbd>.
3. Want browser downloads to go straight to Rill? [Connect the included extension](#connect-your-browser).

Rill needs Windows x64 and the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). The installer is unsigned and intended for a fresh install. It leaves an existing installation alone. The [portable Core ZIP](https://github.com/Rigsychu/Rill/releases/latest/download/Rill-Core-Windows-x64.zip) includes the extension, direct file downloads, torrents and magnets. Extract the whole folder before running `Rill.exe`. If you already use Rill, follow the [update instructions](docs/GUIDE.md#updating-rill).

## Connect your browser

The Windows packages include the full extension. Load it once in Chrome, Edge or Helium. The separate Chrome Web Store edition is awaiting publication and excludes YouTube. Use one copy at a time.

1. In Rill, open **Browser extension** and choose **Set up Chrome** (also for Helium) or **Set up Edge instead**. Rill copies the extensions page address and selects the right folder in Explorer.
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

**Already connected?** After updating the files, choose **Apply update** in the extension popup or **Reload** on the extensions page, then refresh open media tabs. See the [extension guide](extension/README.md) for permissions and troubleshooting.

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

Rill starts with eight parallel range requests shared by files on the same site and three simultaneous files. Parallel transfers and resume depend on the server’s range support and file version. The queue waits through Windows-reported outages and resumes when connectivity returns. Each batch has one completion summary.

## Videos and playlists

With the optional media tools, paste a public YouTube playlist in **New download** and select **Choose videos**. Rill checks up to 500 entries. Each selected video gets its own place in the queue.

For one supported YouTube video or X post, click **Check qualities → Trim & subtitles** to keep a clip or embed an available subtitle track. Trimming downloads the full source first and encodes the selected interval locally. See the [media guide](docs/GUIDE.md#video-playlists-audio-and-gifs) for formats and limits.

## Download history

Open **More actions → Download statistics** to see completed files by day over the last 7, 30 or 90 days. Switch between file count and total size, then use the arrow keys to explore the chart. These figures come from entries still in your queue and exclude repeat traffic from retries.

![Download statistics in Harbor with daily totals and a breakdown by status, type and source](docs/images/statistics.png)

## Make it yours

Open **Settings → Appearance**. New installations start with Obsidian and **Outline** file icons. Switch to **Matte** or **Violet** without changing your theme. Pick from ten themes, match Windows or change fourteen colors in **Palette Studio**. Save your changes and switch back to your browser. The toolbar icon, popup, progress and on-page controls follow the desktop theme.

![Rill’s Appearance settings in Paper, with Outline, Matte and Violet icon previews above the theme swatches](docs/images/appearance.png)

## Privacy and limits

- The extension talks to the local Rill app through native messaging. It sends the addresses needed for a handoff. It does not import browser cookies or authorization headers. Links that rely on a signed-in session can fail.
- Media tools support public videos, YouTube playlists and X posts. Available resolutions depend on the source. Protected media, live broadcasts and sign-in-only content are unsupported. Only download and share material you have permission to use.
- Torrent peers and trackers can see your IP address even with uploads disabled. Rill supports BitTorrent v1 and hybrid magnets with a v1 hash.
- Queue history and settings stay in your Windows profile. The screenshots above use sample files. Read the [extension privacy details](docs/PRIVACY.md) and the [desktop guide](docs/GUIDE.md#data-and-removal).

## Build from source

On Windows x64, install Rust stable with the MSVC toolchain, Visual Studio C++ Build Tools, Windows SDK and WebView2. From a developer PowerShell in the project directory, run

```powershell
cargo build --locked --bins
.\target\debug\Rill.exe
```

The [build and test guide](docs/GUIDE.md#build-and-test) covers local fixtures, the browser bridge, packaging and optional media helpers. See the [changelog](CHANGELOG.md) for release highlights.

## Acknowledgments

Thanks to [anefzaoui](https://github.com/anefzaoui) for [Mister Download Manager](https://github.com/anefzaoui/misterdownloadmanager). Its approach to mirrors, file selection and queue controls inspired features in Rill 0.5.0. Rill implements them independently in its Rust engine and Windows interface.

## License

Rill is licensed under [Apache 2.0](LICENSE). Dependencies and [optional media tools](media-notices/README.md) retain their own licenses. Binary packages include third-party notices.
