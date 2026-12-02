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

1. Run the app, copy "This Mac's key" and authorize it on the node:
   `amana remote authorize <key> --label mac`.
2. Paste the node's ticket (`amana net info`) and click "Add to the Finder".

## What works

- Spaces as folders; browsing, opening (download from the swarm), creating and modifying files,
  deleting, creating a space (new folder at the root).
- Changes made elsewhere appear within ~30 s (the sync anchor is the space's latest version).
- Read-only spaces (not owned) are shown read-only.

## Not yet

The remote protocol has no empty folders, rename or move: creating a folder inside a space,
renaming and moving fail with a sync error in the Finder. Uploading a file into a path creates
its folders. Deletion of a whole space is refused. Files are not kept offline ("keep downloaded")
beyond what the system caches.
