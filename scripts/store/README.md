# Rill for the Chrome Web Store

This kit is for **Rill 0.7.2** and the existing [developer dashboard](https://chrome.google.com/webstore/devconsole/) draft **hkmdkkbndcjdfagcnmechfimenicgmcj**. The native bridge on all three platforms is already paired with this ID in `assets/store-extension-id.txt`. Keep this item for updates.

## Update the paired draft

1. Sign in as the publisher. Open the existing Rill item and confirm its ID. In **Package → Upload new package**, select only `Rill-Chrome-Web-Store.zip`. Its Manifest V3 file is at the ZIP root. Check the version already uploaded first. If the intended package is already there, continue editing the draft. A replacement requires a higher version. Follow [Chrome’s update instructions](https://developer.chrome.com/docs/webstore/update). Creating a second item would break the pairing.
2. In the listing editor, add `Store-Kit/icon-128.png` and verify the two 1280 × 800 examples, `01-Download-button.png` and `02-Toolbar.png`, against the actual Store UI. The gallery is illustrative and the toolbar image combines a captured popup with an example page. Replace any image that shows bundled-only features, an older label or private data. Upload the approved images separately following [Chrome’s image requirements](https://developer.chrome.com/docs/webstore/images).
3. Set the privacy policy URL to [https://github.com/Rigsychu/Rill/blob/main/docs/PRIVACY.md](https://github.com/Rigsychu/Rill/blob/main/docs/PRIVACY.md). Check the current wording, [support page](https://github.com/Rigsychu/Rill/issues), [source](https://github.com/Rigsychu/Rill) and [desktop releases](https://github.com/Rigsychu/Rill/releases) while signed out. Keep `privacy.html` synchronized with the public page. Include direct links to the matching desktop packages, checksums and source in the reviewer notes.
4. Complete the privacy and distribution forms. Verify the package under the paired identity with only one Rill extension enabled. Choose **Unlisted** for link-only distribution if appropriate. Before submission, check the final package and disclosures against the actual build. [Chrome’s review guidance](https://developer.chrome.com/docs/webstore/troubleshooting/) identifies facilitating YouTube downloads as a common rejection. Disclose the companion software and both editions. Google decides whether to accept the item.

## Listing draft

**Rill**

Send files, images and X posts to Rill. Check progress, pause, resume or retry from your toolbar.

Rill connects Chrome to the Rill desktop download manager on Windows, Linux and macOS. Install the matching desktop app from [Rill releases](https://github.com/Rigsychu/Rill/releases) and enable browser integration.

- Paste a direct HTTP or HTTPS link or right-click a link, image, video or audio file. Review magnet links in Rill before starting.
- Highlight links, then choose **Send selected links to Rill**. Review names and sizes, keep selected file types or skip possible duplicates before starting.
- Optionally enable **Remember source pages** to return to the original website if a download link expires. This setting starts off.
- **Take over downloads** starts on. Chrome pauses eligible transfers and sends the original and final URLs, file name and known size to the local desktop app. After confirmation Chrome cancels its copy. If confirmation fails, Rill tries to resume it in Chrome. Turn this off, set a minimum size or keep the next download in Chrome.
- See overall progress and speed. Open **Downloads** to view up to 24 eligible unfinished desktop jobs, including file names, and pause, resume or retry individual downloads.
- Optionally allow page buttons for **X and Twitter** or use **All websites** for direct public images and videos on eligible pages. Supported public X posts require the desktop media tools for quality choices, audio or GIF output.

Use only material you have permission to save. This Store extension excludes YouTube handoffs and buttons. Rill does not import browser cookies or support protected or sign-in-only media. See [how Rill handles your data](https://github.com/Rigsychu/Rill/blob/main/docs/PRIVACY.md).

## Privacy practices

**Single purpose** — Send downloads to the local Rill app and manage them from Chrome.

| Permission | Why Rill uses it |
| --- | --- |
| `nativeMessaging` | Send selected links and eligible downloads to the local Rill host, check receipts, connection, theme and progress, request queue details and actions or open Rill. |
| `downloads` | Check eligibility, pause for handoff, cancel Chrome’s copy on confirmation and request resume on failure. Send the referring origin and path only for opted-in, eligible captures. |
| `storage` | Save preferences and theme locally. Keep the one-file exception and pending permission choices in session storage. |
| `scripting` | Register packaged buttons on approved sites and read selected download links on an explicit context-menu action. |
| `contextMenus` | Offer commands for selections, links and media and the one-file exception on the toolbar icon. |
| `activeTab` | Read the current address and title when the popup opens. Read links in the selected text or page region when the user chooses to send them. |
| Optional site access | The named HTTPS scopes cover `x.com` and `twitter.com` with and without `www`. Optional `http://*/*` and `https://*/*` support direct image and video controls on other eligible sites. |

Review [Chrome’s privacy fields](https://developer.chrome.com/docs/webstore/cws-dashboard-privacy) and [user data FAQ](https://developer.chrome.com/docs/webstore/program-policies/user-data-faq) against the exact package. Account for **Web history** (URLs and titles), **Website content** (selected links, media and file names) and **User activity** (page interactions, download states and queue commands). Describe local processing, automatic handoff, data sent to the local host and subsequent requests to sites or peers. Review any other applicable categories and certifications with the publisher. Addresses may contain private query values. Local processing alone does not justify a blanket claim of no data use.

## Notes for reviewers

The Store ZIP contains packaged browser code and no remote scripts. The `Rill-Source.zip` archive contains the [source](https://github.com/Rigsychu/Rill) for both editions. In the source, `scripts/package.py` calls `scripts/build-store.cjs` to produce the static Store edition from `extension/`. It removes the unpacked manifest key, named YouTube permissions and YouTube provider code. Explicit domain exclusions remain. There is no runtime edition switch.

The separate desktop app and its bundled unpacked extension (`joglebllcdmmpbppaflklabiapnckobb`) support public YouTube and X media with optional tools. The bundled site label is **YouTube and X**. Both extension IDs are allowed by the same local `com.rill.downloads` host. The host checks the calling extension ID. It rejects YouTube handoffs from the Store edition and excludes those jobs from its detailed list and controls. Overall progress can include work added directly to the desktop app. Review the Store item using its assigned identity. Loading the bundled extension tests a different product variant.

1. Verify the release checksum and install the matching desktop build in a fresh test account. On Windows x64, use `Rill-Setup.exe` with WebView2. The installer is unsigned and offers optional media tools. On Linux x64, use the Debian package or extract the Core ZIP. On macOS 13 or later, select the disk image for Apple Silicon or Intel and move `Rill.app` to Applications. The Mac build uses an ad hoc signature and has no Apple notarization. For optional X media tests on macOS or Linux, install a current yt-dlp and FFmpeg with ffprobe. Ordinary file and queue tests need no media tools or Rill account.
2. In Rill, turn on **Browser extension → Enable browser integration**. Open the paired Store extension in a regular Chrome window and check for **Connected**. The public listing may be unavailable during review. Use the standard browser profile location. A sandboxed browser may be unable to launch the native messaging host.
3. Paste a direct HTTPS link to a test file you control. Choose **Open in Rill**, then **Start → Add paused** in the desktop dialog. In the popup choose **Downloads → Resume** and try **Pause** on a large transfer. Use ↗ to inspect the desktop queue.
4. Start a fresh browser download of a large public test file. Check the confirmed handoff, then right-click the toolbar icon and select **Keep next download in Chrome** for a second file. Turn off **Take over downloads** to leave subsequent downloads in Chrome.
5. Try **Download buttons** with **X and Twitter** on a public post you have permission to use. With the optional tools, try **Check qualities**. Grant **All websites** to test a direct image on a permitted page. Turn the buttons off and check that access is removed. YouTube handoffs and buttons remain excluded in both scopes.
6. Right-click a test magnet link and choose **Download link with Rill**. Cancel the desktop dialog before choosing files or starting if you want to avoid contacting the swarm.
7. In a regular window, highlight several file links and choose **Send selected links to Rill**. The desktop review opens first. Try the PDF filter, **Check files** and **Cancel**. No file should have been added.
8. Confirm **Remember source pages** starts off. Enable it for a test download with a referring page. On a paused, resumable partial transfer, choose **Get a fresh link** and check the saved site. Remove the test transfer and turn the setting back off.
