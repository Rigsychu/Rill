# Rill releases

## [0.4.2](https://github.com/Mikethe3rd/Rill/releases/tag/v0.4.2)

This release includes the Windows x64 desktop app, its Chromium extension and a portable Core ZIP.

### Browser and desktop

- Saved themes now carry through to the extension toolbar icon, popup, progress bars and on-page Download controls. Switch back to the browser or open the popup to pick up a saved change.
- Rill can offer MPC-HC for video and audio files when Windows returns its packaged player and the file type is registered with MPC-HC. The confirmation identifies the choice and a delayed launch leaves **Open with…** available.
- The queue supports parallel HTTP transfers, pause and resume where available, priority, scheduling, checksums, and BitTorrent v1 downloads with optional uploads.

### Installing

- **Rill-Setup.exe** installs Core and can download verified media tools from their upstream projects. Select the optional box during setup to enable YouTube and X quality selection, audio and GIFs.
- **Rill-Core-Windows-x64.zip** includes the extension and works without the media tools. Extract the whole directory before starting Rill.
- To update an already-loaded extension after replacing its files, use **Apply update** in the popup or **Reload** on the extensions page, then refresh media tabs.

See the [setup guide](README.md#get-started) and [release checksums](https://github.com/Mikethe3rd/Rill/releases/download/v0.4.2/SHA256SUMS.txt).
