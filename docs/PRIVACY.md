# How Rill handles your data

**Rill browser extension 0.7.0 for Windows, Linux and macOS**

The extension connects your browser to Rill on this computer through native messaging. This policy covers the Chrome Web Store edition and the separate unpacked extension included with Rill for Windows. Rill has no cloud account, advertising or analytics service. Rill does not sell your information.

The **Chrome Web Store edition** supports web files, direct media links, images, supported public X and Twitter posts, magnet links and desktop queue controls. It excludes YouTube handoffs and buttons, including under **All websites**. The **bundled extension** also supports public YouTube media. The desktop app can receive downloads independently of either extension.

## Which downloads reach Rill

**Automatic handoff** is on by default. The extension checks new browser downloads locally, including the addresses, referrer, file details, transfer state, safety status and whether the window is private. For an eligible file it pauses the browser transfer and sends the original and final web addresses, file name and known size to the Windows app. It cancels the browser copy after Rill confirms the handoff. If confirmation fails, it tries to resume the browser copy. The browser may keep a cancelled entry in its download history.

Turn off **Take over downloads**, set a minimum size or right-click the toolbar icon and select **Keep next download in Chrome**. With a minimum size, files of unknown size stay in the browser. Automatic handoff skips private windows.

**Toolbar and right-click actions** use the link you paste, the active tab’s address and title, or the link or media address you select. Opening the toolbar uses the tab details locally to offer relevant actions. Sending a link or checking qualities passes the selected address and any format choice to Rill. Web addresses can include private query values. The extension does not import browser cookies, passwords or authorization headers.

**Send selected links to Rill** runs only when you choose this command in a regular window. The extension reads links and written web addresses in the selection, removes repeats and sends the supported addresses and counts of skipped entries to the local app. Rill opens a review screen without contacting the sites. **Check files** requests metadata from selected sites and may follow redirects. Only confirmed downloads enter your queue.

**Remember source pages** is off by default. When enabled for future automatic handoffs, the extension can send the referring page’s HTTP or HTTPS origin and path to the local app. It removes the query and fragment. Paths can still identify private pages. Rill protects the saved page with the job on this computer and clears it from the queue and its normal backup on completion or removal. Turning the option off stops future collection. **Open source page** opens that page in your browser on request.

## Optional buttons and network requests

**Download buttons** are off by default. You can grant site access for **X and Twitter** in the Store edition or **YouTube and X** in the bundled extension. **All websites** adds broad access to HTTP and HTTPS pages so the extension can find direct images and videos on eligible sites. On permitted pages it examines media elements, links and pointer activity locally to place controls. A click can send the chosen address to Rill for a download or quality check. Results may include a title and video resolutions. Turn off **Download buttons** to remove optional site access.

The Windows app and its optional media tools contact the selected sites, redirects, delivery networks, mirrors and media services needed to check or download a file. These services can see your IP address and the requests they receive. HTTP requests travel without encryption. Checks can contact a site before a file is saved. Resuming or retrying can contact those services again. For eligible public Internet Archive files, Rill can ask archive.org for the item’s storage directory and available servers using the item identifier. For other files, Rill can check matching copies announced by the same HTTPS site when you supply a matching SHA-256. Turn off Find alternate download sources in the desktop app’s General settings to skip these checks. Alternate links you enter yourself are still used.

If you send a magnet link, Rill receives the complete link, including any private tracker parameters. The desktop app asks you to confirm before downloading files. **Choose files** can contact the network for torrent metadata before confirmation. Trackers, peers and distributed lookup participants may see your IP address and the torrent identifier. Uploading file pieces is off by default.

## What the toolbar can see

The toolbar checks the local connection and available features. The default queue summary reports only the active count, combined progress and speed across the desktop app.

When you choose **Downloads** in a regular window, the popup requests up to 24 active, queued, paused or failed files from the running app. This can include downloads added outside the browser. The Store edition excludes YouTube jobs from this list and its controls. Each row contains a random job ID, file name, status, byte counts and speed. The list excludes source links, folder paths, error messages, scheduled downloads and completed history.

The list refreshes while work is in progress. **Pause**, **Resume** and **Retry** send only the selected job ID and operation to the local app. The extension clears the list when you choose **Back** or hide the popup. It does not save the list in browser storage or share it with websites or page scripts. The ↗ shortcut opens the desktop queue.

## What stays on your computer

**Browser storage** holds download preferences, page button settings and a local copy of the theme colors and light or dark mode. The extension can check the local theme on installation, browser startup, window focus and popup opening. A theme check sends no page address. The one-download exception and pending permission choices use temporary browser session storage. The extension keeps up to 256 recent browser download IDs in memory to prevent duplicate handoffs.

**Temporary handoffs** use random IDs. If a media handoff is interrupted, the extension can ask the app whether that ID was received. If a right-click handoff fails, the extension can hold the web address in memory for up to 30 seconds for a one-time fallback window. **Copy link** puts the address on the clipboard. **Open Rill** uses the optional `rill://` handler for web links.

**Desktop storage** includes settings, folder rules, queue records, a backup and any recovery copies under `%LOCALAPPDATA%\Rill` by default. A local marker records that the browser connected successfully. Windows protects saved job details, pending handoffs and temporary queue replies containing file names for the current account. Rill calculates download statistics locally from retained jobs. Downloaded files and partial work stay on the destination drive under ordinary file permissions.

## Disconnect or remove data

Turn off **Download buttons** and **Take over downloads** in the popup. Disable browser integration and the optional `rill://` handler in Rill, then remove the extension from any browser profiles where you installed it.

Remove individual downloads in the desktop queue to clear their current records and request cleanup of partial data. Previous records can remain in a backup or recovery copy. To clear desktop settings and history, save anything you need, exit Rill and remove its local data folder and any separate recovery copies. Removing the extension does not erase the desktop queue. Delete completed files, any remaining partial files and browser download history separately if desired.

## Questions

Use [Rill support on GitHub](https://github.com/Rigsychu/Rill/issues). Issues are public. Never post private links, tracker credentials or screenshots that reveal file names or local paths.
