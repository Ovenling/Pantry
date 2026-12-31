# Send to Pantry

Send pages, links, displayed images, and selected text from Firefox or Chrome
to your local Pantry shelf. The toolbar popup chooses a saved or running shelf.
The default is **Main Shelf**. A send starts Pantry if needed and keeps the
browser focused.

Right-click to choose **Send link to Pantry**, **Send image to Pantry**, or
**Send selection to Pantry**. A linked image offers both the link and the
image. A video inside an `<a href>` link offers **Send link to Pantry** for
the enclosing link. The browser groups matching choices when more than one
applies.

Choose **Send page to Pantry** from the plain-page context menu or the
toolbar popup to save the current HTTP(S) URL.

Right-click sends show a brief toast with the result near the click or the
selected content. The toast scrolls with the page. When the page gives Pantry
no usable position, the toast appears in the lower-right corner. The toolbar
popup opens with a blank send status and shows progress and the result for
sends started there. **Saved** confirms that Pantry finished saving the item.

Use matching versions of the extension, native host, and desktop app. They all
use protocol version 2. Restart the daemon after an update. If confirmation
is lost, check the shelf before sending the item again.

The extension first reads the image in the clicked frame. When the browser
allows it, this works with signed-in pages and with `blob:` and `data:`
images. It sends the original bytes in chunks to the local host without
copying cookies or changing the clipboard. If only the displayed pixels
are readable, it sends a PNG snapshot. That fallback loses animation and
file metadata. If neither method is available, the app tries the original
HTTP(S) URL without browser credentials. Some cross-site and restricted
images therefore remain inaccessible. The transfer limit is 64 MiB.

Pantry keeps the original PNG, AVIF, JPEG XL, JPEG or WebP and its HTTP(S)
source when available. Temporary blob and inline URLs are not saved.
**Send link to Pantry** still saves a link, even if it points to an image.

## Desktop setup

Use Firefox 140 or newer or Google Chrome Stable. Install the corresponding
browser add-on separately.

### Windows x64

The per-user setup program installs Pantry and its native host together.
It registers the Firefox host automatically. For an unpacked Chrome build or
a release without a built-in Chrome ID, copy the ID from `chrome://extensions`
and run the following command in PowerShell, replacing `ID` with its value.

```powershell
& "$env:LOCALAPPDATA\Programs\Pantry\pantry-browser-host.exe" install --chrome-id ID
```

Registration writes manifests under `%LOCALAPPDATA%\ing.ovenl.pantry\NativeMessagingHosts`
and points the per-user Mozilla, Chrome and Chromium registry keys to them.
It permits only the specified extension identities. Uninstalling Pantry removes
the registrations it owns.

### Linux x86-64

With Nix, use the Pantry flake package. When the release cache is configured,
Nix can substitute the prebuilt desktop package from Cachix. For a source
install without Nix, use the [Pantry build prerequisites](../README.md#development-and-verification).
Build and install both programs to the same directory on your path.

```sh
cargo build --workspace --bins --release --locked
install -Dm755 target/release/pantry "$HOME/.local/bin/pantry"
install -Dm755 target/release/pantry-browser-host "$HOME/.local/bin/pantry-browser-host"
```

Run the per-user setup command from the installation you want the browsers to
use.

```sh
pantry-browser-host install
```

With release identities configured, the command registers Firefox under
`~/.mozilla/native-messaging-hosts` and Chrome under
`~/.config/google-chrome/NativeMessagingHosts`. If you load an unpacked Chrome build, get its ID
from `chrome://extensions` and run `pantry-browser-host install --chrome-id ID`.
Use the same flag with the assigned Chrome ID for pre-release packages that
have no store ID built in. Custom Chrome user-data directories can use the
generated Chrome manifest in their own `NativeMessagingHosts` directory.
Rerun manual registration after moving the installation or upgrading a Nix
profile, since the manifest records the absolute executable path.

With Home Manager, use `programs.pantry.browser.enable = true`. For an
unpacked or pre-release Chrome build, set
`programs.pantry.browser.chromeExtensionId` to the ID shown by Chrome.
Home Manager maintains the manifest paths on package upgrades.

Use `pantry-browser-host uninstall` to remove per-user registrations made
by the setup command, or disable the Home Manager option to remove
declarative registrations.

## Build the browser packages

Run either command from the project root. Both create unpacked Firefox and
Chrome extensions and two unsigned ZIPs from the same JavaScript and icons.

```sh
devenv shell -- python3 browser-extension/build.py --out result-browser
nix build .#browser-extensions
```

The Python build writes to `result-browser/`. Nix writes to
`result/share/pantry/browser-extensions/`.

| Browser | Load for development | Store upload |
| --- | --- | --- |
| Firefox | In `about:debugging`, choose **This Firefox → Load Temporary Add-on** and select `firefox/manifest.json`. | `send-to-pantry-firefox.zip` |
| Chrome | Enable developer mode at `chrome://extensions`, choose **Load unpacked** and select `chrome/`. | `send-to-pantry-chrome.zip` |

To run the JavaScript tests, use `devenv shell -- dev-test-browser`. To check the
packaged archives as well, use `nix build --no-link .#checks.x86_64-linux.browser`.

The host installer and Home Manager read the [browser identity file](../packaging/browser/identity.json).
Set `chromeId` to the assigned store ID when packaging for the Chrome Web Store.
For an unpacked extension, use its actual ID. Check the
[release scenarios](#release-checks) against the signed add-on and store build
before distribution.

## Troubleshooting

- If the popup cannot connect, install the desktop pair and run host setup.
  For an unpacked Chrome extension, check that its exact ID is registered.
- If the selected shelf is unavailable, choose a current shelf in the toolbar
  popup and send again.
- If the browser blocks image access, try opening the image in its own tab.
- If the browser cannot confirm a save, check the destination shelf before
  retrying.

## Data handling

The extension sends the content chosen by a capture command and the shelf
preference to the local Pantry host. Sending the current page reads its URL.
The toolbar popup reads shelf names and stores the destination in the current
browser profile. The extension uses temporary tab access to read selected images and show the result
in the page. After the first send on a page, it keeps the latest right-click
position in that page for toast placement. Pantry saves the captured item
locally. Image imports may include the source URL and its query string. The browser can opt in to private-window access. An item sent from
such a window is saved to the normal Pantry shelf.

## Native Messaging protocol

The extension sends one operation per invocation to `pantry-browser-host`.
The host checks the size of the frame, then forwards the request to
`pantry browser-request` on standard input. Pantry starts the daemon on
demand and routes imports through the shelf’s normal save worker. Each
message has a four-byte native-endian length followed by UTF-8 JSON.
The [shared protocol](../crates/pantry-browser/src/lib.rs) limits requests
to 16 MiB per JSON frame and replies to 1 MiB.

For image bytes the import item is `{"kind":"image-bytes","size":123,"url":null}`.
The optional URL is HTTP(S) metadata. The host requests each chunk by replying
with its byte offset, starting at zero. Each response is a base64 JSON string
representing 384 KiB of the file or the remaining bytes. The host forwards
the metadata and raw bytes to the CLI only after all chunks arrive. The last
reply confirms the save or reports an error.

Shelf discovery, imports and replies use protocol version 2. `shelf: null` represents the default. A string represents an explicit existing shelf name and uses Pantry’s current name validator.

```json
{"version":2,"operation":"list-shelves"}
```

```json
{"version":2,"operation":"import","shelf":"Work","item":{"kind":"text","text":"Selected text"}}
```

```json
{"version":2,"operation":"import","shelf":null,"item":{"kind":"link","url":"https://example.org/article"}}
```

```json
{"version":2,"operation":"import","shelf":"Work","item":{"kind":"image-url","url":"https://example.org/photo.webp"}}
```

A successful list returns `{"version":2,"status":"ok","shelves":["Main Shelf","Work"]}`. An import returns `{"version":2,"status":"saved"}` after the save worker confirms persistence. A rejected request returns `{"version":2,"status":"error","code":"missing-shelf"}` or the corresponding bounded error code. The extension explains the error without retrying the import.

## Release checks

Use temporary browser profiles and Pantry data with synthetic content.
Check Firefox 140 and the current Firefox and Chrome stable releases.

- Verify the extension ID and host registration on a fresh install, after
  an update and after removal. Check the browser’s permission prompts and
  private-window opt-in.
- Send Unicode text, a linked thumbnail as both a URL and an image, and
  a page URL. Check the context menu and toolbar popup separately.
- Send to a stopped shelf. Confirm the browser keeps focus and the item
  remains saved after restarting Pantry. Rename or delete the destination
  and verify that the next send reports the missing shelf.
- Check failed downloads, invalid frames, oversized inputs and storage
  errors. A lost reply must leave the user in control of any retry.
