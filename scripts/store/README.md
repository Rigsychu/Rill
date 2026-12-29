# Rill for the Chrome Web Store

This kit prepares an upload draft. It does not publish an item, pay a fee, register a developer or host a website. Use a developer account controlled by the intended publisher.

## Share a test copy today

Give a Windows x64 tester the verified web installer from the same build, named **Rill-Setup.exe** on GitHub. It includes Core and the extension. Select the optional media tools during setup for public YouTube and X videos. The tester can use the desktop app on its own. For the local extension, open **Browser extension → Set up Chrome** in Rill, paste the copied address in the browser, enable Developer mode and drag the selected folder onto the page. Pin Rill and check for **Connected**. Never send a folder from your browser profile. The installer is unsigned, and existing installations are left alone.

## Prepare a listing

The **Store-Kit** folder includes the 128 × 128 icon and two [1280 × 800 screenshots](https://developer.chrome.com/docs/webstore/images). The screenshots show the actual controls over an illustrative offline gallery. The toolbar view places the captured popup over the example page. Upload these images separately in the listing editor. Only **Rill-Chrome-Web-Store.zip** belongs in the extension upload field.

1. Sign in to the [developer dashboard](https://chrome.google.com/webstore/devconsole/) and [register](https://developer.chrome.com/docs/webstore/register) if necessary. Review registration terms and fees yourself. Confirm who will maintain the account, provide support and sign Windows releases.
2. Choose **New item** and upload **Rill-Chrome-Web-Store.zip** from the release folder. Its manifest is at the root. It contains just the extension. Save a draft. Keep using that same item for updates.
3. Copy the draft’s 32-letter item ID. In **Package → View public key**, save the displayed public key as a local text file. Do not provide a private key. Google documents this under [manifest key](https://developer.chrome.com/docs/extensions/reference/manifest/key).
4. Pair the draft and rebuild the desktop package in the source checkout. Run the commands below with the real item ID and public key file. The script verifies the ID against the public key, leaves the local extension identity intact and refuses a different existing pairing.
5. Have a tester use the matching desktop build and enable browser integration. Before release, test a packaged copy with the assigned identity. For a local test use an isolated directory and the Store public key as its manifest key as described in Chrome’s documentation. Keep the working development extension unchanged. Do not keep both extensions enabled for the same downloads. Check an ordinary file, the one-file exception, consent for page controls, reconnect behavior and queue status.
6. Publish a current, accurate privacy page over HTTPS under your control. A standalone draft is included as **privacy.html**. Add real support contact details, link to the signed Windows download and list system requirements. Check every statement against the final build, including data flows to the desktop app and third-party services.
7. Review [Web Store distribution](https://developer.chrome.com/docs/webstore/publish), [privacy](https://developer.chrome.com/docs/webstore/program-policies/privacy) and [prohibited uses](https://developer.chrome.com/docs/webstore/program-policies/malicious-and-prohibited). Do not promote unauthorized media downloads. The submitted extension must accurately describe every feature it provides, including any media actions. Resolve any review concerns before distribution. Store acceptance is not assured. Review the third-party licenses and corresponding source requirements before distributing the bundled helpers.
8. Choose **Unlisted** if sharing by link is sufficient. Submit for Google’s review only after approval from the publisher. When the listing is available, share the Windows release and the official listing URL. Users can then enable the bridge in Rill and use **Add to Chrome** on that listing. Chrome controls approval and updates.

```powershell
python -B scripts/pair_store.py YOUR_ITEM_ID path\to\public-key.txt
.\scripts\release.ps1
python -B scripts/package.py
python -B scripts/setup.py --web
python -B tests/package_smoke.py
```

## Listing draft

**Rill**

Send downloads to Rill for Windows, choose which files stay in Chrome and check progress from your toolbar.

**Description**

Rill connects Chrome to the Rill download manager on your Windows x64 PC. Install the matching Rill desktop app and enable browser integration before using this extension.

- Send a link or a file from the right-click menu. Review magnet links on the desktop before starting.
- Hand off eligible downloads automatically, choose a minimum file size or keep the next download in Chrome. Automatic handoff starts on and can be switched off.
- See combined progress and speed in the toolbar. Open your queue to pause, resume or change priority.
- Optionally enable page buttons for supported public videos and images. In the full Windows edition, choose an available resolution, audio or GIF on supported public YouTube and X posts. Only save content you have permission to download. Protected media and sign-in-only items are unsupported.

Chrome may show a cancelled browser download after Rill confirms that the file is in its queue. Rill does not import your browser cookies. Download speed depends on the host, network and disk.

## Privacy and reviewer notes

**Single purpose**

Let the user hand downloads to the local Rill desktop queue and track the result.

| Permission | Purpose |
| --- | --- |
| nativeMessaging | Send selected jobs to the installed local Windows host. Request connection status, the saved theme, receipts and aggregate progress. |
| downloads | Detect eligible downloads, pause during handoff, cancel the browser copy on confirmation or request resume on failure. |
| storage | Keep local preferences, cached appearance colors and short-lived session state, including the one-download exception. |
| scripting | Register and remove the optional local page controls on sites the user approves. |
| contextMenus | Offer individual link and media actions and the one-download exception. |
| activeTab | Identify a supported media link and its title when the user opens the toolbar popup. |
| Optional site access | YouTube and X/Twitter scopes identify the chosen media. Optional HTTP and HTTPS access extends the same controls to direct public images and videos on other sites. |

All browser code is packaged locally. The separate Windows app runs the bundled download and media tools. For review, supply working Windows installation instructions, test media you have permission to share and the matching paired desktop release. Disclose access to URLs, website content, download information and user-initiated native processing accurately in the dashboard. Check the exact data categories shown there. Do not claim that addresses never leave the browser.
