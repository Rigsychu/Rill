# Rill transfer trials

The changes tested here are in [Rill 0.7.3](https://github.com/Rigsychu/Rill/releases/tag/v0.7.3). To try Adaptive in the stable app, choose **… → Rill Labs → Adaptive → Save**. The original trials used 0.7.2 as the baseline. The tests use local HTTP servers, temporary queues and generated data. Nothing here requires a browser account, public torrent, private download link or speed test service.

**[Archived Windows x64 preview](https://raw.githubusercontent.com/Rigsychu/Rill/36b8797803c3b4b743889ef86a75a2935084b74d/Rill-Labs-Windows-x64.zip)** · [SHA-256](https://github.com/Rigsychu/Rill/blob/36b8797803c3b4b743889ef86a75a2935084b74d/Rill-Labs-Windows-x64.zip.sha256) · [Source for the portable build](https://github.com/Rigsychu/Rill/tree/f5d038d917ab05c8021694759aea9f2e15f3290e)

Extract the ZIP, then run **Rill Labs.exe** on Windows with WebView2. This is an unsigned experimental build. The included **Results.html** works offline. It lets you change the connection limit shown and compare completion times, first progress and request counts. Open **Test method and control runs** to see the same-build tests.

## What changed in the Windows trials

Start with **Adaptive and eight connections** for a large, resumable file. The biggest gains came when the server took time to answer each request. For a connection already at its bandwidth limit, expect little change. If one slow range is holding up the end of a download, this trial gives no clear reason to switch presets.

Each cell shows the median time to finish in seconds, from Rill 0.7.2 Standard (`881fca4`) to Labs Adaptive (`f5d038d`). Each cell uses six pairs on one Windows PC with optimized queue drivers and simulated servers. Lower is better. The main comparison changes both the code and the preset.

| Workload | 4 connections | 8 connections | 16 connections |
| --- | ---: | ---: | ---: |
| Delayed responses | 4.281 → 3.039 | 3.518 → 2.393 | 2.470 → 2.197 |
| Verified mirror | 4.276 → 3.424 | 2.797 → 2.452 | 2.089 → 2.028 |
| Slow first request | 3.013 → 2.333 | 2.223 → 2.035 | 2.143 → 2.090 |
| Slow final range | 2.400 → 2.393 | 1.586 → 1.596 | 1.182 → 1.203 |
| Shared link with delay | 5.694 → 5.453 | 5.260 → 5.071 | 4.970 → 5.021 |
| Shared link | 4.507 → 4.448 | 4.557 → 4.422 | 4.656 → 4.607 |
| Fast local server | 0.937 → 0.880 | 1.073 → 0.924 | 1.030 → 0.972 |

At eight connections, Adaptive used 17 requests instead of 34 in the delayed-response case. It finished sooner in all six pairs. In the mirror test, the median first progress reading arrived after 0.19 s instead of 0.99 s. First progress can also come later. On the shared link with delay at 16 connections, it took 0.59 s instead of 0.39 s and the final median time increased by 0.05 s.

### Control runs

- With a two-connection limit, the preview enabled only Smart ranges. Both 96 MiB cases used 7 requests instead of 13. With delay on every response the median fell from 2.340 s to 1.809 s. With only a slow first response the medians were within 2 ms of each other. Each case ran four pairs.
- With the same preview build on both sides at eight connections, switching from Standard to Adaptive cut the median from 3.435 s to 2.390 s with delayed responses. The verified mirror time went from 2.546 s to 2.469 s. The slow final range went from 1.635 s to 1.659 s. The shared link with delay went from 5.257 s to 5.062 s. Each case ran four pairs.
- With **identical** preview builds on Standard, six pairs gave medians of 3.316 s and 3.456 s for delayed responses, and 1.094 s and 1.037 s for the fast local server. The 4–5% gaps illustrate timing variation on this PC. Other workloads can vary by different amounts.

The three main runs and three controls covered 162 pairs. All 324 files passed an independent SHA-256 check after timing. Batch, restart and request-count checks ran separately.

- **Batch starts** used Standard on both builds. In the delayed-probe fixture, 12 of 12 batches started with an even split on the preview, compared with 0 of 12 on 0.7.2. All 108 files matched the expected contents.
- **Recovery** restored 72 jobs across 12 clean and forced restarts. A separate stalled torrent retained 212,992 bytes and fetched the remaining 1,097,728 bytes after retry. A missing magnet timed out, allowed the next job through and then succeeded when retried with a local seed.
- **Fusion** requested 131,095 bytes instead of 1,048,599 for a fixture with repeated blocks. **Selective ZIP** fetched ten entries with 12 requests instead of 23, including the preview. The transferred sizes differed by one byte.

## Try a transfer

In the Windows preview, open **Transfer tuning** in the sidebar. The preview starts in **Adaptive**. Normal builds start in **Standard** and put the same controls under **… → Rill Labs**.

1. Add a direct file you have permission to download. A large file from a server that supports byte ranges works best.
2. Right-click its row and open **Download Doctor**. Watch the active connection count and last resume point. **Smart range size** appears when Rill uses larger requests. **Saved during mirror checks** appears after the checks finish if Rill saved data in the meantime.
3. To compare, start a fresh copy under the other preset with the same speed and connection limits. Keep any expected SHA-256 and mirror list identical. Use a fresh copy because resumed files retain the saved range boundaries.
4. Repeat in the opposite order. Judge the time until the file finishes. A brief higher speed reading can be misleading.

The Windows preview has the window title **Rill Labs**. It uses a separate profile under the local application data folder and defaults to a **Rill Labs** subfolder in Downloads. Closing the window quits the preview by default. Browser setup and updates remain in the installed app. The standalone preview includes the transfer engine and desktop UI. It does not include the Chrome extension, a browser bridge or the optional media helpers.

## How Adaptive behaves

| Situation | What to expect |
| --- | --- |
| Slow initial response | For an eligible, uncapped single source, a probe of at least 100 ms can increase the usual 8 MiB request target to 16 MiB. The probe includes connection setup. It cannot tell whether later requests will also be slow. |
| A large range is refused | Rill can retry with the ordinary request size. Every accepted range still has to match the file version, length and offsets. |
| Short transfer | Rill can open more connections after measuring useful bytes when the estimated time remaining is between one and twelve seconds. It keeps the configured limit. |
| Manual mirrors | If enough connection slots are available, Rill starts on the original link during verification. A mirror that passes its checks can start sending file data while slower mirrors are still being checked. A small file may finish before any mirror joins. |
| Stable, capped or busy link | Extra connections may offer no benefit. Explicit speed limits stay in effect. Selecting two network addresses disables smart ranges and endgame racing. |
| Streaming a preview | Seeking gets priority. Subsequent requests use smaller ranges. |
| Rapid speed swings | An ETA range can appear after four five-second windows. Rill drops one high and one low observation, omits excessively broad ranges and clears the estimate after a stall. |

Gaming mode is separate. It observes download server response time without sending extra measurement requests. Sustained delay across sites argues for continuing to slow down. A stable delay on one site despite substantial backoff can allow a gradual recovery. This is an estimate of network conditions. It cannot measure game latency directly.

When several files start together, Rill shares the site's connection limit across the batch. With three or more connections available it can reserve room for slower probes for up to one second. Download Doctor explains when other downloads are sharing a site. Pausing one frees its slots for the others.

If a file arrives later and has no slots, a transfer with at least two connections can lend one after a second. For files that already have a slot each, Rill can reassign a stalled request after two idle seconds. The files must be at least two slots apart, so an odd spare slot does not keep switching owners.

Fusion and selective ZIP improvements run independently of the preset. Fusion needs a trusted block map. It groups missing blocks by SHA-256 and length, verifies a representative and copies repeats locally before the final hash check. For eligible small ZIP files, Rill can combine the local header and compressed data in one range. Larger or resumed files still use separate requests.

**Last resume point** is the amount of data Rill has flushed to disk and recorded in the saved range map. A forced shutdown can still lose later progress. Rill shows **Finishing** while it saves the final data and **Verifying** when it checks an expected SHA-256. If the data flush fails, the download fails and the previous resume point stays in place.

## Reproduce a timing comparison

Use the [normal build prerequisites](GUIDE.md#build-and-test). The following commands use Windows PowerShell. On Unix, replace the executable path with `target/release/examples/driver`.

```powershell
cargo build --locked --release --example driver
$driver = "target/release/examples/driver.exe"
python -B tests/test_lab_trials.py
python -B tests/lab_trials.py --baseline $driver --candidate $driver --adaptive --smoke
python -B tests/lab_trials.py --baseline $driver --candidate $driver --adaptive --connections 8 --repeats 6 --json .qa/adaptive.json
python -B tests/lab_trials.py --baseline $driver --candidate $driver --adaptive --connections 16 --repeats 6 --json .qa/adaptive16.json
```

These commands compare Standard and Adaptive in one binary. For the comparisons at the top of this page, build a reference driver from the `v0.7.2` tag separately with the same toolchain, compiler profile and features. Set `$old` to its path and keep `$driver` set to the preview driver. The recorded Windows runs used Rust 1.98.1, Python 3.14.7 and the default Cargo features.

```powershell
foreach ($limit in 8, 4, 16) {
    python -B tests/lab_trials.py --baseline $old --candidate $driver --adaptive --connections $limit --repeats 6 --json ".qa/final$limit.json"
    if ($LASTEXITCODE) { throw "Trial failed at $limit connections." }
}
python -B tests/lab_trials.py --baseline $old --candidate $driver --smart-ranges --connections 2 --size-mib 96 --cases rtt probe --repeats 4 --json .qa/width2.json
python -B tests/lab_trials.py --baseline $driver --candidate $driver --adaptive --connections 8 --cases mirror rtt tail shared_rtt --repeats 4 --json .qa/control8.json
python -B tests/lab_trials.py --baseline $driver --candidate $driver --connections 8 --cases rtt local --repeats 6 --json .qa/same8.json
```

| Case | Workload |
| --- | --- |
| `rtt` | 256 MiB, 160 ms before every response, up to 64 MiB/s per request |
| `probe` | Same file and per-request rate, only the initial probe is delayed |
| `shared` | 256 MiB with all requests sharing one 64 MiB/s allowance |
| `shared_rtt` | Same shared allowance and a delay of 160 ms on every response |
| `tail` | 96 MiB at 14 MiB/s per response. The first request for the final range is slowed to 2 MiB/s. A helper can get the usual rate. |
| `mirror` | 96 MiB with a known SHA-256. The primary delivers 8 MiB/s per request. The mirror delivers 16 MiB/s per request with 200 ms of delay. |
| `local` | 128 MiB of unpaced loopback data. Sensitive to disk flushes and other activity on the PC. |

Each pair alternates which driver runs first. Cases rotate between rounds. Each sample uses a new process, queue and server. The timer starts before adding the job and stops at the first completed status, including final disk writes. The mirror case also includes Rill’s full-file checksum. The harness independently reads and checks the SHA-256 of every result outside the timer. A full six-pair comparison writes about 16 GiB in total, one temporary output at a time. Use `--smoke` for a quick correctness check.

The JSON contains per-run timings, request intervals, settings, executable hashes and paired summaries. A paired speedup is the reference time divided by the candidate time within one pair. The median of those ratios can differ from the ratio of the two medians. Extra bytes include probes, mirror samples and socket writes buffered before cancellation. Peak simultaneous server responses can include a canceled request that is still draining. The first positive progress reading includes polling delay. These measurements describe the fixture and this machine. They cannot establish a speed advantage on an arbitrary site or over another app.

## Check how files share one site

Run `python -B tests/lab_batches.py --baseline old/driver.exe --candidate new/driver.exe --json batches.json`. This uses both builds with their ordinary transfer settings. It measures request allocation separately from download speed.

Twelve batches use three to eight files and connection limits from four to sixteen. Every file starts its initial probe together. The local server holds back one to three probe replies until 240 ms after the first data request. It waits another 430 ms before allowing any payload to arrive. An even start means the full connection allowance is in use and the counts per file differ by at most one. After the hold, the test checks all files byte for byte. The timing reflects the local fixture and can vary with system load.

## Count requests and payload bytes

Run `python -B tests/lab_savings.py --baseline old/driver.exe --candidate new/driver.exe` with the same two builds. It uses the same fixtures as the Fusion and ZIP regression tests and compares every output with the expected bytes.

- **Fusion** uses two distinct 64 KiB blocks repeated eight times and a 23-byte tail. There is no preexisting file, LAN source or peer. A file with no repeated content gets no duplicate-block saving.
- **ZIP** selects ten small members from twelve, alternating stored and deflated data. The request count includes the archive preview. Fewer requests mostly save round trips. The selected file contents still have to be transferred.

## Exercise recovery and the desktop

```powershell
cargo test --locked --all-targets
cargo build --locked --bins --example driver
node --test tests/*.cjs
python -B tests/native_transfers.py
python -B tests/labs_soak.py
python -B tests/gaming_recovery.py
python -B tests/queue_churn.py --adaptive --restart clean --seed 42
python -B tests/queue_churn.py --adaptive --restart crash --seed 42
python -B tests/desktop_labs.py
python -B tests/desktop_transfer_trials.py
```

The Windows desktop checks use a debug build and Playwright with the embedded WebView. Queue churn interrupts only the test driver. It checks saved intervals, resumed ranges, final contents, persisted history and completion notifications for six files. Omit `--adaptive` for a Standard run. The native transfer suite and queue churn both accept `--driver` to select a specific build. Each takes its own copy before testing.

The full native suite simulates connectivity changes, local backup trackers and shortened peer timeouts. These overrides require debug assertions. To test optimized code with those fixtures, use a separate copy of the test driver and restore the standard build for timing comparisons.

```powershell
cargo build --locked --release --example driver --config 'profile.release.package.rill.debug-assertions=true'
if ($LASTEXITCODE) { throw "Could not build the test driver." }
New-Item -ItemType Directory -Force -Path .qa | Out-Null
Copy-Item target/release/examples/driver.exe .qa/fixture-driver.exe
cargo build --locked --release --example driver
if ($LASTEXITCODE) { throw "Could not restore the release driver." }
python -B tests/native_transfers.py --driver .qa/fixture-driver.exe
```

For a five-minute check of the actual release timeouts, run `python -B tests/lab_recovery.py --driver target/release/examples/driver.exe --json .qa/recovery.json`. Two local queues run concurrently. One starts a magnet with an empty tracker, checks that another download gets its turn after the lookup times out, then retries with a seed. The other holds a peer after the first verified pieces and checks that Retry fetches only the missing pieces. Both compare the final files with the generated data.

## Build a separate Windows preview

Use the project's Windows release prerequisites, including the pinned minifier. Keep this build separate from any distributable release.

```powershell
$previousPreview = $env:RILL_LABS_PREVIEW
$previousTarget = $env:CARGO_TARGET_DIR
try {
    $env:RILL_LABS_PREVIEW = "1"
    $env:CARGO_TARGET_DIR = Join-Path $PWD ".qa/preview-target"
    .\scripts\release.ps1
    New-Item -ItemType Directory -Force -Path "dist/transfer-trials" | Out-Null
    Copy-Item "$env:CARGO_TARGET_DIR/release/Rill.exe" "dist/transfer-trials/Rill Labs.exe"
    python -B tests/release_desktop.py "$env:CARGO_TARGET_DIR/release" --preview "dist/transfer-trials/Rill Labs.exe"
    if ($LASTEXITCODE) { throw "The Rill Labs preview check failed." }
} finally {
    $env:RILL_LABS_PREVIEW = $previousPreview
    $env:CARGO_TARGET_DIR = $previousTarget
}
```

The preview switch is embedded when compiling. Launch the resulting executable without setting `RILL_DATA_DIR`. Test harnesses use that variable to select disposable queues.

### Integrated builds for desktop testing

For maintainers, `RILL_LABS_PREVIEW=installed` marks a full development build as **0.7.3 · Labs** in Settings, Changelog and Check for updates. It uses the **regular** Rill profile, bridge and stable update channel. It keeps the numeric base version for extension compatibility and future updates. This build preserves existing settings. Choose **… → Rill Labs → Adaptive** to enable the preset.

Use `scripts/release.ps1 -Http3` to include the optional HTTP/3 transport and `python -B scripts/package.py --core-only --http3` for its matching notices when building into the default target directory. For a debug build made with the integrated switch, run `python -B tests/desktop_updates.py --installed-labs target/debug/Rill.exe`. The desktop test uses a temporary profile. For everyday testing, the separate preview above keeps your normal queue untouched.
