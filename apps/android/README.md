# Amana for Android: your files and photos, the node in the Files app, and photo backup

- **The app** has the look of the web interface (warm ivory and terracotta, light and dark) and
  three tabs, **Files**, **Gallery** and **Backup**; the **account menu** (top right) holds the rest.
  - **Files**: browse the folders of the space in use, open a file in the app of your choice,
    upload, rename, delete, make folders. A video plays in the app from its copy on the phone when
    there is one, else as it arrives.
  - **Gallery**: the pictures of the space by month, shown with the thumbnails the node keeps in
    `.sheets/` (so nothing is decoded on the phone), with four views (**Library**, **Albums**,
    **Places** on a map, **People**) and a search that opens from the magnifying glass. The viewer
    swipes, zooms, shows the details (date taken, camera, exposure, place), and plays videos with
    their own controls: the buffer, the network's speed and the decoder (hardware or software) are
    shown, and when the picture is stuck, whether it waits for the network or for the phone.
    **Albums** are kept in the same files as the web interface (`.albums/`). Pictures backed up
    from the phone appear there, and are read from the phone's own copy when it is still there.
  - **Backup**: the photo backup at a glance. While a pass runs: the file it is on, how many of
    how many, what has been uploaded and how much. Otherwise: what waits for the next pass, and
    when the last one ran (or why it failed: the node cannot be reached, a file cannot be read).
    Below, the **history** of the passes, newest first: what each uploaded, found already on the
    node, or skipped, what started it (schedule, a new photo, you), how long it took and how much
    it sent. A tap lists the files of a pass and the reason for each that was left out. Passes
    that failed in the same way one after the other (the system retries them) are one line with a
    number of attempts; passes with nothing to do are not kept. The last 100 passes (and up to 100
    files each) are kept in the app's private storage; *Clear* forgets the list, never the photos.
    The top of the tab is the one-look summary: a colour and one sentence (up to date, backing
    up, waiting for Wi-Fi or the battery, cannot reach the node, off), and a bar: the share of the
    phone's photos that is on the node.
- **The account menu** (the account's initial and name, top right): the account's card (log out;
  the node and its latency; the backup, lit or crossed out, which opens the Backup tab; its
  **settings** page: the gallery's folders, the node's indexing work, this phone's key for it), the
  **space** shown by Files and the Gallery (one at a time for the whole app, kept for each
  account), the other accounts to switch to, the **App settings** page (this phone's caches, the
  local copies, the Files app shortcut) and "Add an account". The phone keeps several accounts (of
  one node or of several), each with a key of its own and its own photo backup. Logging out tells
  the node to forget the phone and stops that account's backup; the other accounts' backups go on.
- **A documents provider**: each Amana space is a folder in the system file picker and the Files
  app (like OneDrive or Nextcloud there). Files are downloaded from the swarm when opened, and
  uploaded when a writer closes them. Creating, renaming, moving (inside a space) and deleting
  work.
- **Photo backup**: new photos and videos are uploaded to a space (default `photos`) as
  `<album>/<year>/<month>/<name>`, as soon as they appear (within a couple of minutes) and every
  hour, on Wi-Fi only by default, not on a low battery. A file the node already has at that path
  with the same size counts as done, so reinstalling never uploads twice; a different file with
  the same name keeps both (`name_<id>.jpg`).

**In the background:** the backup is Android background work (WorkManager), so it runs with the
app closed and survives a restart of the phone. A pass is started every hour, and within a couple
of minutes of a new photo, as long as the conditions are met (Wi-Fi if the backup is set to Wi-Fi
only, battery not low). The system decides when exactly (battery saver, Doze and some makers'
battery optimizations delay it) and limits a run to about ten minutes: a long first backup goes
on by successive passes, each resuming where the last stopped. While a pass runs a notification
shows its progress (one per account); the Backup tab has the details. Every account with the
backup on is scheduled, whichever one is in use.

The app talks to the node through `crates/ffi` (UniFFI Kotlin bindings of `amana-client`), as an
authorized remote device: with a local or a remote node, whichever the ticket points to.

## The code

`app/src/main/java/fr/sentiens/amana`, in packages that depend on each other in one direction
(`ui` and the tabs on top, `core` at the bottom, which knows no screen):

- **`core`**: what every part uses and that has no screen: the accounts and their sealed keys
  (`Accounts`, `SecretBox`, `DeviceKeys`, `Config`), the connection to the node (`Node`,
  `NetworkWatch`), where work runs (`Background`), files and preferences (`Storage`).
- **`gallery`**: the pictures: the library (`Library`), the thumbnails and originals (`Thumbs`,
  `MicroPreviews`, `Originals`), the copies already on the phone (`LocalCopies`), the maps, the
  viewer and its video player, the gallery's settings and caches, and the Gallery tab.
- **`backup`**: the photo backup: its settings, the scheduler (`PhotoSync`), the phone's media
  (`PhotoMedia`), the history (`SyncLog`) and the Backup tab. Its worker, `PhotoWorker`, stays in
  the root package: WorkManager keeps the name of the class with the work it has queued.
- **`files`**: the Files tab, its previews and the listings kept for it.
- **`ui`**: what draws (`Ui`'s helpers, pages, the login, the account menu, the settings pages).
- The root holds `MainActivity`, the documents provider, `NodeLink` (whether the node answers, in
  the words of the backup) and `AccountData` (what the phone drops when an account goes): they
  know the backup and the gallery, so they sit above them.

## Build

```sh
rustup toolchain install stable -t aarch64-linux-android -t x86_64-linux-android
cd apps/android
./scripts/build-rust.sh        # libamana_ffi.so (arm64, x86_64) + Kotlin bindings
./gradlew :app:assembleDebug   # app/build/outputs/apk/debug/app-debug.apk
```

It needs the Android SDK and NDK (Android Studio installs both); `local.properties` must hold
`sdk.dir=...`.

## Use

1. Open the app: with no account it shows the login page. Give the **server** (the web address of
   your node: a domain name, `host:port` or a URL; it tells its address at `/.well-known/amana`),
   your **account** and its **passphrase**, then Log in. The phone gives the node a secret of its
   own (kept sealed by the Android Keystore) with which the node unlocks the account after a
   restart: the passphrase is never stored.
   - The QR button scans the code of the web page (Devices, "Connect a phone"), or an invitation
     (Accounts, "Invite a person": you then choose a passphrase and are shown your 24-word recovery
     phrase, once). The scan works offline, with no Google services.
   - "Advanced" (top right of the box): the node's own `amana-peer:` address, for a node without a
     web address, and a pairing code or an invitation to paste.
   - http is accepted only for a node of your own network; for any other host, https.
2. Add another account from the account menu (top right).
3. In the Backup tab, switch on "Back up photos automatically" and allow access to photos. Choose
   the space first. The backup belongs to the account in use when you set it up, and goes on in the
   background for every account that has it on.

## Tested

On an Android 14 (arm64) emulator against a node on the same network: connection, first backup
(3 photos), nothing uploaded twice after resetting the progress, a new photo uploaded by itself
within seconds. The Backup tab (progress, status, history and its merging of repeated failures) was checked on
the emulator with a seeded history and with real passes that failed (wrong ticket, then a node
whose transfers timed out in that setup): a pass that completes while the screen is open was
**not** watched to the end. **Not tested**: a physical phone, the Files app screens (document provider
calls), large videos (a pass stopped by the system resumes where it left off), Android's
"selected photos only" access (the backup then sees only those).

## Not yet

Renaming, moving or deleting a **space**; moving a file to another space; notifications for
changes made elsewhere (the Files app shows them when a folder is opened again);
thumbnails of pictures in spaces that other nodes own (the node of this phone's
account makes them only for its own spaces: the others show a placeholder, and the viewer opens the
original); the Outfit font of the web interface (the app uses the system's medium weight).
