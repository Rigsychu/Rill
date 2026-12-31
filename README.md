# Rill Labs for Windows

**[Download the Windows x64 preview](https://raw.githubusercontent.com/Rigsychu/Rill/refs/heads/labs/windows-x64/Rill-Labs-Windows-x64.zip)** · [SHA-256](Rill-Labs-Windows-x64.zip.sha256) · [Preview source](https://github.com/Rigsychu/Rill/tree/56c1f791f11e8c3ef53167dc688aef18ea98fda0) · [Test results](https://github.com/Rigsychu/Rill/blob/56c1f791f11e8c3ef53167dc688aef18ea98fda0/docs/TRANSFER-TRIALS.md)

Extract the ZIP and run **Rill Labs.exe**. This unsigned preview requires WebView2. It keeps its own settings and queue and saves new files in **Downloads → Rill Labs**. Your installed copy of Rill can run alongside it.

## Try Adaptive

Add a large direct download from a source that supports resuming. Open **Download Doctor** to see how many connections it uses and how much progress is saved. Choose **Transfer tuning** to switch presets. Compare fresh downloads using the same file and connection limit.

The ZIP includes an offline report in **Results.html** and the measurements behind it. The tests used simulated servers on one Windows PC. Results depend on the site, your connection and your disk.

## Which build should I use?

This preview is based on Rill 0.7.2 and focuses on direct transfers over HTTP/1.1 and HTTP/2. For browser integration, in-app updates and optional media tools, use the [stable release](https://github.com/Rigsychu/Rill/releases/latest).

## Verify the ZIP

In PowerShell, run `Get-FileHash .\Rill-Labs-Windows-x64.zip -Algorithm SHA256`. The expected SHA-256 is

```
9d116409a43c4586bfeb1c6189dc5a5b8e556f5137cbd9acc3e2a29ce7fb2ea5
```
