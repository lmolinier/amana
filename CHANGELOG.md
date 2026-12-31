# Changelog

## 0.13.2 — 2026-12-31

#### Added

- macOS: the app and the disk image are signed with a Developer ID, notarized by Apple and stapled: no more "unidentified developer" warning, and no `xattr` command to run.
- macOS: a menu bar icon, with the accounts (Gallery, open in the Finder), the state of the node, "Synchronize now" and "Quit".

#### Changed

- macOS: new identifiers (`eu.molinier.amana.app`, app group `JV4S7D5867.eu.molinier.amana`). The accounts, keys and settings saved under `fr.sentiens.amana` are copied at the first launch; the old folder is left untouched.
- macOS: the Finder extension and the node programs in `Contents/Helpers` are signed with the hardened runtime and a secure timestamp.
- GitHub releases: the notes hold only the section of the version, not the whole changelog.

#### Fixed

- macOS disk image: the chevrons are centered, and the selection of an icon stays inside the panel.

## 0.13.1 — 2026-12-29

#### Added

- macOS: the app comes as a disk image (`.dmg`) with a background and the claim of the app, next to the zip.

#### Fixed

- macOS: an app that is not signed cannot write in the app group folder, so the login failed when saving the key. The accounts and keys are then kept in `~/Library/Application Support/fr.sentiens.amana/`.

## 0.13.0 — 2026-12-28

#### Added

- macOS: several accounts, each with its own folder in the Finder; sign-in with server, account and passphrase (or with a node address and a code); an About window.
- macOS: the Gallery (library by month, albums, places on a map, people, search, viewer with videos), ported from the Android app.
- macOS: "This Mac as a node" — the Mac can create a community or join one, host encrypted backups of the others' spaces within a quota, and keep readable local copies of a space. The app is no longer sandboxed (its File Provider extension stays so) and embeds the `amana` and `amanad` programs.

#### Changed

- Release workflow: the release is published with what was built, even if a target (macOS) is missing.
- Android: the bundle carries the symbols of the native code (readable crash reports in the Play Console); the Play notes come from files in the repository.

## 0.12.4 — 2026-12-21

#### Changed

- Android: the app targets Android 16 (API 36), which the Play Store now requires.

#### Fixed

- Release workflow: the Google Play job no longer waits for the macOS app (whose runner is sometimes unavailable), so the bundle goes to internal testing as soon as the Android build is done.

## 0.12.3 — 2026-12-21

#### Added

- Release workflow: the signed bundle (`.aab`) is sent to the Google Play internal testing track, without any stored key (the job proves to Google that it runs for this repository). It runs once the repository variable `PLAY_RELEASE` is `true`.

## 0.12.2 — 2026-12-21

#### Added

- Play Store listing assets in `apps/android/store/` (texts in English and French, icon, feature graphic, screenshots of a demo node).

#### Changed

- Privacy policy: it names the application id `eu.molinier.amana` and gives a contact address.

## 0.12.1 — 2026-12-21

#### Fixed

- Release workflow: the signed Android build failed (the bundle task was given to Gradle as one name with a space), so the 0.12.0 release has no APK. This release has it, with the bundle (`.aab`) for the Play Store as an artifact of the run.

## 0.12.0 — 2026-12-21

#### Changed

- Android: **the application id is now `eu.molinier.amana`**, for the Play Store. It is another application for the phone: an install of an earlier version is not updated by this one, and the new one has no account (pair it again). The code keeps its namespace.
- Release workflow: a signed Android build also makes the bundle (`.aab`) that the Play Store takes, as the `android-bundle` artifact of the run.

#### Fixed

- Android: on the login page, the keyboard no longer moves the focus to the account field (what was typed in the server field, a pairing code for instance, went there), and the advanced part no longer closes while it is being typed in.

#### Added

- Site: a privacy policy page.

## 0.11.5 — 2026-12-18

#### Changed

- Android: **a video from the network starts once about five seconds are held**, and the app keeps twenty seconds read ahead of the position, so that it plays without stopping at once. The part of the bar that is held is grey. The line "File on this phone, hardware decoding" under the bar is gone.

#### Added

- Android: **a tap on the logo opens an "about" window**: the logo, the version of the app, what Amana is, and links to the source on GitHub (with its logo), to the notes of this version and to the licence. A build made without the release version takes the one of the workspace, no longer a fixed old number.

## 0.11.4 — 2026-12-18

#### Fixed

- Android: the green "ok" chips of the Backup tab have a dark variant (they were light on the dark theme). The full-screen viewer lets go of its worker thread and its picture decoder when it closes, and the gallery drops a typed search when its tab is left. Two connections made at once no longer bring back, after the ticket changed, the one made with the old ticket.

#### Changed

- Android: **a clean-up and a new layout**. The source is in packages (`core`, `gallery`, `backup`, `files`, `ui`) and `PhotoSync`, `Thumbs`, `Library` and `PhotosScreen` are split into files of one job each. `Accounts` no longer knows the backup nor the gallery, the documents provider shares the app's connection, the account is an explicit argument of the backup's functions, the place names are kept per account, every file is written whole or not at all, the caches are trimmed by one function (and the thumbnails' limit counts the micro previews too), work off the main thread goes through `Background`, and a counts or history read that ends late no longer overwrites a newer one. The reasons the system stopped a backup are translated, errors that were swallowed are logged, and an unreadable backup history is kept aside instead of being overwritten. Dead code is gone (an unused helper, a field, 20 strings, 6 colours, an icon, a setting nothing could switch on), the cards of the Backup tab and of the node's work use the shared card helpers, the grid's columns are kept by `GallerySettings`, the backup's notification opens the app by its launch intent (it no longer knows the activity), and the build uses the current Kotlin option for the JVM target. The README describes the three tabs and the account menu.

## 0.11.3 — 2026-12-17

#### Changed

- Android: **a video plays from its copy on the phone** when there is one (a backed-up video is usually still there), as a picture does: nothing is fetched from the node. Otherwise it is read by chunks as before.
- Android: **the player shows how the playing goes**: the part of the video already received (the lighter part of the bar, as on a video site), the seconds buffered ahead, the network's speed and the decoder in use (hardware or software, with the dropped frames). When the picture is stuck, the wheel says whether it waits for the network or for the phone's decoder.

- Daemon: **the bootstrap list is refreshed by the node**, not by `amanad`: `NetOptions::bootstrap` gives the URL, the key and the cache; the node uses the cached directory nodes at once, refreshes the list a day apart (ten minutes after a failure) and stops the refresh with the network. `amanad`'s `run` is split into functions (network options, accounts, web interface, stop).

#### Added

- The client says how far a file read by ranges is buffered (`Client::range_progress`: the parts held, the bytes the network has brought), and the mobile library passes it on.
- **An architecture test** (`apps/amana/tests/architecture.rs`) checks the dependency rule on the real graph: the domain depends on no adapter, only the node wires `store-fs`, the lower layers do not know the node, and the node embeds the rendezvous core without its server. The README's crate table lists the crates that were missing.

## 0.11.2 — 2026-12-17

#### Changed

- Android: **the Settings tab is gone**: what it kept (local copies, caches, Files app) is the **App settings** page of the account menu (top right), next to the accounts. The Security card, which only said where the keys are sealed, is gone too. Only Files, Gallery and Backup remain as tabs.
- Android: **the gallery's banner is on one line**: the four views (Library, Albums, Places, People) are pictograms in one segmented control, and **search is its last choice**: a magnifying glass that, on a tap, opens the text field to the left over the four views (which shrink) and brings up the keyboard. The cross empties the field, then folds the search back. The count sits on the title's line.
- Android: **the space is chosen in the account menu**, under the name of the account: one space at a time for the whole app, kept for each account. Files and the gallery show only that space, so the space chips of their tabs are gone, and so is the space name above the file list (the path starts at the first folder). If the gallery of the chosen space is switched off, the Gallery tab says so.
- Android: the settings are split. The account's card in the account menu (top right) shows three tiles of one look on one line: the **node** (how it is reached, then its latency as a number and a bar), the **photo backup** (lit or crossed out, it opens the Backup tab) and the **configuration**, which opens the account's own page (its galleries, the node's work, this phone's key for it). There is no second list of accounts in Settings.

## 0.11.1 — 2026-12-17

#### Fixed

- Android: **video no longer stutters**: the chunks after the one being played are fetched in the background (the player used to wait for the network at each chunk). The viewer plays videos with its own controls (play, position, jump bar) and a **full screen** button next to them, goes full screen by itself when the phone is turned on its side (and back when upright), and Back leaves the full screen.

## 0.11.0 — 2026-12-17

#### Added

- **Galleries to configure**, on Android (Settings → Gallery) and on the web (the Galleries button): each space has its own gallery, turned on or off with a switch, and a folder button to choose which folders it shows, as a tree (cards with a few pictures and an eye, like the backup's; the eye of a folder shows or hides it with its subfolders). All shown is the default. Kept on the phone or in the browser, nothing changes on the node.

#### Changed

- The **Photos** tab is now called **Gallery** (**Galerie** in French), on Android and on the web.

#### Fixed

- Android: the **gallery shows the videos** again (with their thumbnail and a play button; tapping plays it in the viewer, with its controls, **streamed by chunks**: it starts at once and a jump in it fetches only where it goes, with no wait for the whole file), and the **HEIC, AVIF and TIFF** pictures. They were dropped from the list because only picture extensions were kept.
- The node no longer runs out of memory when replicating a large library to a host that lacks many chunks: replication used to start one task per missing chunk (hundreds of thousands at once); it now keeps a few in flight and starts the next as each ends. On a node with a 420 MB cap this was killing the daemon every ~2 h.

## 0.10.10 — 2026-12-14

#### Added

- Android: in a **person**, each picture is **centred on the face** of that person (it was the middle of the picture, where a face in a group is often cut). A setting, in "Photos and storage", shows the face too: **a frame** or **the rest of the picture faded**.

## 0.10.9 — 2026-12-13

#### Added

- Node: a **`faces` index**, ready to be switched on and off by default (it sees people): it finds the faces of each picture and writes a vector per face in the space (`.index/faces/`), replicated like the other indexes. Modular: a detector (YuNet) and a recognizer behind two traits, with two engines, **SFace** (Apache 2.0, the default) and **ArcFace** (better, but its network is released for non-commercial research only). The models are not bundled: `AMANA_FACE_MODELS` names the folder with `yunet.onnx` and `sface.onnx` / `arcface.onnx`, `AMANA_FACE_ENGINE` picks the engine (`sface` or `arcface`); without the files the index is not offered. They run in the node itself (tract, a Rust runtime of ONNX: no native library). Changing the engine makes the records again. A grouping of the vectors into persons (average link) comes with it, in a small crate (`amana-faces`) the apps share.
- Android: a **People** tab in the photo gallery: the persons the node's face index found, shown like albums (the picture of the surest face as the cover, their pictures inside). Without the face index the tab says so. The cover is the face itself, centred, from a recent picture. A person can be **named** (⋯ menu), **merged** with another ("Same person as…"), and a wrongly recognised face can be **moved** to another person or **removed** ("Not a face"): these corrections are small files in the space (`.index/_user/faces/`), so they replicate and survive a re-analysis. The tab shows the 50 persons with the most pictures (a setting: 20 to 500; named persons are always shown). A library of more than 3000 faces is grouped on its 3000 surest.

## 0.10.8 — 2026-12-13

#### Added

- Android: **pull down** from the top of the photo library or of the file browser to read it again from the node.

#### Fixed

- Android: the photos are ordered by **the date they were taken**: the camera's date (EXIF) when the node has it, else a date found in the file name (`PXL_20261201_…`), else the file date, the least reliable. They were ordered by the file date, which is when the backup sent them: a video filmed on the 1st and sent late came before the pictures of the 9th.

## 0.10.7 — 2026-12-13

#### Changed

- Android: the file browser opens on the **last listing kept on the phone** (the folder and the names of the spaces) and asks the node for what changed meanwhile, instead of an empty screen with a wheel until the node answers (it took 9 seconds when its disk had to wake up). If the node does not answer, the kept listing stays on screen.
- Android: the wheel that says "loading" (picture in the viewer, lists, previews) is shown only after a second of waiting: most waits are shorter, and a wheel that flashes is noise.

## 0.10.6 — 2026-12-13

#### Added

- Android: a picture that is on the phone is **shown from the phone**, not downloaded. The app keeps which file of the phone is the copy of which picture of the node, by the hash of the content (`content_hash`): the backup notes it for each file it sends, and a picture backed up before is looked for when it is opened (the phone's files of the same size are hashed, the one with the same hash is kept). A file that is gone or changed is not trusted.
- Android: the settings are split into the usual ones (accounts, **photos and storage**: use the copy of the phone, size of the cache of downloaded photos, Files app, security) and the **advanced** ones (size and emptying of the caches of thumbnails, file previews and map tiles, the node's background work, the phone's key). The cache of downloaded photos, 200 MB until now, is 500 MB by default and goes up to 10 GB; the files used last are the ones kept.
- Client library: `hash_file`, the hash of a local file as the node writes it.

#### Changed

- Android: the video of a motion photo is extracted into the app's cache, no longer next to the picture.

## 0.10.5 — 2026-12-12

#### Changed

- A node keeps a **snapshot** of the versions of each space (`heads/<space>.snapshot`, rewritten every 1000 versions read or added). A start reads that one file and then only the versions that came after, instead of every version file: on a network disk, the 63 000 versions of a space that was backed up file by file kept the disk busy for many minutes at each start, and everything else with it (pictures that would not open). A snapshot that does not match the folder is ignored and the folder is read, as before.

## 0.10.4 — 2026-12-12

#### Added

- Web: files uploaded together make **one** version of the space, as on Android (`PUT /api/files/upload-many`): small files are sent in groups of up to 50 files or 64 MB, big ones alone, and a group that fails is sent file by file.
- Web: the details of a picture give the name of the city (`GET /api/photos/place`, from the list of cities the node carries), and a motion photo has a play button in the viewer that plays its video (`GET /api/photos/motion` finds it, `/api/files/stream?from=` serves it).

#### Changed

- A node under memory pressure lets the writers have the room before the garbage collection lists the chunks of another space, and before the host checks grow the set of chunks of a space.
- The file browser of the web page hides `.sheets` and `.index` as well as `.thumbnails` and `.albums`.
- Android: the code that read thumbnails and descriptions from the `.thumbnails` files of nodes older than the sheets is gone (the node still moves such spaces to sheets by itself).

## 0.10.3 — 2026-12-12

#### Changed

- Android: the play button of a motion photo is in the top bar of the viewer, next to share, instead of over the middle of the picture.

## 0.10.2 — 2026-12-12

#### Added

- Android: a **Share** button in the photo viewer (and in the menu of the file viewer): the picture goes to the app the person picks (messages, mail…), the original file, read from the node when the other app asks for it.
- Android: the details of a photo are read at a glance, in a few lines instead of a table: when it was taken (in the phone's language), where (the name of the place, and a small map), how big it is (pixels, megapixels, duration of a video, size of the file). The camera and its settings are one small muted line, since they are what one looks at least.
- A node answers `FilesPictureMeta`: the description of one picture (date, camera, exposure, position, size) from its thumbnail sheets. The Android details panel used to look for it in files that the sheets replaced, and showed only the size and the path.
- Android: the motion button of the photo viewer is a round play button over the picture.

#### Fixed

- Android: the "Play motion" button of motion photos was only in the file browser's viewer: the viewer of the Photos tab, where the pictures are looked at, did not have it. It has it now.

## 0.10.1 — 2026-12-12

#### Added

- Android: a motion photo (the JPEG with a short video on its end, which Pixel phones take) shows a "Play motion" button in the viewer; the video is read from the file the backup keeps whole.
- **A memory objective, and a control of the memory as a whole.** The daemon takes the memory it aims to stay within from `--memory-mb` (`AMANAD_MEMORY_MB`, `memory_mb` in the configuration file), else from the limit of its control group (a systemd `MemoryMax` or `MemoryHigh`, a container's limit) minus a margin (an eighth, at least 64 MB: what counts against the limit is the process's anonymous memory and that of the programs it starts, the files read are cache), else from half of the machine's memory, and says so at start. Everything big now draws on it: the big jobs (decoding a picture, ffmpeg) reserve their memory from one pool, half of the objective, before they start; the daemon measures what it really holds every second, and while it is over its objective the pool lets no new job in and the background work (thumbnails, indexes) waits between two batches, at most 30 seconds at a time. `amana memory` shows the objective, what is held and what is reserved. `AMANA_THUMBNAIL_MEMORY_MB` still sets the size of the pool.
- The memory objective also governs the opened-sheet and index caches (8% of it each, instead of 24 MB), the uploads (each reserves what cutting a file into chunks takes from the pool), and the maintenance (the integrity check and the packing wait a little while the node is over its objective, and so does the deletion of a space between two spaces it reads). `amana service install` takes `--memory-mb`.
- Android: a cell that shows an icon for want of a thumbnail asks for it again by itself (after 15 seconds, 45 seconds, 2 minutes, then every 5) for as long as it shows that picture, instead of only when the grid is redrawn.
- `amana jobs status` says why thumbnails and indexes could not be made: the most frequent reasons, each with a count and an example.

#### Fixed

- Thumbnails of JPEGs with megabytes of metadata before the picture (the portrait photos of Pixel phones carry a depth map there) were never made: the start of the file that was read to size the job stopped before the picture's header. It is now read again, longer, until the header is in it. A decoder that panics no longer takes its thread with it.
- Panoramas more than 16 384 pixels wide are no longer refused: what a picture costs to decode is its pixels, not its longest side, and the memory budget keeps the large ones one at a time.

## 0.10.0 — 2026-12-12

#### Changed

- **Files uploaded together make one version.** Each file sent made a version of the space, and a phone that backs up tens of thousands of photos made tens of thousands of versions, each to be read, replicated and kept (a deletion or a collection walks them all). A new request, `FilesPutMany`, puts several files in one version, all or nothing; the Android backup sends its small files (under 100 MB) fifty at a time, or 64 MB at a time, and falls back to one by one if a batch fails, to find the file at fault. Larger files still go alone. Older apps keep working: the single upload is unchanged. The versions already written stay.
- Android: the actions of the "Background work" card are tidier: "Build now" and "Pause all" side by side, and the three rebuilds behind a single "Rebuild an index…" menu.

#### Fixed

- **Deleting a space no longer stops the node from answering.** The deletion held the node's state and its writers while it walked the versions of every other space, which on a slow disk takes minutes: during that time the phones and the other nodes found the node unreachable. The walk is now made first with nothing held, through the index of reachable chunks the node keeps up to date (the same one the garbage collection uses); under the guard only what was written meanwhile is read.


## 0.9.13 — 2026-12-11

#### Fixed

- **Deleting a space no longer lists the chunks of every other space.** To keep what another space still uses, the deletion built the full list of that space's chunks (millions of identifiers for a large one); on a small machine it took the daemon over its memory limit, and the system killed it. The chunks are now struck off as the folders are read.
- Android: the backup keeps the processor and the Wi-Fi awake while it sends (with the screen off both slept, and a long upload crawled or stopped), and the backup settings have a "Background" tile that asks the system to leave the app out of battery saving. A pass stopped by the system now says why in its history (time limit, network lost, phone asleep…).

## 0.9.12 — 2026-12-11

#### Fixed

- Android: on a change of network, the connections under way are closed, so an upload or a download fails at once and is retried over the new network, instead of waiting for the silence of the old one to time out.

## 0.9.11 — 2026-12-11

#### Added

- **Thumbnails of videos, and of HEIC, AVIF and TIFF pictures.** They are made by `ffmpeg` (found
  in the `PATH`, or named by `AMANA_FFMPEG`; without it these files simply have no thumbnail and
  the daemon says so once). The program is stopped after 90 seconds or 640 MB, only reads the
  original through a local address that serves that one file in pieces (a video's index and first
  seconds, not the whole film), and may only use the `http` and `tcp` protocols. A video's
  description has its duration, date and place. The gallery of the web interface plays videos in
  place, with seeking (new `/api/files/stream`, which answers `Range`); the Android app shows them
  with a play mark and opens them with the system's player.
- **`amana memory` shows what the daemon keeps in memory**, cache by cache (chunks known to be
  reachable, versions read, tables of the packs, opened sheets), next to the memory the process
  uses, to find what makes a large node grow.

#### Fixed

- Android: going from the private network to mobile data (or back) no longer leaves the node out of reach: the app tells the connection about the change, which looks at its addresses again and reconnects over the new network.
- Android: a backup pass cut short by the system (time limit of a background job, network or Wi-Fi lost) goes on a minute later instead of waiting for the next scheduled pass; the pass of new photos no longer replaces the one the system would have put back in the queue.
- **A large picture no longer takes the daemon over its memory limit.** A JPEG is decoded straight
  to a fraction of its size (a 12 MP photo takes 11 MB instead of 58, a 108 MP one 38 MB instead of
  392, and half the time), and what the decoders may use at once is limited (96 MB, or
  `AMANA_THUMBNAIL_MEMORY_MB`): pictures wait for their turn according to what their header says
  they will take, instead of three of them decoding together.
- **Thumbnails are a third smaller** (the colours are kept at half the resolution), so sheets and
  what a phone downloads are lighter at the same quality.
- **A picture that cannot be decoded is not read and decoded again at every pass**, only after a
  restart of the daemon.
- **The list of reachable chunks takes about a third of the memory.** A space with millions of
  chunks kept every identifier twice (a set and a list, about 100 bytes a chunk, the cause of the
  daemon growing past its memory limit while the list was built); the identifiers are kept once
  and the lookup table holds positions only.
- **Reading a large history no longer blocks everything, and no longer copies it at each lookup.**
  The versions of a space were read from the disk under a lock shared by all the spaces, so a
  question about any space waited minutes behind the first read of a large one; there is one
  lock per space now. Finding one version by its hash copied the whole history (13 MB for a
  space of 58 000 versions) each time; it looks in what is kept, from the newest.
- **The garbage collection no longer holds four copies of the chunks of every version.** The
  lists were copied (once for the writers' guard, once for the owned chunks, once for the
  referenced ones); they are moved now, and the owned ones are only told apart when a cache cap
  or the hosts need them.

## 0.9.10 — 2026-12-10

The 0.9.9 release failed to build the Android app and published no APK; this one carries the same changes.

#### Added

- **The indexes can be started and followed.** The Maintenance page and the Android background
  work card show, for each space, how many pictures each index (places, facts, city names) has
  looked at and how many it has something to say about, with a progress bar. "Build now" starts
  the work at once, and "Rebuild" makes an index again from scratch. The same is available with
  `amana jobs index`, `amana jobs run` and `amana jobs rebuild <kind>`.

#### Fixed

- **Pictures backed up from Android now keep their GPS position.** Android removes the position
  from the pictures it hands to an app that has no access to the media location, so no place
  search and no map were possible. The app now asks for that access and reads the original.
  Pictures already backed up have to be sent again to get their position.

## 0.9.8 — 2026-12-10

#### Fixed

- **The daemon no longer spends its time re-reading the history of a large space.** A space with
  more than 50 000 versions (a photo backup) was read from disk again, version by version and
  signature by signature, at every synchronization, every `retention show` and every Finder
  poll: on the test node the synchronization thread used 8 minutes of CPU in 44, and
  `retention show` took over 20 minutes. The history is now kept in memory whatever its size
  (read in parallel the first time, and listed on disk only when it has changed), the chunks that
  retention keeps are brought up to date one new version at a time, and a version already
  checked by the store is not checked again at each walk. `retention show` now answers in half
  a second.
- The history of a space is no longer listed on disk after each new version: the numbers after
  the last one kept are looked for one by one. Garbage collection reuses the chunks already
  known instead of walking every version again, each space has its own lock for them, and the
  presence of a chunk is looked up in memory (packs) before the disk. The thumbnails of the web
  interface go through the same bounded threads as the other calls.
- **A host is no longer asked about every chunk of a space after each write.** Only the chunks
  found since the last check are asked about; every chunk is checked again every six hours and
  after a restart (a host may have lost some). The uploads of one member no longer wait for each
  other's disk operations: the quota is checked and the room reserved under a short lock, and
  the writing is done outside it. The bytes a hosted chunk frees are subtracted when it is
  deleted, instead of measuring the whole store again after each batch.
- **Thumbnail sheets are published in one version** (the sheets and their headers of a batch
  together) instead of two versions for each sheet, which is what made a photo library reach
  tens of thousands of versions. The index of the sheets is brought up to date by the write
  rather than read again from the disk, opened sheets are dropped least recently used first,
  and a sheet wanted by several requests is read once.
- The web interface remembers the list of pictures of a space until it has a new version, and the
  history it gives is the newest 500 versions unless `limit` says otherwise.
- **Android**: the Backup screen asks the node for the six pictures it shows instead of for the
  whole library (a new `FilesPicturesRecent` request; an older node still answers with its whole
  list), the files waiting for a backup are counted by the phone's media provider instead of
  listed, deleting a selection runs four at a time and goes on past a picture that cannot be
  deleted, and a micro-preview file cut short by a crash is repaired instead of making what is
  appended after it unreadable.
- **Android**: the gallery no longer compiles a regular expression and a calendar for each photo
  at each redraw (the month and the stem of a photo are worked out once), albums no longer
  rebuild a map of the whole library for each cell, the library is read again only if the space
  has a newer version, the background thumbnail loop stops looking at every file of the library
  every few seconds once it has them all, switching account or logging out no longer waits for a
  connection in progress, the connection indicator and the background work card no longer get
  stuck or poll twice after an account change or a quick return to the screen, and the backup
  notification no longer appears for a pass that ends at once.
- The Finder extension asks the node for the number of the newest version instead of for the
  whole history.

## 0.9.7 — 2026-12-09

#### Added

- **Background work in the Android app**: Settings shows what the node is doing (thumbnails,
  indexes, per space) and lets the administrator's account pause and resume each kind or all of
  it. The other accounts see their own work and cannot pause it.

#### Fixed

- **Full-size photos took ~16 s to open** when one of the peers the node lists was unreachable:
  a download waited for every peer's connection attempt to end. It now starts with the first
  peer that answers (the others get 400 ms), keeps the connections for the next files and
  leaves a peer that is down alone for a minute. About 1.5 s instead of 16 s on the test node.

## 0.9.6 — 2026-12-09

#### Added

- **Background work is visible and controllable on the daemon**: `amana jobs status` shows, per
  space, what the thumbnails and each index are doing (progress, failures, last run);
  `amana jobs pause|resume [kind]` stops a kind of work (or all of it) after the batch in
  progress and picks it up again. The same is in the web interface, under Maintenance →
  Background work. A pause lasts until it is lifted or the daemon restarts.
- **Foundations for gallery indexes** (places, events, search, people): the node that owns a
  space now computes, in the background and once the thumbnails exist, the records of each
  *index* that is on, and keeps them in the space under `.index/<kind>/<year>/<month>.rec` (a few
  files, replicated and encrypted like the thumbnails). Each record carries the version of the
  indexer, so a better model replaces only the older records; records of deleted pictures are
  removed. Settings live in `.index/config.json` (which indexes are on, their parameters), and
  corrections (a face merged or split, a place fixed) are kept apart in
  `.index/_user/<kind>/<id>.json`, one small file each, so that making an index again never loses
  them and two devices never overwrite each other. First indexer: `places` (GPS position and a
  5 km cell, for the map).
- **Places map in the Android gallery**: a new *Lieux* tab shows where the pictures were taken
  on an OpenStreetMap map (© OpenStreetMap contributors). Only the tiles in view are downloaded,
  by at most two connections, with an identifying User-Agent, and kept on the phone for two weeks
  (120 MB at most), as the tile usage policy asks; what the server of the tiles can learn is the
  area looked at, never the pictures. A world map from Natural Earth (public domain, 150 KB in the
  app) is drawn underneath, so the map shows at once and still works offline. Nearby pictures are
  grouped in a round thumbnail of one of them with their number, and the groups split as you zoom
  (pinch, drag, double-tap); tapping one opens its pictures. The app asks the node for the
  `places` index with a new remote request (`IndexRecords`, appended to the protocol, paged).

- **Search in the photo gallery** (Android): a field above the library finds pictures by date
  ("juin 2026", "14 juillet 2024", "2024", "12/06/2024", "noël"), by place ("Paris", "Tunisie":
  French or English, big cities also under their other names), by folder or file name, and by
  camera; every word must be found. The node works it out from its indexes, so the phone only
  sends the words (new remote request `Search`, appended to the protocol, paged).
- **Place names**: a new `geo` index names the place of each picture with a GPS position
  (nearest city of the 34 000 of GeoNames, its country, and the big city nearby, so that a
  picture taken in a suburb is found under "Paris" too), from a list inside the node: nothing is
  asked of any service. A `facts` index keeps the date taken and the camera of each picture
  apart from the thumbnails, so a search reads a few hundred kilobytes.

#### Changed

- **Thumbnails are kept in sheets, not in two files per picture**: `.sheets/<year>/<month>.sheet`
  holds the thumbnails and descriptions of a month (400 pictures at most, then `<month>-2`), with
  a small `.idx` header next to it. A library of ten thousand pictures was 15 000 files in one
  folder, and every one a disk access and a version of the space; it is now a few dozen. The
  thumbnails are 256 px (they were 512), so that a phone gets all of them before it asks; the
  node makes them in the background, newest first, as pictures come and when it starts. A space
  with the old `.thumbnails/` folder is moved to sheets by the node by itself, and the folder is
  removed in one step. The protocol and the apps are unchanged.

#### Fixed

- **A space with tens of thousands of versions no longer keeps the node busy and swollen**: the
  replication pass read and checked every version of the space (56 000 files on a network disk)
  at each turn only to find nothing had changed, and peers asking for the latest versions had
  the whole history read too. It now looks at the newest version first, and reads only the
  versions that are asked for.
- **Android: the full-screen photo is the original**, with pinch to zoom, double tap and drag,
  a wheel while it downloads (the thumbnail is small), and the neighbours' files fetched ahead.
  Zoomed in, the part on screen is decoded from the original at its own resolution (region
  decoding), so a 50-megapixel photo is sharp to the last pixel.
- **The node no longer swells to ~380 MB when a phone opens its photos**: a folder holding
  thousands of files (a flat `.thumbnails`) was decoded again for every file read in it, 96 times
  per batch on 8 threads. Opened folders are now kept (bounded, and only handed to a reader who
  holds the key they were sealed with); the same gallery now peaks near 90 MB.
- **Android: a picture the node has no thumbnail for shows a picture icon** in its cell instead
  of an empty one.

## 0.9.5 — 2026-12-08

#### Changed

- **Android: the backup settings are fuller and visual**: two tiles on top for how it travels
  (mobile data or Wi-Fi only, with their pictograms; only while charging or on battery too), then
  one compact card for where it goes (space, optional subfolder, the phone's folder, the date
  layout, as chips, with an example path), then the phone's folders at the foot of the same page,
  one card each with a few of its pictures and videos and a cloud (backed up) or crossed cloud
  (left out) to tap. Videos are always included: their switch is gone.
- **Android: the backup can run only at home**: a third tile, "Home", holds the backup until the
  phone is on the node's own network. The app tells the home network from the Internet by
  comparing the phone's Wi-Fi subnet with the private addresses in the node's ticket (a node
  reached at its public address through the router still counts as home). The account sheet and
  the link line now say "home network", "direct, Internet" or "relay".

## 0.9.4 — 2026-12-08

#### Changed

- **Android: the backup takes the folders you choose**: the backup settings list the phone's picture
  folders (Camera, Screenshots, chat apps…) with a box each. A new backup takes the Camera folder
  only; one that already ran keeps taking everything until you choose. A newly ticked folder is
  caught up on the next pass.

- **Android: the photo gallery loads fast**: the node lists pictures page by page (`FilesPictures`,
  appended to the protocol: update the node and the phone together), so a large library no longer
  overflows the 4 MiB message limit. The list is kept on the phone and shown at once while it
  refreshes. Thumbnails load newest-first from a memory and disk cache, with prefetch, and the
  client reuses its session between requests.
- **Android: thumbnails travel grouped and small**: the node answers up to 96 thumbnails in one
  message (`FilesThumbnails`, appended to the protocol), shrunk to 256 px JPEG (about 9 KB each
  instead of 40). The phone keeps a tiny preview of every picture to fill the grid at once,
  prefetches ahead of the scroll, and loads the whole library in the background (on Wi-Fi only,
  unless the `preload_mobile` setting is on). The grid zooms from 2 to 8 columns by pinching.
- **Android: a clearer timeline and selection**: months with their counts, a scrubber like Memories or Google
  Photos: holding it opens a rail with a dot per month and a label per year, the grid snaps to the
  start of the month under the finger, with a bubble and a tick, a "Select" mode with a bottom action bar, and an album picker with covers and counts.

- **Android: Files looks like a file explorer, with previews**: a flat list with a coloured badge per
  kind of file, a tappable path (one segment per folder), sort by name, date or size, and a count.
  A tap opens the file inside the app: pictures (pinch or double tap to zoom, swipe to the next),
  text, PDF, video and sound; "Open with…" stays in the menu. Pictures show their thumbnail in the
  list.

- **Android: the photo grid zooms**: pinch to show from 2 to 8 pictures per row (kept for next time).
  A thumbnail is now kept in memory at the size of the cell it was asked for, so one made small
  for the file list is no longer reused, blurred, in the grid.

#### Fixed

- Android: the loading screens show a centred spinner, without a label.
- Android: a crash in the thumbnail cache trim ("Comparison method violates its general contract").

## 0.9.3 — 2026-12-08

#### Changed

- **Android: the account sheet shows a card for the account in use**: its node's state, the route
  (direct or relay) and the latency, and the photo backup, live while a pass runs (progress by
  volume, speed, file). The other accounts show their backup state.

## 0.9.2 — 2026-12-08

#### Changed

- **Android: the link with the node is shown on the account's mark**, a green, orange or red dot
  (top bar and account sheet, where the way and the round trip are told), instead of a line in the
  Backup tab.

#### Fixed

- **Android: the backup's progress bar follows the volume, not the number of files.** A long video
  moves it as it travels, instead of one photo and one video weighing the same. The notification
  does the same.

- **Android: one photo backup pass per account at a time.** The clock, a new photo, the button and
  the end of a pause each started their own pass, so two ran together: the same files uploaded
  twice and a progress screen that flipped between the two passes.

## 0.9.1 — 2026-12-08

#### Fixed

- **Android: the photo backup no longer slows the phone down with long videos.** A file is read
  where it is instead of being copied to the cache first (which wrote it to the flash twice), and
  a file of 100 MB or more is uploaded alone, the others four at a time.

## 0.9.0 — 2026-12-07

#### Added

- **Node: log in to an account from a new device with its name and passphrase**, as an alternative
  to a pairing code (`RemoteRequest::Login`). Guesses are counted per device key and per account.
  Any key may now open the control channel; it can do nothing but pair, enroll or log in until the
  node knows it.
- **Node: a secret of its own for each device.** A device gives the node a random 256-bit secret
  (`DeviceSlot`); the node keeps the account's seed encrypted with it, in
  `device-slots/<device>.slot`. After a restart the device unlocks its account with that secret
  (`UnlockWithSecret`), with no passphrase on the device. Removing the device from the node
  (`amana remote revoke`) removes its slot. The vault and the passphrase are unchanged.
- **Web: `/.well-known/amana`** tells the node's `amana-peer:` ticket from its web address, without
  a session (it opens nothing: the node still refuses devices it does not know). With it, the
  Android app logs in from a domain name or `host:port`; the `amana-peer:` address still works.
- **Node: a device can log out** (`RemoteRequest::Logout`): the node forgets the device and its
  unlock secret, as if its owner had removed it.
- **Android: several accounts, with log in and log out.** The phone keeps its accounts itself
  (several nodes or several accounts of one node), with a key of its own for each; it asks for one
  when it has none. A new account is added with the node's address and the account's name and
  passphrase, a pairing code, an invitation, or a QR code. The passphrase is never stored: the phone
  gives the node a random secret (sealed on the phone by the Android Keystore) that unlocks the
  account after a restart. Switch between accounts in Settings; log out tells the node to forget the
  phone.
- **Android: a classic account experience.** A full-screen login page (brand logo, animated
  background, server field, passphrase with an eye, a QR button, "Advanced" for the node address
  and pairing code); an account chip at the top right opens a sheet to switch account, add one or
  log out. Each account has its own photo backup, configured from the Backup tab while it is the
  one in use, which keeps running in the background for every account (own settings, history,
  progress and notification). The thumbnail and original caches are kept per account.
  Under the hood: `ComponentActivity` with the back dispatcher and the activity result API (the
  deprecated calls are gone), a call made for an account is never made on another after a switch,
  the accounts file is read once and keeps a last good copy, the dark mode applies at once,
  labels for screen readers, 48 dp touch targets and autofill hints on the login page.
- **Android: groundwork for translation and view models.** The words of the login page, the
  account sheet, the logout, Settings, the dialogs and the connection errors are in
  `res/values/strings.xml` (English) with a French translation in `res/values-fr/`; `UiText` lets
  code without a screen say what to tell in the phone's language. The tab, the login page and the
  login itself live in view models (`MainViewModel`, `LoginViewModel`): a login in progress
  survives the activity being recreated. The Backup, Files and Photos tabs, the documents provider
  and the backup notification are now moved too: the whole app is in English and French.
- **Android: the phone's keys are sealed by its secure hardware.** The device key of each account
  is no longer a plain file: its 32 bytes are encrypted by an Android Keystore key (in the
  StrongBox security chip when the phone has one, else in the trusted execution environment) and
  only held in memory while a connection is made. A key written by an earlier version is sealed
  the first time it is read. `amana-ffi` takes the key as bytes (`generate_device_key`, and `key`
  in place of `key_path` in `device_public_key`, `pair`, `login`, `enroll`, `unlock_account`,
  `diagnose` and `AmanaClient::connect`/`connect_unlocking`); `ClientKey::from_bytes`/`to_bytes`
  are new. Settings, Security says where the keys live (secure chip, secure hardware or software).
- **CLI and web: see and remove a device's unlock key.** `amana remote list` and the Devices page
  say, for each device, whether it has an unlock key and since when. `amana remote revoke <key>
  --unlock-key` and the page's "Remove unlock key" take away only that key: the device stays, and
  the account asks for its passphrase again after the next restart. A wrong login is recorded in
  the account's events ("login refused: wrong passphrase"), as the unlocks by a device are.

## 0.8.8 — 2026-12-07

#### Added

- **Android: pause the backup.** The pause button, on the progress of the Backup page, stops it for 15 minutes, 1, 3, 8 or
  24 hours, until you resume it, or for any number of hours. A pass under way ends once the files
  in flight are sent, and a pass starts by itself when the time is up; the same button, as a play sign, resumes at once.

#### Changed

- **Android: the backup settings have a page of their own.** A gear button on the progress opens
  it (back up on or off, destination, mobile data, videos); the back arrow or the back key
  returns to the Backup page, which keeps to the progress, the recent files and the history. The
  pause button sits beside the gear.

#### Fixed

- **Compaction no longer drops chunks it could not read.** A read error in a pack (a network disk
  that blinks) was taken for a damaged chunk: the pack was deleted and its chunks, still listed,
  could no longer be read. The pack is now left as it is and tried again at the next pass
  (`amana pack` says how many were left alone).
- **Thumbnails cannot fill the memory of a small machine.** A picture whose side is over 16 384
  pixels is refused before it is decoded, pictures of more than 16 megapixels are decoded one at a
  time, and a picture is shrunk before it is turned upright instead of after (a rotated copy of
  the full picture doubled the cost).
- **Garbage collection holds the writers back for less time.** The chunk store is listed before the
  writers are stopped, and the calls to the hosts are made once they are let go.
- **A panic no longer ends a background thread for good.** Synchronization, maintenance, limits,
  route publication and the daily usage sample cut the round short, log it, and carry on; they
  used to stop silently, leaving a node that looked healthy with replication or maintenance dead.
- **The node no longer piles up threads on a slow disk.** Its disk calls run on blocking threads,
  one per request in flight; on a network share each waited on the disk and opened another thread
  (23 seen on a 2-core machine), each with a heap of its own. They are now capped at 32 and the
  other requests wait their turn. The thumbnails are made by three threads that live as long as the
  node, instead of new ones for each batch.
- **The node stops within 20 seconds.** A stuck connection or disk call can no longer keep a
  stopping node alive until the service manager kills it.
- **A burst of changes makes one batch of hooks, not thousands.** Events beyond a cap are
  collapsed into a single rescan.
- **A failed listing no longer stops the scrub as if it were done**, and a failed measure of the
  stored bytes keeps the last figure instead of counting zero (which switched the quota off).
- **Limits on the network and web side.** At most 32 streams and 16 MiB of window per connection;
  the web interface caps its concurrent uploads, downloads and verifications.
- **Writing a batch of chunks holds the pack lock for less time.**
- **The thumbnail folder no longer grows without end.** New thumbnails and descriptions go in 256
  folders named after the first two characters of the hash (`.thumbnails/ab/<hash>.jpg`), so no
  listing, and no sync of the space, carries tens of thousands of names in one folder. Those made
  before are left where they are (moving them would be one version of the space each) and are
  still read, by the node, the web gallery and the Android app.
- **The history of a space is read once.** The versions already read are kept in memory; only the
  new ones are read from the disk. Listing the history, looking for a version and the retention
  check no longer read every file each time (one round trip each on a network disk).
- **Garbage collection holds the writers back for even less time.** The versions of every space are
  walked before the writers are stopped; once they are, only the spaces that changed since are
  walked again.
- **Reading a packed chunk no longer takes the write lock of the packs** to note that it was used,
  nor looks at the disk for it.
- **Android: "Recently backed up" follows the pass.** It shows the files as they are sent, not only
  when the pass ends.
- **Android: the upload speed counts from the moment the bytes start to flow** (over the last 10
  seconds), not from the first file, so the time spent reading files and asking the node no longer
  lowers it.
- **Android: no empty box** where "Recently backed up" goes when there is nothing to list yet.

## 0.8.7 — 2026-12-06

#### Fixed

- **Android: the backup keeps going with the screen off.** A pass now runs as a foreground job
  with a notification ("Backing up your photos"), so the system no longer stops it after a few
  minutes or when the phone goes to sleep.
- **Android: the progress adds up the files that travel together.** The amount sent and the speed
  count the bytes of all the uploads in flight as they leave, not only those of finished files,
  and the page lists the files being sent.

## 0.8.6 — 2026-12-06

#### Changed

- **Thumbnails come much sooner after a backup.** The node made them one at a time and, at each
  batch of new pictures, walked the whole space again. It now looks only at the pictures that were
  just added (the full look stays for the start, a rescan, a deletion or a move) and makes three
  thumbnails at once. In the Android app, "Recently backed up" shows the phone's own thumbnail of
  the pictures it just sent, without waiting for the node's.

- **Android: the photo backup sends four files at a time.** One file at a time left the link idle
  while the phone and the node each waited on their own round trips (about 3 s a file for photos of
  4 MB, where the node alone takes 1 s). On the same test, 12 photos took 1 min 27 s instead of
  3 min 21 s. The progress mark still only moves past files that are all done.

## 0.8.5 — 2026-12-06

#### Changed

- **Android: the photo backup is one page.** The Backup tab now holds everything, in the order
  people look for it: how it is doing (one sentence, one bar and the one thing to do about it:
  turn on, allow photo access, try again, use mobile data this time, back up now), then the
  settings (on or off, which space, mobile data, videos), then the recent activity. When all is well
  the status is a green check. A line under the status always shows the state of the link to the
  node (green dot "Connected to your node · direct · 19 ms", or a red dot with the reason), and the
  "Recently backed up" lists the newest files on the node with a thumbnail, name, date and size
  (tap to open). The
  upload speed is shown while sending and in the last upload and each recent activity. The settings left the Settings tab, which keeps only the connection
  to the node, and the connection test card of 0.8.3 is gone (the daemon still lists its clients and
  their paths in `amana net info`).
  Messages say what is wrong and what to do ("The node does not recognise this phone. Connect it
  again in Settings.", "The space “photos” is read-only for you. Choose a space you own.") with the
  raw error kept in the details of the pass. "Back up to" lists the spaces you own instead of a free
  text field.

## 0.8.4 — 2026-12-06

#### Changed

- **Uploads are several times faster when the data is on a network disk** (CIFS, NFS), which is
  where the time went, not in the LAN: a store makes each chunk durable (a sync) before
  acknowledging it, a few hundred milliseconds each on a network share, and chunks were written one
  after the other. They are now written by 16 threads while the next ones are cut and sealed (the
  file is still acknowledged only once all its chunks are stored, so durability is unchanged), and
  the folders of the path of a new version are stored together. Measured on the test VM, whose
  data is on the box's CIFS share: 7 MiB/s became 25-30 MiB/s for a large file.
- **Publishing a version no longer lists the folder of versions.** The newest version of a space
  is kept in memory (and checked against the next number on disk), where finding it listed every
  version of the space twice per file added: 7,000 entries after a photo backup, so each photo
  became slower than the one before on a network disk.

## 0.8.3 — 2026-12-05

#### Added

- **Connection diagnostics, in the app and in the daemon.** The Android settings have a
  "Connection diagnostics" card: the network the phone is on, the addresses and relay in the
  node's ticket, the relay the app uses and whether it accepts it, the path taken (direct address
  or relay, with its round-trip time) and the last connections, including those of the photo
  backup in the background. The daemon keeps, for each control connection (phones, command lines),
  the path the transport really uses, how many requests it made and whether its key was accepted
  (a refusal used to be logged at debug level only); `amana net info` prints them, and the state
  of the link to the relay (connected, refused with the reason, or the last error). The paths come
  from the transport, so they are right behind a reverse proxy, which only shows its own address.

## 0.8.2 — 2026-12-05

#### Added

- **Android: the app reaches the node through its relay when no direct path exists** (mobile
  data: the phone cannot punch through the box's NAT, and UDP to the node's port may not even
  arrive). A device authorized on the node itself asks for the relay once (new `RelayInfo`
  request, answered only to those devices, since the reply carries the node's relay token), the
  app keeps it and uses it at every connection. Devices of other accounts do not get it.

## 0.8.1 — 2026-12-05

#### Fixed

- **Android: the photo backup stalled after a few files** (`network: timeout`), on a phone and on
  the emulator, on Wi-Fi, while the same node answered other clients at full speed. Cause: the
  Wi-Fi interface cannot do the checksum offload that UDP segmentation offload (GSO, several
  packets in one `sendmsg`) needs, so the kernel refuses such sends (`EIO`). The UDP library
  gives GSO up after the first refusal, but iroh had copied "how many packets per send" when the
  connection was created and went on building batches of up to 10 packets, every one refused:
  the packets never left the phone, and each retransmission was refused again. Fixed by iroh
  1.6.0, which reads the limit at each send; Amana now uses it. No GSO is turned off: where it
  works (a node on a wired network) it stays.
- **An upload cut halfway was published as a complete file.** When the connection stalled or was
  lost during an upload, the node took the cut for the end of the file and published the part it
  had (often 0 bytes). It now fails the upload and publishes nothing. Downloads share the fix.
- **A stalled upload held up every other writer** (up to the 60 s stall timeout): the node read the
  file from the network while holding its write lock. It now stores the chunks outside that lock
  and takes it only to publish the version. Garbage collection, deletion of a space and rotation
  of keys still wait for the uploads in progress, so they cannot delete chunks no version refers
  to yet.

## 0.8.0 — 2026-12-05

#### Added

- **Android: follow the photo backup** (new *Backup* tab): the pass that is running (file, count,
  amount uploaded), what waits for the next one, and the history of the passes (uploaded, already
  on the node, skipped, failed and why, what started each, how long, how much), with the files of
  each. Repeated identical failures are one line.
- **An administrator can be appointed**: `amana community promote <community> <member>` (and
  *Make admin* in the web interface), reserved to the founder, prints the update the other members
  import. The library existed; nothing exposed it.
- **An administrator can be demoted**: `amana community demote <community> <member>` (and *Remove
  admin* in the web interface), reserved to the founder, who is always an administrator (a
  community never has none). The member stays; from the date of the demotion they can no longer
  invite, admit or remove, and what they did before stays valid. Like promotions and removals, the
  update is imported by the other members. Rosters that hold a demotion are not understood by a
  node of an older version. The state stored by a build from before this change (never released) is
  not read any more; the way to migrate a stored state is kept and documented (`read_state`).
- **Deleting a space deletes everything**: `amana space delete <space> --confirm <space>` (and
  *Delete space* in the web interface) removes the space, its versions and its data here, then at
  every reachable host (its versions and chunks, through a new `DropSpace` request, appended to the
  host protocol: older hosts keep the data until `amana gc --hosted`). What another of your spaces
  shares is kept. A host that could not be reached is named.
- **Maintenance in the web interface** (new *Maintenance* page): integrity check, cleaning (with
  preview and hosts), packing, retention, speeds and time windows.
- **The web interface does the whole life of a space and a community**: it shows your identity and
  accepts a grant (Receive a space), downloads a full copy of a shared space, adds a peer (ticket or
  member), joins a community, admits someone (after checking their fingerprint), and exports or
  imports the roster. Until now these were command-line only.
- **Fixed**: a community refusal (not an administrator, unknown member, bad invitation…) is
  reported as such (403, 404, 400) instead of an internal error (500).
- **The web interface creates communities** and invites to them (administrators).
- **The web interface can remove**: a space shared with you (the owner keeps the data), a peer, a
  community (leave it), and, for an administrator, a member of a community (the update the other
  members import is shown); `amana space forget` and `amana community leave` do the first and third
  from the command line. The control socket can also be set (`socket` in the configuration file).
- **The data directory is a setting**: `data_dir = "/var/lib/amana"` in the configuration file
  (`~/.config/amana/amanad.toml` or `/etc/amana/amanad.toml`; the file is now also looked for
  there when it is not in the data directory). `amana` reads it too, so it finds the daemon
  without `AMANA_DATA_DIR`. The flag and the variable still win.
- **Catching up on the past**: `amana rescan` makes the thumbnails and the plugins look at every
  file again (missing thumbnails are made), and the daemon does it by itself after each integrity
  check. A plugin can be told about the files that already exist: `replay = true` in its settings
  (once, the first time it runs) or the `replay` request (whenever it wants). Only current files
  are replayed.

- **Web: accounts are managed from the page.** The administrator sets an account's quotas
  (storage, offered to each member, hosted in total), deletes an account (its name typed again) or
  cancels an unused invitation. An invitation is a QR code and a link: opening it fills in the
  sign-up form (the code is in the link's fragment, never sent to the server), and the key of a
  first device is now optional there: without it the person signs in on the web page and
  connects their phone afterwards. The Android app can create the account itself from the same
  QR code: it asks for a passphrase, shows the recovery phrase once and connects the phone.

#### Fixed

- **A data directory on a network share works** (CIFS without Unix extensions, FAT): versions were
  published with a hard link, which these file systems refuse, so no new version could be written
  (`head store error: Permission denied`). A rename is used when there is no hard link.
- **A promotion in the same second as the admission** was silently ignored; it now takes effect.
- **A file whose data cannot be reached says so**: instead of `chunk not found: <hash>` (and an
  "internal error" on the web), the message is "the data of this file is not available right now:
  the devices that hold it cannot be reached, or their copy is damaged. Try again later" (HTTP 503,
  code `unavailable`). The web page shows it when a photo does not open, and a download link first
  checks that the file can be read, then shows the message instead of the browser's bare "failed".
- Pairing: the QR code leaves the page once a device used it, and the scanner of the Android app
  follows the phone's orientation instead of staying in landscape.

## 0.7.0 — 2026-12-04

#### Added

- **Connect a phone with a pairing code**: the web page (Devices, "Connect a phone") or
  `amana remote pair` gives a single-use code, shown as a QR code and as text; scanned (or pasted) in the Android app, it authorizes the phone
  for that account and carries the node's key, so the app talks to that node only. No key to copy
  and nothing to type on the node. The app can also unlock the account after a node restart.
  The remote protocol gains `Pair`/`Paired` (appended).

#### Fixed

- **Android documents provider no longer loses a save silently**: when the app closes a file, the
  upload is tried up to three times, and a message tells the user if the change could not be kept.
- **Web albums no longer undo another device's change**: renaming, adding, removing or choosing a
  cover now starts from the album as the node holds it, like the Android app, instead of writing back
  the copy the page loaded earlier.
- **Chunks and packs survive a power cut**: the directory is now flushed after a chunk or a pack is
  renamed into place (a chunk acknowledged to the owner could vanish with its directory entry), and
  a failed compaction no longer leaves chunks unreadable until the next restart.
- Errors reaching the apps are classified by the start of the node's message, not by words found
  anywhere in it (a file called `locked.txt` was reported as "not authorized").
- Android: a thumbnail asked for twice at once could be stored damaged; a slow answer could replace
  the screen of a newer request; temporary files of the Files app were left behind; turning the
  phone no longer rebuilds the screen; a photo folder named with a leading dot can no longer land in
  the hidden folders of a space; saving into a read-only space is refused instead of silently lost.
- The web login throttle no longer remembers every account name it is ever given.
- Maintenance: a corrupted chunk that cannot be deleted is reported instead of counted as repaired,
  and the state of the checks is no longer lost without a trace when it cannot be saved or read.
- Android: photo backup is no longer stopped for good by one file that cannot be read; thumbnails
  the node did not have yet are asked for again after a few minutes; the caches of thumbnails and
  pictures are bounded; changing an album starts from what the node has now, so a change made
  meanwhile from the web interface or another phone is not undone.

### Changed (robustness)

- **A panic in one thread no longer makes the node stop answering.** The locks protecting the state
  were "poisoned" by a panic in any thread that held one, and every later call then panicked too;
  they now stay usable (`LockExt` in `amana-shared-kernel`), which suits a daemon meant to run on a
  small device.

- The state of the node is written to disk without holding the lock that readers need: the web
  interface and the network no longer wait for the `fsync` of a change they have nothing to do
  with. Writes keep their order, and an older state never overwrites a newer one.
- The tasks of the incoming connections are stopped with the network instead of lingering.

### Security

- **Dependencies with known vulnerabilities updated**: `ed25519-dalek` 3 and `hpke` 0.15 (which drop
  the vulnerable `curve25519-dalek` 4.1 and `crypto-bigint` 0.5), `curve25519-dalek` 5.1. The sealed
  envelope format is unchanged (opened both ways with the old and the new `hpke`). CI now runs
  `cargo audit` on every push and every week.
- **Directory nodes**: the limit per address now applies (the address of the caller was not
  passed on), and a member that has been silent for an hour is forgotten instead of thirty days: a
  flood of keys made for the occasion no longer keeps the table full.
- **Enrollment**: wrong codes are counted per client key (node) and per address (web), no longer
  in one counter for everybody, which let any stranger stop all enrollments for ten minutes.
- **Web behind a reverse proxy**: the limits on failed sign-ins and codes use the client address the
  proxy gives in `X-Forwarded-For` (read only from a proxy on the same machine) instead of the
  proxy's own, which made eight failures from anyone lock everybody out.
- **External plugins work on the administrator's spaces only.** They used to be attached to every
  family account too, and read the files of any account having a space of the same name. A plugin
  now needs `family_accounts = true` to do that (see `docs/plugins.md`).
- A plugin's output is read with a limit on the size of a line and a bounded queue.
- Frames are read into a buffer that grows with what arrives, instead of one allocated from the
  announced size (up to 4 MiB per stalled stream); the local control socket serves at most 128
  connections at once; presence proofs, which read a whole chunk, run at most four at a time.

## Added

- **Hooks**: a node reports every change in its files (added, removed, moved, versions arriving
  from another device) to registered hooks, on a thread of its own and never on the path of the
  write. Delivery is at least once; after a restart a hook is told to look at everything.
- **Thumbnails and metadata of pictures**: a built-in hook keeps, in each space the node owns, a
  hidden folder `.thumbnails/` with a small JPEG and a description (date taken, camera, lens,
  exposure, size, GPS from the EXIF data) per picture, named after the content: they are generated
  when a picture is added, removed when it is deleted, encrypted and replicated with the space.
  `--no-thumbnails` turns it off.
- **External plugins**: programs declared in `plugins.toml`, with the spaces they may work on, that
  the daemon tells what changed and that list, read, write and remove files of those spaces, in
  lines of JSON over their standard input and output (`file-events/1`, see `docs/plugins.md`).
- File listings carry the hash of the content of each file.
- **Albums** in the Photos gallery: a collection of pictures kept as a small file in the space
  (`.albums/`), so it follows the space (encrypted, synchronized, visible to its readers); the
  pictures are referred to by content, a renamed picture stays in its albums.
- Web interface: new design (sidebar, warm theme, dialogs, file details), an application system and
  a **Photos** gallery (by date taken, viewer with details).
- **Android app redesigned like the web interface**: warm theme (light and dark), tabs **Files**
  (browse, open, upload, rename, delete, new folder and space), **Photos** (the gallery by month with
  the node's thumbnails, a viewer with the camera details, albums shared with the web interface) and
  Settings (node, key, photo backup).
- Remote protocol: `FilesTree` lists every file of a space with the hash of its content, which is
  what the thumbnails are named after (added at the end of the requests: older clients are not
  affected; an older node answers with an error).

### Changed

- **Reads are spread across peers by speed.** The node's own reads of shared spaces (the web
  interface, family accounts, `pull`) took every chunk from the first peer that answered, so one
  slow line set the pace. Peers now pull chunks from a shared queue, so fast ones serve more, and
  the thin client (CLI, Android, macOS) uses the same scheduler instead of a blind rotation. With
  three peers at 1, 3 and 3 MiB/s, a 24 MiB read went from 24 s (node) and 6.5 s (client) to
  about 4.6 s for both.

## 0.6.1 — 2026-12-03

### Added

- **A node learns its public address from the directory nodes**: it asks two of them which address
  (IP and UDP port) they see it from, and publishes it with its route. No relay and no port
  mapping to configure, and a relay no longer needs its QUIC address discovery (UDP) port: it can
  run in plain HTTP behind a reverse proxy that terminates TLS, possibly under the same name as the
  web interface (`deploy/Caddyfile.one-name`, `deploy/relay-behind-proxy.toml`).
- Directory nodes of the bootstrap list, and `--directory-node`, can be given by name:
  `<device id>@<host>:<port>`. The name is looked up again at every refresh, so a node can change
  address without anything being re-signed. 0.6.0 refuses a list that uses this form (it keeps the
  list it has): update before such a list is published.

## 0.6.0 — 2026-12-03

### Added

- Brand kit in `assets/brand/` (logo, icons, colours, usage rules), used by the README, the Android
  launcher icon, the macOS app icon and the web interface (favicon, manifest, logo, palette).

- **Configuration file for `amanad`** (TOML, `<data dir>/amanad.toml` or `--config`): every
  setting, under the flag's name with underscores. Precedence: command line, `AMANAD_*`
  environment variable, file, default. Unknown keys are errors; a test keeps the documented example
  (`packaging/amanad.example.toml`) in step with the flags, and another checks that every setting
  has its environment variable.
- **Distributed route directory** (`amanad --serve-directory`, `--directory-node`): nodes serve
  the rendezvous protocol to each other on a new ALPN (`route-directory/1`), open to any endpoint,
  in memory and rate-limited. A route is published to the three nodes closest to the member
  (rendezvous hashing) and looked up there first; directory nodes spread by gossip from one known
  node. The central service keeps working alongside. `amana net info` shows the directory state.
- **Signed bootstrap list** (`bootstrap/nodes.json` signed by the CI into `bootstrap/list.json`,
  new crate and tool `amana-bootstrap`): well-known directory nodes and relays. `amanad` fetches
  it daily, verifies it against the public key compiled in (signature, expiry, no rollback), and
  caches it. `--bootstrap-url`, `--bootstrap-key`, `--no-bootstrap`. The relays it lists are not
  used yet. The CI needs the `BOOTSTRAP_SIGNING_KEY` secret.
- **Web interface** (`amanad --web <address>`, new crate `amana-web`): one page to sign in (the
  daemon's node or a family account, passphrase), **register the devices of an account** (CLI,
  Android app… each with its key and a name, revocable), **browse and edit spaces** (upload,
  download, folders, rename, move, delete), **manage shares** (accounts of the daemon or people
  outside it, with the state of replication: copies held by reliable hosts, audit and
  synchronization on demand), see peers and the community, and, for the administrator, **invite
  people** who then create their account from the page. Session cookie `HttpOnly` +
  `SameSite=Strict`, per-session CSRF token, origin check, throttled sign-in, strict CSP, downloads
  as attachments. The page is a **Vue 3** application (`crates/web/ui`, built with Vite into
  `crates/web/dist`, which is committed: building the daemon needs no Node.js, and CI checks that
  the committed build matches the sources). New in the node library: `Node::login`, `check_passphrase`, `account_node`,
  `device_owner`, `account_enroll`, `family_share`/`family_unshare`/`family_readers`.
- **Empty folders, rename and move.** `amana files mkdir <space> <path>` creates an empty folder
  (and the ones above it); `amana files mv <space> <from> <to>` renames or moves a file or a
  folder, with its contents, in a **single new version**: no content is read, re-encrypted or
  re-sent, only the folders that name it are rewritten, and the history still has the old place.
  Nothing is replaced (`to` must not exist: error `exists`) and a folder cannot move into itself.
  Available remotely too (`RemoteRequest::FilesMkdir` and `FilesMv`, appended to the protocol so
  existing requests keep their encoding) and in the client library.
- **`amana-ffi`**, Swift and Kotlin bindings of the client, and the apps built on it: a macOS
  Finder integration (File Provider extension, `apps/macos`) and an Android one (documents
  provider, `apps/android`).

### Changed

- `amana service install` writes the daemon's configuration as `amanad.toml` (TOML, one key per
  `amanad run` option) instead of the `amanad.env` shell file; the unit or agent points to it with
  `AMANAD_CONFIG`. `amanad-service` still reads an existing `amanad.env`.

- **CI builds the apps.** `apps.yml` builds the macOS app and the Android APK (on the changes that
  concern them, and at each release, where `release.yml` attaches them with their checksums). The
  macOS app is not signed (the Finder extension loads only for an app signed with a developer
  team); the Android release is signed when the `ANDROID_KEYSTORE_*` secrets exist, otherwise the
  APK is the debug one.

### Fixed

- A node hosting a member's backup answered `conflict` when two synchronizations pushed the same
  version at the same time (the automatic one and a manual `amana net sync`). The version was
  stored; the second push now recognizes it instead of reporting a fork.

## 0.5.1 — 2026-11-30

### Changed

- **A system service gets root by itself.** `amana service install --system` (or choosing a system
  service in the questions) used to tell you to rerun it with `sudo`. It now runs itself again
  through `sudo` (or `doas`), with the same arguments and terminal, and the elevated run asks the
  rest of the questions and shows its plan. Without `sudo` or `doas` it prints the command to run
  as root. The same goes for `amana service uninstall --system`.
- When Amana is installed in a home directory, which the dedicated `amana` user cannot run
  programs from, a system service now copies `amana`, `amanad` and `amanad-service` to
  `/usr/local/bin` (offered in the questions, part of the plan) instead of refusing.

## 0.5.0 — 2026-11-30

### Added

- **`amana service install|uninstall|status`**: a guided installation of the daemon as a service.
  It asks what it needs (user or system service, data directory, creating the node, the
  passphrase, rendezvous and relay, hosting quota, start now, lingering), shows the files it will
  write and the commands it will run, and acts only on your confirmation (`--yes` and flags for
  scripts, `--dry-run` to only see the plan). A **user** service runs as you (systemd user unit, or
  a launchd agent on macOS); a **system** service (Linux, as root) runs at boot as a dedicated
  `amana` user with its data in `/var/lib/amana` and its settings in `/etc/amana`, under a
  hardened unit. The passphrase is written to a private file, never to a command line, a plan or
  a log. The prompts are `inquire`; everything else (the plan, the unit files, the steps) is plain
  data covered by tests.

### Changed

- `install.sh --service` now hands over to `amana service install` instead of copying a unit
  itself, and `--uninstall` asks `amana service uninstall` to remove the service. The release
  archives no longer contain the `service/` directory (only `amanad-service`).

## 0.4.0 — 2026-11-30

### Added

- **Run the daemon as a service**: `amanad-service` (shipped in the release archive, installed by
  Homebrew and `install.sh`) starts `amanad` for any service manager, reading the passphrase from
  `~/.config/amana/passphrase` and options from `~/.config/amana/amanad.env`. Provided: a systemd
  user unit and a launchd agent (`install.sh --service`, never started for you), and a Homebrew
  `service` block (`brew services start amana`). `install.sh` restarts a running service when it
  updates Amana, and `--uninstall` removes it.
- **`amanad` reads `AMANAD_*` environment variables** for every `run` option
  (`AMANAD_PASSPHRASE_FILE`, `AMANAD_RELAY`, `AMANAD_RENDEZVOUS`, `AMANAD_LISTEN`...; lists are
  comma-separated), so services and containers need no command line. A flag still wins.
- **`amana-daemon` container image** (`ghcr.io/lmolinier/amana-daemon`, linux/amd64 and arm64) with
  `amanad` and `amana`, and `deploy/daemon/compose.yaml`: host networking, a bind-mounted data
  directory, the passphrase as a Docker secret, read-only root file system, no capabilities.

- `install.sh --force` reinstalls even when the installed version is current (repairs a damaged
  install).

### Changed

- **`amanad` stops cleanly on SIGTERM and SIGINT** (accounts and network stopped, socket removed),
  like `amana stop`. Before, a signal killed it outright, and as a container's first process it
  ignored SIGTERM, so `docker stop` waited for the kill.
- **`amana quota show` (and the replies to `quota set`, `account quota`) show the default that
  really applies** to members without a quota of their own. They always printed "50.0 GiB
  (default)", even when `--hosting-quota-gib` (or `AMANAD_HOSTING_QUOTA_GIB`) had changed it. The
  limit enforced was right; only the display was wrong. The reply gains a `hosting_member_effective`
  field, which is never stored.
- `install.sh` now makes completion work at once: besides writing the bash, zsh and fish files it
  adds a marked block to `~/.zshrc` and `~/.bashrc` (replaced on update, removed by
  `--uninstall`), also when it is re-run on an up-to-date install. `--no-completions` skips it.

## 0.3.2 — 2026-11-30

### Added

- **Shell completion**: `amana completions <bash|zsh|fish|elvish|powershell>` and the same for
  `amanad`. Homebrew installs them; `install.sh` puts bash, zsh and fish files in the right
  per-user (or system, as root) directory and removes them on `--uninstall`
  (`--no-completions` to skip).
- **Update check**: `amana update` compares the running version with the latest release (one
  request to GitHub, only when you run it) and prints the command that updates this copy:
  `brew upgrade`, the install script, or `cargo install`, depending on how it was installed.
  `--json` gives `current`, `latest`, `update_available`, `method` and `command`.

## 0.3.1 — 2026-11-29

### Added

- **Container images** of the services, published on every release to
  `ghcr.io/lmolinier/amana-rendezvous` and `amana-relay` (linux/amd64 and arm64; tags `X.Y.Z`,
  `X.Y`, `latest`). `deploy/compose.yaml` pulls them (`AMANA_VERSION` pins a release) and still
  builds from the checkout with `--build`.
- **Homebrew formula** (`brew tap lmolinier/amana https://github.com/lmolinier/amana`, then
  `brew install amana`): installs `amana` and `amanad`, updated with `brew upgrade`. The release
  workflow regenerates it.
- **`install.sh`** for Linux and macOS: verifies the SHA256SUMS, installs `amana` and `amanad`,
  and updates when run again (`--check`, `--version`, `--prefix`, `--uninstall`).

## 0.3.0 — 2026-11-29

### Added

- **Family accounts** (`amana account create|list|quota|lock|remove`): one daemon holds several
  members' storage. Each account is a complete node (own member key, spaces, quotas, network
  endpoint) in `accounts/<name>/`. The person enrolls from their own machine
  (`amana remote enroll <amana-enroll:…>`): they choose the passphrase and are the only one shown
  the recovery phrase. Accounts are reached through the control channel, which routes each client
  key to its account; after a restart an account is locked until its owner runs
  `amana remote unlock` (or `amanad --account-passphrase-dir`). Accounts join the administrator's
  community in-process and back each other up.
- **Sharing by account name** (`amana family share|unshare|readers`): grants are issued and
  accepted in-process, with no token to copy. The administrator shares their own spaces the same
  way (family spaces).
- **Managed spaces** (`amana family manage <space> on|off`, owner only): the administrator's node
  receives a full-history grant (visible in the readers) and can share/unshare the space for the
  owner (`amana account share|unshare|readers`). Anything not entrusted stays closed to the
  administrator.
- **Quotas and usage** (`amana quota show|set|member`, `amana usage`): storage quota for a node's own
  member (a write beyond it is refused with `storage quota exceeded`, code `quota`), per-member
  hosting quotas, a hosting total per node, and, shared by all accounts, a pool ceiling and a
  free disk space that hosting always leaves.
- **Visibility**: `amana account list` shows every account's state, usage and refusals, the pool,
  the disk, a daily trend and recent events (kept across restarts).
- Remote vocabulary (appended, so existing clients keep working): enroll, unlock, usage, family
  sharing and management.

### Changed

- New stable error codes: `not_found` for an unknown account, `account_locked` and `forbidden`
  (not authorized) for the control channel. A member's hosting quota can be set from the start of
  their identifier; the daemon resolves it (not the CLI).
- Free disk space is read by `amana-store-fs` (the disk adapter), not by the node.
- `amanad --hosting-quota-gib` is now only a default: a quota set with `amana quota set` takes
  precedence (without the flag, the default is still 50 GiB).
- The usage, quota and account transfer objects live in `amana-remote` where the client needs
  them (re-exported by `amana-node`).

## 0.2.0 — 2026-11-28

### Changed (breaking)

- **Everything is now English**: code, comments, CLI help and output, error and log messages,
  and documentation. The architecture and recovery format and the signed contexts are unchanged:
  existing data directories, recovery phrases, tokens, signatures and certificates keep working.
- **CLI input vocabulary changed.**
  - Days for `limits add --days`: `mon-fri`, `sat,sun`, `all` (previously the French day names).
  - Rate words for `limits set` and `limits add`: `unlimited` and `pause` (previously the French
    words).
  - `retention set` accepts `all` (and `none`) to remove a limit.
  - The `community admit` interactive prompt accepts `y` or `yes` (previously the French answers).
- **`human_size` units** are now `B`, `KiB`, `MiB`, `GiB` (previously the French byte units).
- **JSON/DTO value `path`** (path to a peer) is now `"relay"` / `"unknown"` (previously
  `"relais"` / `"inconnu"`; `"direct"` is unchanged).
- **Device certificates** created from now on are named `node` instead of the French name. Old
  certificates keep verifying.
- **Startup lines** of `amanad` and `rendezvous` are now in English.
- Node DTOs for status, spaces, files and versions now live in `amana-remote` (re-exported by
  `amana-node`).
- Documentation: the getting-started guide is now `docs/getting-started.md` (it had a French file name before).

### Added

- **Thin client** (`amana --remote <ticket>`, crates `amana-remote` and `amana-client`): drive a
  node from another machine over an authenticated control channel (new ALPN `amana-ctl/1`),
  authorized by an explicit allow list of device keys (`amana remote init|authorize|revoke|list`).
  Reads come **from every peer holding the chunks**: the node returns the file's chunk list and a
  one-hour device certificate, and the client downloads, decrypts and verifies locally. Uploads
  stream through the node. The client never holds a space key.
- `Library::file_record` and `open_chunk` (decrypt and verify a chunk fetched from anywhere).
- **Rendezvous service** (`rendezvous`, `amana-rendezvous*` crates): route directory
  authenticated by the member's key (signature, timestamp, anti-replay nonce), quotas, rate
  limiting, optional allow list, SQLite storage. The node publishes its route there
  (`amanad --rendezvous URL`) and `amana net add --member <identity>` finds a member without a
  ticket. The service keeps no data or secret; it is not a root of trust.
- **Deployment recipe** (`deploy/`): rendezvous service + Caddy (Let's Encrypt TLS) +
  `iroh-relay` relay (shared token) with `docker compose`, with a local end-to-end test
  (`deploy/test/e2e.sh`).
- **Getting started** (`docs/getting-started.md`).
- `amanad --relay-ca`: trust a private authority for the relay.
- `Signature::from_bytes`, `amana_net::EndpointId`.

## 0.1.0

First published version. **Not audited: do not put real data in it.**

- End-to-end encrypted spaces (XChaCha20-Poly1305, BLAKE3, Ed25519, HPKE), signed and chained
  versions, sharing by wrapped keys, key rotation on revocation.
- Community: foundation, single-use invitation with fingerprint confirmation, admission,
  revocation.
- Peer-to-peer network (QUIC): cross backup with members who cannot read anything, read on
  demand, resilience to loss and outages, relay and NAT hole punching, automatic port mapping
  (UPnP, NAT-PMP, PCP).
- Host auditing by presence challenges, repair, background integrity check, orphan garbage
  collection, version retention and cache cap (LRU), pack files.
- Rate limits and time windows, disk budget for background tasks.
- `amana` CLI and `amanad` daemon (Unix).

See the README for the known limits.
