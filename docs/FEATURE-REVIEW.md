# Rill 0.5.0 feature review

This review covers the 0.5.0 baseline. [Rill 0.6.0](https://github.com/Rigsychu/Rill/releases/tag/v0.6.0) includes all six requested improvements. See the [user guide](GUIDE.md#review-a-selection-before-downloading) for the current controls.

Opus 5.6 reviewed the desktop workflow and reproduced input problems in the UI test harness. Mythos 5.2 traced the scheduler, transfers, retry handling and storage. Both reviewed [the 0.5.0 source](https://github.com/Rigsychu/Rill/tree/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb). The local tests below exercise the subsequent desktop changes. Public issue reports and forum posts document individual experiences. The ordering reflects the likely benefit to Rill users and the cost of mistakes. It is not a measure of how often each problem occurs.

## Starting a batch

[The original parser](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/links.rs#L6-L35) already accepted 1,000 links. The problem was getting them into the queue. Paste and Import could replace the entry in progress, Enter could start the first file early, and a five-file submission followed the default of three active downloads. People using other managers have asked for [fewer steps to start a batch](https://github.com/amir1376/ab-download-manager/issues/411) and [a quick way to change simultaneous downloads, including running one at a time](https://github.com/amir1376/ab-download-manager/issues/862).

The [updated desktop workflow](GUIDE.md#start-five-downloads-together) provides five editable rows, repeated paste, validation, duplicate warnings and a temporary **At once** setting. Users can choose a common video quality in a mixed list. Existing transfers keep their slots. That last detail addresses a [reported frustration with interrupted downloads](https://www.reddit.com/r/FreeDownloadManager/comments/1i86y1s/).

## Recommendations

### 1. Let a site share connections across files

[The HTTP engine](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/http.rs#L62-L87) remembers when a site refuses some requests, but [each transfer](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/http.rs#L111-L121) applies that ceiling separately. In a controlled HTTP/1.1 test, five 5 MiB files on one server with eight connections each produced **40 overlapping range requests**. Every file matched. This establishes concurrency only. It does not predict internet speed or show that a particular site will throttle.

Start with one range per active file, then share spare connections across files on the same destination. Use the final origin after redirects. If a host asks Rill to wait, let another host use the available capacity. Avoid restarting healthy transfers. A [JDownloader user describes the need to keep two sites progressing independently](https://www.reddit.com/r/jdownloader/comments/1n5mz2m/).

**Acceptance test** — set a site budget of eight and start five files there. Verify all five progress, no more than eight range requests overlap, a second site proceeds independently, and the last file can use spare capacity.

### 2. Send selected links from Chrome

Users describe wanting to [select a group of links visually](https://www.reddit.com/r/chrome/comments/numup5/) or [save several linked files on one page](https://www.reddit.com/r/software/comments/110rax8/). Rill’s [context menu](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/extension/worker.js#L21-L48) handles individual links and media.

Add **Send selected links to Rill** to the context menu. On that explicit action, collect links from the selection in document order, show the count and open the existing row editor. Allow filters such as PDF, image and archive for longer selections. Keep pages outside the selection untouched. Never start a download just because a page contains links.

**Acceptance test** — select seven links including a repeat and an unsupported address. Show five distinct usable links, explain what was left out and make no download requests until the user confirms.

### 3. Let the queue wait for connectivity

People want [downloads to pause during a disconnection](https://www.reddit.com/r/firefox/comments/1dq9tsi/) and [recovery after switching networks](https://github.com/amir1376/ab-download-manager/issues/1238). Rill already gives some failures a grace period. [The current rule](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/retry.rs#L8-L32) treats certain DNS and connection errors differently [before the first bytes arrive](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/transfer.rs#L106-L138). A new item can use its normal retry budget while Wi-Fi is coming back.

Use Windows connectivity changes to put new jobs into **Waiting for network** during a confirmed outage. Keep retries bounded for a bad address on an otherwise working network. Schedule lengthy server-directed waits outside active slots.

**Acceptance test** — open ten queued items offline, restore the network and check that they start in order. A bad hostname must still fail without blocking unrelated jobs.

### 4. Help users recover expiring links

A [Free Download Manager user described losing a day of progress](https://www.reddit.com/r/FreeDownloadManager/comments/1p50wc2/). Rill already [matches refreshed browser downloads](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/engine.rs#L160-L184) and [verifies partial files](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/http/renewal.rs#L131-L184). Opus suggested making the next action easier to find.

Offer **Get a fresh link** on eligible partial files. With opt-in, remember the source page locally until completion or removal. Reopen it, let the user request a fresh download and verify the candidate before reusing any bytes. Explain why an incompatible file needs a fresh start and leave its old partial intact.

### 5. Give users more control before starting

Offer an optional **Check files** action to preview names, sizes, resume support, disk space and likely duplicates. Keep this explicit because a request can consume a one-time link. Let users rename individual rows, skip an existing job or keep both. [Matching by filename alone produces false duplicates](https://www.reddit.com/r/jdownloader/comments/1rgkews/), while [other users want to keep the extension when renaming a file](https://github.com/amir1376/ab-download-manager/issues/493).

### 6. Set individual speed limits and group notifications

Offer **one completion notification per batch** and [per-file speed limits](https://github.com/amir1376/ab-download-manager/issues/449). Explain which transfers share bandwidth. In 0.5.0, [HTTP transfers share a limiter](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/http.rs#L54-L61), while [media tools receive a rate per process](https://github.com/Rigsychu/Rill/blob/da2fa8af0ec2d53dea4f9bb69b4243077e48e6cb/src/media.rs#L504-L513). The [0.6.0 guide](GUIDE.md#transfer-settings-and-recovery) describes the limits for each transfer type.

## Verification notes

- [Shared connections](../tests/host_budget.py) checks the per-origin ceiling, fairness, unrelated origins and live changes. Five simultaneous files on one origin shared eight active ranges, compared with 40 in the earlier fixture. This measures overlapping requests, not a speedup.
- [Chromium selection](../tests/chromium_selection.py) and [native handoff](../tests/bridge_review.py) cover both extension editions, reviews waiting behind drafts, protected source pages and no unsolicited downloads.
- [Desktop controls](../tests/desktop_controls.py) runs the review, metadata, selection, rename, per-file limits, group summary and expired-link recovery in WebView2 against local files.
- [Connectivity](../tests/connectivity.py) simulates Windows network changes using a local HTTP proxy and checks queue order, a mid-transfer interruption, a restart and notification counts. [File limits](../tests/file_limits.py) covers live rate changes, persistence and server-directed waits.

- [Desktop integration](../tests/desktop_batch.py) pasted five URLs through WebView2, held all five loopback requests open together, verified the files byte for byte and checked that the global default stayed at three.
- [Scheduler tests](../tests/test_queue.py) cover a serial batch across restart, other jobs using free slots, limits that cannot stack, and invalid settings. [Editor tests](../tests/desktop_add.py) cover repeated paste, mixed links, malformed rows, signed queries, keyboard navigation and large lists.
- To reproduce the connection observation, use the [local fixture](../tests/fixture.py) with five different range-capable paths, 5 MiB each, eight connections per file and a batch limit of five. Hold range responses before headers and count requests with an If-Range header separately from the initial probes. Release the responses and compare each payload.
- The recovery and rate-limit recommendations above are based on the code paths cited. The network tests used loopback fixtures. They do not establish real-world speed gains or universal resume support.
