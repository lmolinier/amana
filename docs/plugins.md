# Plugins

A plugin is a program the daemon starts to react to the changes in the files of a space: make
something from every picture that is added, index a document, keep a copy somewhere, and so on.

The daemon has two kinds of hooks. The thumbnails of pictures (see below) are built in. Anything
else is an external plugin, described here.

> A plugin sees the **decrypted** files of the spaces it is given and runs with the rights of the
> daemon's user. It is not sandboxed. Install only programs you trust, and give each one only the
> spaces it needs.

## Declaring a plugin

`plugins.toml` in the data directory (or `--plugins-file`, `AMANAD_PLUGINS_FILE`):

```toml
[[plugin]]
name = "ocr"                                   # lowercase letters, digits, dashes
command = ["/usr/local/bin/ocr-plugin", "--lang", "fra"]   # no shell
spaces = ["documents"]                         # required: a plugin sees nothing by default
events = ["added", "moved"]                    # optional; all by default
timeout_secs = 600                             # optional: time allowed per batch
family_accounts = false                        # optional: also work on the family accounts' spaces
replay = false                                 # optional: tell it about the files that already exist
```

A mistake in the file (unknown key, no `spaces`, unknown event) stops the daemon at start with the
reason. A plugin works on the administrator's spaces only. With `family_accounts = true` it also
works on the spaces of the same name of every family account of the daemon: it then reads and
writes their files, which are their owners' (so say so to them).

## How it runs

- The daemon starts the program when there is something to tell it, with an empty environment
  (`PATH`, and `HOME` set to its scratch directory), the scratch directory as working directory,
  and its standard error in the daemon's log. If it exits, it is started again at the next change
  (no more than once every 5 seconds), and told `changed` first to catch up.
- Events reach it in **batches**: what happens in a short while is grouped. It handles one batch
  at a time, and a slow plugin does not slow down the writes nor the other hooks.
- Delivery is *at least once*: after a restart, or when versions arrive from another device, the
  plugin gets a `changed` event and must check what it looks after. Handle events idempotently.
- Its own writes are not reported back to it.
- **The past.** A plugin only hears about what happens while it is declared. To catch up on the
  files that already exist: put `replay = true` in its settings (it is told about every file of its
  spaces, once, the first time it runs on a node: a marker `state/plugin-replay-<name>` in the
  node's directory remembers it; delete the marker to do it again), or let the plugin ask for it
  with the `replay` request when it wants (see below). The files come as `added` events, 200 at a
  time, after the current batch. The folders the daemon keeps for itself (`.thumbnails`,
  `.albums`) are left out. Only the **current** files are replayed, not their older versions.
- `amana rescan` asks every hook to look at everything again: plugins are told `changed`, and
  missing thumbnails are made. The daemon does it by itself after each integrity check.

## Protocol `file-events/1`

Lines of JSON on the plugin's standard input (from the daemon) and output (to the daemon). One
JSON object per line, UTF-8.

### From the daemon

First line, once per start:

```json
{"protocol":"file-events/1","plugin":"ocr","scratch":"/path/to/scratch"}
```

Then one line per batch:

```json
{"batch":7,"events":[
  {"event":"added","space":"documents","path":"scans/a.png"},
  {"event":"removed","space":"documents","path":"old.txt"},
  {"event":"moved","space":"documents","from":"a.txt","to":"b/a.txt"},
  {"event":"changed"}
]}
```

`changed` means "something changed, or you have just been started: look at everything".

And a reply to each request that has a `req` number:

```json
{"reply":1,"entries":[{"name":"a.png","dir":false,"size":1234,"modified":1796000000,"content_hash":"…"}]}
{"reply":2,"file":"/path/to/scratch/read-3"}
{"reply":3,"error":"space `x` is not one of this plugin's"}
```

### From the plugin

Requests (`req` is optional: without it there is no reply):

| Request | Effect |
|---|---|
| `{"op":"list","space":"s","path":"dir","req":1}` | the entries of a folder (`path` empty: the root) |
| `{"op":"read","space":"s","path":"a/b.png","req":2}` | copies the file into the scratch directory; the reply gives its path |
| `{"op":"write","space":"s","path":"out/a.txt","from":"/scratch/file","req":3}` | writes a file of the scratch directory into the space (the folders are created) |
| `{"op":"remove","space":"s","path":"out/a.txt","req":4}` | deletes a file |
| `{"op":"replay","space":"s","req":5}` | asks to be told about every file that exists in the space, as `added` events in batches, after this one; the reply is `{"reply":5,"files":N}` |
| `{"op":"done","id":7}` | **ends the batch 7**: send it when everything is handled |

Rules:

- A request on a space that is not in `spaces` is refused. `write` and `remove` need a space the
  account owns (not a read-only share).
- `from` must be a file inside the scratch directory (links and `..` are resolved first).
- The scratch directory is emptied after each batch.
- A plugin that does not send `done` within `timeout_secs` is stopped.

A plugin written in shell fits in a few lines: see `crates/plugins/tests/plugins.rs`.

## Thumbnails of pictures and videos (built in)

Each space the daemon owns gets, for every picture and video, a thumbnail (a small JPEG) and a
description (date taken, camera, lens, exposure, size, GPS, from the EXIF data; for a video its
duration, date and place). They are kept together, a month at a time, in hidden *sheets*
(`.sheets/<year>/<month>.sheet`), made when a file is added and removed when it goes. They live in
the space, so they are encrypted and replicated like the rest, and every device and reader of the
space has them. `--no-thumbnails` turns this off. The photo gallery of the web interface and of the
Android app is built on them; the web interface keeps its albums in `.albums/`.

- **JPEG, PNG, GIF, WebP, BMP** are decoded by the daemon itself. A JPEG is decoded straight to a
  fraction of its size, so a 100-megapixel photo does not need more memory than a small one. What
  decoding may use at once is limited (96 MB by default, `AMANA_THUMBNAIL_MEMORY_MB` changes it):
  pictures wait for their turn, and one that is too large to decode is left without a thumbnail.
- **Videos** (MP4, MOV, MKV, WebM, AVI, 3GP…), **HEIC/HEIF, AVIF and TIFF** need `ffmpeg`, found in
  the `PATH` or named by `AMANA_FFMPEG` (with `ffprobe` next to it, for the description of videos).
  A recent version is needed for HEIC (tested with 9.1). Without it, the daemon says so in its log
  and these files have no thumbnail; everything else works. `ffmpeg` runs as a separate program,
  stopped if it takes more than 90 seconds or 640 MB, and reads the original through a local
  address that serves only that file, in pieces: for a video only its first seconds and its index
  are read, not the whole film.
- A picture that fails (corrupt, unsupported) is not tried again until the daemon restarts.
