# Rill releases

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
