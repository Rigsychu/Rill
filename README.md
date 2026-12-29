<p align="center">
  <img src="extension/icon128.png" width="76" alt="">
</p>

<h1 align="center">Rill</h1>

<p align="center">
  <strong>Download anything, anywhere at <img src="docs/images/maximum.svg" alt="maximum" width="74" height="14"> speed</strong><br>
  A powerful, modern download accelerator and organizer for <a href="https://github.com/Mikethe3rd/Rill">Windows</a>
</p>

<p align="center">
  <strong><a href="https://github.com/Mikethe3rd/Rill/releases/latest/download/Rill-Setup.exe">Download for Windows x64</a></strong>
  &nbsp; · &nbsp;
  <a href="https://github.com/Mikethe3rd/Rill/releases/latest/download/Rill-Core-Windows-x64.zip">Portable ZIP</a>
  &nbsp; · &nbsp;
  <a href="#connect-your-browser">Browser setup</a>
  &nbsp; · &nbsp;
  <a href="https://github.com/Mikethe3rd/Rill/releases/latest">Release notes &amp; checksums</a>
</p>

![The Rill queue in Ocean, showing active, paused and completed downloads with a live speed graph](docs/images/queue.png)

## Get started

1. **[Run the Windows installer](https://github.com/Mikethe3rd/Rill/releases/latest/download/Rill-Setup.exe).** Select **Add YouTube and X media tools** if you want video quality choices, audio extraction or GIFs. This downloads about 150 MB from the upstream projects on GitHub and verifies the files. This option gives you the full edition. Core installs offline.
2. Choose **Install and open Rill**. Press <kbd>Ctrl</kbd> + <kbd>N</kbd> to add a link or a torrent. Paste a batch with <kbd>Ctrl</kbd> + <kbd>V</kbd> or import a text file with <kbd>Ctrl</kbd> + <kbd>O</kbd>.
3. Want browser downloads to go straight to Rill? [Connect the included extension](#connect-your-browser).

Rill needs Windows x64 and the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). The installer is unsigned and intended for a fresh install. It leaves an existing installation alone. The [portable Core ZIP](https://github.com/Mikethe3rd/Rill/releases/latest/download/Rill-Core-Windows-x64.zip) includes the extension, direct file downloads, torrents and magnets. Extract the whole folder before running `Rill.exe`.

## Connect your browser

The extension comes with Rill. Load it once in Chrome, Edge or Helium.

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

**Why does Chrome show “Cancelled”?** Rill pauses an eligible browser transfer, checks the link and saves the job. Once Rill confirms, the extension cancels Chrome’s copy. If confirmation fails, it tries to resume in the browser. Check both queues before retrying.

**Already connected?** After updating the files, choose **Apply update** in the extension popup or **Reload** on the extensions page, then refresh open media tabs. See the [extension guide](extension/README.md) for permissions and troubleshooting.

## Manage a busy queue

| When you want to… | In Rill |
| --- | --- |
| Finish one file sooner | Right-click it and choose **Finish this first**. Rill gives it priority over other resumable transfers. |
| See what’s slowing down | Click the filename to inspect individual ranges. Point at the speed graph to check the last minute. |
| Leave bandwidth for a call | Set a speed cap or pick **1 MB/s for 15 minutes**. |
| Check a file before opening it | Add the publisher’s SHA-256 when starting a direct download. Rill checks it before saving the final file. |
| Follow downloads in the background | Each active file gets a tray percentage and a color matching the corner of its file icon. Click it to find that row. |
| Download a torrent | Paste a v1 magnet or select a `.torrent` file. Uploading starts off. You can enable it and cap it per torrent. Sharing stops when the download finishes. |

Rill starts with eight connections per file and three simultaneous files. Parallel transfers and resume depend on the server’s range support and file version. Extra connections cannot overcome every server or network limit.

## Make it yours

Open **Settings → Appearance**. Pick from ten themes, match Windows or change fourteen colors in **Palette Studio**. Save your changes and switch back to your browser. The toolbar icon, popup, progress and on-page controls follow the desktop theme.

![Rill’s Appearance settings in Paper, with theme swatches and Palette Studio](docs/images/appearance.png)

## Privacy and limits

- The extension talks to the local Rill app through native messaging. It sends the addresses needed for a handoff. It does not import browser cookies or authorization headers. Links that rely on a signed-in session can fail.
- Media tools support individual public videos and posts. Available resolutions depend on the source. Protected media, live broadcasts and sign-in-only content are unsupported. Only download and share material you have permission to use.
- Torrent peers and trackers can see your IP address even with uploads disabled. Rill supports BitTorrent v1 and hybrid magnets with a v1 hash.
- Queue history and settings stay in your Windows profile. The screenshots above use sample files. Read the [extension privacy details](scripts/store/privacy.html) and the [desktop guide](docs/GUIDE.md#data-and-removal).

## Build from source

On Windows x64, install Rust stable with the MSVC toolchain, Visual Studio C++ Build Tools, Windows SDK and WebView2. From a developer PowerShell in the project directory, run

```powershell
cargo build --locked --bins
.\target\debug\Rill.exe
```

The [build and test guide](docs/GUIDE.md#build-and-test) covers local fixtures, the browser bridge, packaging and optional media helpers. See the [changelog](CHANGELOG.md) for release highlights.

## License

Rill is licensed under [Apache 2.0](LICENSE). Dependencies and [optional media tools](media-notices/README.md) retain their own licenses. Binary packages include third-party notices.
