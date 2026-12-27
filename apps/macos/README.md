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
team and the app group is declared. Set `DEVELOPMENT_TEAM` (and, if you change the bundle
prefix, `APP_GROUP` and `AmanaConfig.appGroup`) in `project.yml`, then regenerate. Without a
team the project builds (`CODE_SIGNING_ALLOWED=NO`) but the extension will not load.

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
