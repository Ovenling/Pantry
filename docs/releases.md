# Pantry releases

GitHub Releases provides the x86-64 packages for Debian 13, Ubuntu 26.04 and Fedora 44.
Use the package that matches your distribution and release. For a downloaded DEB,
run `sudo apt install ./<file>.deb` with the actual filename. For an RPM, use
`sudo dnf install ./<file>.rpm`. The release manifest identifies each target,
source commit and package checksum. The SPDX SBOM describes the release source.

You can verify a downloaded package using `gh release verify-asset TAG FILE -R
OWNER/pantry` or check all downloaded files against `SHA256SUMS`.

GitHub provides the tagged application source as ZIP and tar.gz downloads.
These generated downloads are outside the release manifest and `SHA256SUMS`.

## Windows x64

Download `Pantry-VERSION-x64-setup.exe` from the same release as the
Linux packages. The installer is unsigned. Verify its SHA-256 against
`SHA256SUMS` or use `gh release verify-asset` before running it.

Setup installs Pantry in `%LOCALAPPDATA%\Programs\Pantry` for the current
account. The only Start entry is **Pantry Settings**. The optional desktop
shortcut also opens Settings. Setup leaves PATH unchanged. The wizard starts Pantry in the background
immediately. Use the tray icon or **Ctrl+Alt+P** to toggle Main Shelf.

Silent setup (`/S`) skips the immediate launch. Both modes register `pantry-launcher.exe --daemon` for
the current user's next sign-in. The daemon listens for configured shortcuts
without opening a window. Disable it in Windows **Startup apps** to opt out.
On the final screen, **Add a shortcut to the desktop** is checked by default. Upgrades restore a missing sign-in entry. Launching Pantry still starts it on demand.

Install the browser extensions separately. Setup registers the native host
for Firefox and, once its Chrome Web Store ID is configured in the release,
for Chrome and Chromium. For a locally loaded extension, replace
`EXTENSION_ID` with the ID displayed by the browser and run in PowerShell.

```powershell
$bin = Join-Path $env:LOCALAPPDATA 'Programs\Pantry'
& "$bin\pantry-browser-host.exe" install --chrome-id EXTENSION_ID
```

Before upgrading or uninstalling, right-click the tray icon and choose
**Quit Pantry**. Run the newer installer to upgrade in place. Remove Pantry through
**Settings → Apps → Installed apps**. Uninstall removes the application,
shortcuts, browser registrations and notification settings. By default,
uninstalling keeps your shelves and settings. Checking **Also permanently
delete all Pantry app data** removes everything in
`%LOCALAPPDATA%\ing.ovenl.pantry` and `%APPDATA%\ing.ovenl.pantry`,
including every shelf and its stored contents. Original files and folders
linked from shelves are kept. Upgrades and silent uninstalls keep your data.

### Build and verify the installer

On Linux, install the stable rustup toolchain and the `x86_64-pc-windows-gnu`
target. Run the following command at the repository root.

```sh
devenv --profile windows shell -- windows-installer
```

Alternatively, install the cross-toolchain, Python 3.11+ and NSIS dependencies
listed in the [Windows job](../.github/workflows/release.yml) and run
`bash packaging/windows/build.sh`. The output is
`Pantry-VERSION-x64-setup.exe` in `$CARGO_TARGET_DIR/windows` or
`target/windows` by default.

The Windows build downloads checksum-pinned libavif and dav1d sources,
builds the decoder with Meson, Ninja and CMake, and links it statically.
To reuse an existing build, set `OVENLING_AVIF_PREFIX` to the absolute
output directory of `bash packaging/windows/build-avif.sh DIRECTORY`.
Refresh `packaging/AVIF-NOTICES.txt` from the two upstream license files
when you update these libraries.

GitHub Actions checks the three executables' architecture, Windows subsystems
and DLL import names. Assembly verifies the installer checksum.

The manual PowerShell test checks installation, shortcuts, browser registration,
shelf persistence, in-place reinstallation and uninstallation. To run it,
use a disposable Windows account with the source checkout and installer.

```powershell
$version = '0.1.1'  # Set this to the installer version.
.\packaging\windows\check-installer.ps1 -Version $version -Installer ".\Pantry-$version-x64-setup.exe"
```

### Check Windows rendering

Use a test profile with a stopped daemon. Start `pantry.exe --daemon` with
`PANTRY_FRAME_PROFILE=1` and read its diagnostics while opening a shelf and
Settings from a second terminal. Check the adapter name or CPU fallback.
`PANTRY_RENDERER=cpu` forces software. For VM testing, `PANTRY_RENDERER=dx12`
also permits the Microsoft software D3D12 adapter. This exercises the same
presentation path but cannot measure hardware acceleration.

Add two text notes, resize the shelf over a contrasting background, and
check that the rounded corners reveal the desktop. Shift-drag the second
note before the first, hide and reopen the shelf, and verify the new order.
Check the displayed window directly. The viewport screenshot command
deliberately uses the CPU renderer for its image.

## Browser extensions

Each tagged release includes two unsigned extension ZIPs alongside the Linux
packages and Windows installer. Download `send-to-pantry-firefox.zip` and `send-to-pantry-chrome.zip` from GitHub
Releases. See the [browser guide](../browser-extension/README.md) for local
testing. The Firefox ZIP is an upload package. Permanent installation in
standard Firefox requires a Mozilla signature.

The release manifest and `SHA256SUMS` cover both archives. The assembly job
checks the ZIPs and excludes them from the Actions artifact used to transfer
the rest of the release. The publisher recreates them from the same commit,
verifies the original checksums and uploads them directly into the draft
before GitHub locks the release.

### Optional store updates

Both stores are **off by default**. The separate `browserUpdates.firefox`
and `browserUpdates.chrome` switches in [the release configuration](../.github/release.json)
are booleans. Keep them false until you want later tags to submit public updates.
A private GitHub repository can still publish a public browser extension.

1. Submit each first version manually in [Firefox Add-ons](https://extensionworkshop.com/documentation/publish/submitting-an-add-on/)
   and the [Chrome Web Store](https://developer.chrome.com/docs/webstore/publish).
   Fill out the store listings, including privacy details and instructions
   for testing with the desktop app. Wait for the first versions to be public.
2. For Firefox, keep the original add-on ID in
   [the identity file](../packaging/browser/identity.json). In the GitHub
   environment `firefox-addons`, set secrets `AMO_JWT_ISSUER` and
   `AMO_JWT_SECRET` from [Mozilla API credentials](https://addons.mozilla.org/en-US/developers/addon/api/key/).
   The workflow [adds a version](https://mozilla.github.io/addons-server/topics/api/addons.html#version-create)
   to the existing listing, inheriting its license. It never creates or edits a listing.
3. For Chrome, set `chromeId` in the identity file to this extension's item ID
   so the desktop host can authorize it. Enable the Chrome Web Store API and
   [link a service account to the publisher](https://developer.chrome.com/docs/webstore/service-accounts).
   Configure [GitHub OIDC federation](https://docs.github.com/en/actions/how-tos/secure-your-work/security-harden-deployments/oidc-in-google-cloud-platform)
   for the trusted repository and tagged release workflow. In the GitHub
   environment `chrome-web-store`, set variables `CWS_PUBLISHER_ID` (publisher ID),
   `CWS_WORKLOAD_IDENTITY_PROVIDER` (full provider resource name) and
   `CWS_SERVICE_ACCOUNT` (service account email). No Google key file is needed.
4. Restrict the environments to trusted release tags and consider required
   reviewers. Set the desired switch to true in a reviewed commit before
   tagging a **newer** version. The extension version follows the workspace
   version. The first manual release does not need these credentials.

Each enabled job runs only after the GitHub release succeeds. It downloads its
own ZIP from that release, verifies the digest, and submits it for review.
Approval and availability are controlled by each store. A failure leaves
the GitHub release intact. Check the affected store's dashboard before
rerunning just the failed job. Already published or pending versions are
skipped. Resolve conflicting drafts or rejected submissions manually.

## Linux login startup

The DEB and RPM start the user service with `graphical-session.target` in an
X11 or Wayland session. To opt out, run `systemctl --user mask ing.ovenl.pantry.service`.
Use `systemctl --user unmask ing.ovenl.pantry.service` to restore login startup.

## Install with Nix

The flake exposes a standalone package for NixOS and other systems running Nix.
On NixOS, you can install it in your profile or add its package output to
`environment.systemPackages`. To configure a per-user daemon and shelf
defaults, import `inputs.pantry.nixosModules.pantry` in NixOS or
`inputs.pantry.homeManagerModules.pantry` in Home Manager. Both expose
`programs.pantry.enable` and `programs.pantry.settings`. See the
[installation examples](../README.md#nixos-and-home-manager).

For a standalone user profile, run the following command.

```sh
nix profile add github:Ovenling/Pantry/v0.1.1#pantry
```

On GNOME Shell 50, install the separate `#gnome-shell-extension-pantry`
package and enable `ing.ovenl.pantry`. Home Manager can handle both with
`programs.pantry.gnome.enable`.

For a declarative setup, add the release flake as an input and use
`inputs.pantry.packages.${pkgs.stdenv.hostPlatform.system}.pantry` in
`environment.systemPackages` or `home.packages`. Commit your configuration's
`flake.lock` to record the exact revision and locked dependencies.

See [Install on NixOS](../README.md#install-on-nixos) for the flake input, installation steps and optional Ovenling Cachix configuration.

## Build and publish

1. Enable **Immutable releases** in the repository's GitHub settings.
   Restrict `v*` tags to trusted maintainers with a tag ruleset where available.
   The workflow uses the built-in `GITHUB_TOKEN` and checks immutability
   after publication.
2. Set the project and package versions consistently. Push a `vMAJOR.MINOR.PATCH`
   tag from a release-ready commit. The workflow verifies the tag and all draft
   assets before publication. GitHub then locks the tag and assets and creates
   a release attestation. Publish any fixes under a new version.
3. Cachix is optional. Set the Actions variable `CACHIX_CACHE` to the cache
   name to use it before the Nix flake check and build. For a private cache,
   set the Actions secret `CACHIX_READ_TOKEN` to a read-only token. Set
   `CACHIX_AUTH_TOKEN` to a write token to upload and pin the Nix
   outputs after the tag build. Cache failures do not block the release.

The Windows job passes its SHA-256 separately from the file. Assembly
checks the Windows installer, native packages and Nix outputs against the pinned
commit and version, then adds the SPDX inventory, manifest
and `SHA256SUMS`. Only the publish job has `contents: write`. It checks
the checksum list against the digest from assembly, verifies the exact
file set and checks every uploaded digest before publishing. It uses
`attestations: read` to verify the published release with `gh release verify`.

The publisher retries draft lookup and attestation verification if GitHub
needs time to show them. Each check allows up to two minutes of backoff.
It never retries release creation, uploads or publication automatically.

If an upload stops, rerun the failed publish job from the same run to reuse
the original files. The publisher fills in missing assets on a matching
draft. It refuses conflicting assets, prereleases, changed tags and already
published releases. If a final check fails after publication, verify the
existing release before preparing a new version.

## Third-party notices

After updating dependencies, refresh the Linux notices from the locked sources.
The release workflow checks this file. Windows setup generates its own notices.

```sh
cargo fetch --locked
python3 packaging/notices.py --linux packaging/THIRD-PARTY-NOTICES.txt
```

The GNOME Shell extension includes the MIT grant for Ovenling's code.
GNOME Shell retains its own GPL terms. See the
[GNOME extension license guidelines](https://gjs.guide/extensions/review-guidelines/review-guidelines.html).
