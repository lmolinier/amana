# Amana for macOS: the node in the Finder

A SwiftUI app and a **File Provider extension** (the mechanism of OneDrive, Nextcloud, iCloud
Drive): each Amana space shows up as a folder in the Finder's sidebar, files are downloaded when
opened, and what you write is uploaded to the node.

The extension talks to the node through `crates/ffi` (UniFFI bindings of `amana-client`), as an
authorized remote device: it works with a local or a remote node, whichever the ticket points to.

## Build

```sh
brew install xcodegen
cd apps/macos
./Scripts/build-rust.sh     # Rust library + Swift bindings into Generated/ (Xcode runs it too)
xcodegen generate           # Amana.xcodeproj
open Amana.xcodeproj
```

**Signing.** macOS loads a File Provider extension only if the app is signed with a developer
team and the app group is declared. The team is `JV4S7D5867`, the bundle identifiers are
`eu.molinier.amana.app` and `eu.molinier.amana.app.fileprovider`, and the app group is
`JV4S7D5867.eu.molinier.amana` (`APP_GROUP` in `project.yml`, `AmanaConfig.appGroup` in
`Shared/Config.swift`): it begins with the team, which macOS accepts for a Developer ID without a
provisioning profile. Without the certificate, build with `CODE_SIGNING_ALLOWED=NO`: the app runs
(it then keeps its accounts in `~/Library/Application Support/eu.molinier.amana/`) but the
extension will not load.

**Signed, notarized build** (the same script runs on CI and by hand):

```sh
TAG=v0.13.2 apps/macos/Scripts/release-macos.sh    # files in apps/macos/dist
```

It needs the *Developer ID Application* certificate of the team in a keychain, and to notarize,
either an App Store Connect API key (`NOTARY_KEY_PATH`, `NOTARY_KEY_ID`, `NOTARY_ISSUER`) or a
profile made by `xcrun notarytool store-credentials` (`NOTARY_PROFILE`). It signs the app, the
extension and the programs of `Contents/Helpers` (hardened runtime, secure timestamp), notarizes
and staples the app, then makes the disk image, which is signed, notarized and stapled too.

**GitHub secrets** (all five, or the build stays unsigned): `MACOS_CERTIFICATE_P12_BASE64`
(the certificate and its private key, exported as `.p12`, in base64), `MACOS_CERTIFICATE_PASSWORD`
(the password of that `.p12`), `NOTARY_KEY_P8_BASE64` (the API key `AuthKey_XXXX.p8`, in base64),
`NOTARY_KEY_ID` (its key id) and `NOTARY_ISSUER_ID` (the issuer id of App Store Connect).

**Earlier identifiers.** The app was first published as `fr.sentiens.amana.app` (group
`group.fr.sentiens.amana`). At its first launch, the new one copies the accounts, the keys and the
settings found there (or in `~/Library/Application Support/fr.sentiens.amana/`) and leaves the
originals alone.

## Use

1. Run the app and log in: the server (the web address of your node), your account and its
   passphrase. Under *Advanced*: the node's own address (`amana-peer:…`), or a code (a pairing
   code, or an invitation to create your account; a new account's recovery phrase is shown once).
2. Each account is a folder in the Finder's sidebar ("Amana", or "Amana (name)" for the next
   ones). The Mac keeps several accounts, each with a key of its own. *Log out* tells the node to
   forget this Mac and removes the folder. The logo opens the About window.

3. *Gallery* on an account's card opens its pictures, read like the web interface and the Android
   app: **Library** (by month), **Albums** (create, rename, delete; kept in `.albums/`),
   **Places** (a map, pictures taken close together grouped) and **People** (name a person), a
   search, and a viewer (zoom, arrows, details, videos). The thumbnails are the node's.

4. *This Mac as a node…* makes the Mac a node of the community, like `amana service install` does
   (a launchd agent, started at login, with the node programs shipped in the app): it hosts the
   other members' **encrypted** backups within a quota you set (it cannot read them), and keeps
   **full readable copies** of the spaces shared with it (*Copy here*). The window creates the
   node (passphrase, recovery phrase shown once, data folder of your choice), founds a community
   or answers an invitation (the fingerprint to tell the administrator is shown), admits new
   members, and shows what is hosted. The app is therefore **not sandboxed** (the Finder
   extension is).

An older install (one pasted ticket) becomes the first account on its own.

## What works

- Spaces as folders; browsing, opening (download from the swarm), creating and modifying files,
  creating folders, renaming and moving (inside a space), deleting, creating a space (new folder
  at the root).
- Changes made elsewhere appear within ~30 s (the sync anchor is the space's latest version).
- Read-only spaces (not owned) are shown read-only.

## Not yet

Renaming, moving and deleting a **space** itself (the node cannot do it yet), and moving a file
from one space to another (a copy and a delete: not offered). Files are not kept offline
("keep downloaded") beyond what the system caches.
