# Privacy policy

*Last updated: 21 December 2026. Applies to the Amana Android app (`eu.molinier.amana`), the macOS app, the command line and the web interface.*

Amana is encrypted file storage shared within a community. There is **no Amana company server that
holds your data**: the app talks to a node run by you or by someone you trust (a relative, a friend,
your own NAS). This page says what the app handles, where it goes, and what it does not do.

## In short

- The developer of Amana **does not collect, receive or sell any of your data**. The app has no
  account with us, no analytics, no advertising, no tracking and no crash-reporting service.
- Your files and photos go **only to the node you connect to** (and, encrypted, to the community
  members who host copies of your spaces). They are encrypted on your device before they leave it.
- You can stop and delete everything at any time (see [Your choices](#your-choices)).

## What the app accesses, and why

| Data | Why | Where it goes |
|---|---|---|
| **Photos and videos of the phone** (media permissions), including the **place they were taken** stored in their metadata | Photo backup, only if you turn it on; the gallery's date, camera and place details | Uploaded, encrypted, to your node. Never to the developer. |
| **Your files** (the ones you upload or open) | The core function: storing and reading them | Your node, encrypted; hosts only hold encrypted chunks |
| **Account details**: the node's address, the account name, a key that identifies this phone | To sign in to your node and to authorise this phone | Kept in the app's private storage on the phone and on your node. Not backed up by Android (`allowBackup` is off). |
| **Faces and people** shown in the gallery | Grouping photos by person | Computed and stored by your node in the space (like thumbnails), never sent to us. The phone does not analyse faces. |
| **Network state, battery, notifications, wake lock** | Backup only on Wi-Fi or when charging, a progress notification, finishing a backup with the screen off | Stays on the phone |
| **Camera** (QR scanner) | Only to scan the QR code that pairs the phone with a node | Not stored, not sent |

The app never reads your contacts, your messages, your microphone or your precise location (it does
not use the GPS; it only displays the place already recorded in your own photos).

## Who else sees something

- **Your node and its administrator.** Whoever runs the node you connect to knows your account
  name, when you connect, and the sizes and timing of what you store. They cannot read your files
  unless you entrusted them with access to a space. Choose the node accordingly.
- **Community members who host your copies.** They hold encrypted chunks they cannot read, and see
  that you are a member of the community.
- **The rendezvous and relay servers** of your community (small services that help nodes find
  each other and cross routers). They see the **IP addresses** of connecting nodes, which members
  look each other up and how often, and, for the relay, end-to-end encrypted traffic (volume and
  timing, not content). They do not record client addresses. Each community decides who hosts them.
- **OpenStreetMap**, only when you open the **Places** map in the gallery: the app downloads map
  tiles from `tile.openstreetmap.org`, so the OpenStreetMap Foundation's servers see your IP
  address and which part of the map you view, under [their privacy policy](https://osmfoundation.org/wiki/Privacy_Policy).
  No photo, file or account detail is sent. Map data © OpenStreetMap contributors.

No data is shared with advertisers or data brokers, and none is used to train models.

## Security

Files are split into chunks and encrypted with keys that stay on your devices before they are sent;
connections between nodes are encrypted and authenticated. The software is open source and **has not
been independently audited yet**: see [SECURITY.md](../SECURITY.md) and do not entrust data you
cannot afford to lose or to see disclosed.

## Retention

The app keeps data only on your phone and on your node. The photo backup history (last 100 passes)
and caches are stored in the app's private storage until you clear them (*Backup → Clear*, *App
settings*), log out or uninstall. Backed-up files stay on your node and its hosts until you delete
them there.

## Your choices

- **Photo backup is off until you enable it**, and you can switch it off per account, or revoke the
  photo permissions in Android settings.
- **Log out** from the account menu: the node forgets this phone and the app stops that account's
  backup. **Uninstalling** the app removes everything it stored on the phone.
- **Delete your data**: delete the files or the whole space in the app; ask the node's
  administrator to delete your account. Because the developer holds no copy of your data, there is
  nothing to request from us.
- Under the GDPR and similar laws you have the rights of access, rectification, erasure and
  portability. Your node's administrator is the one who holds your account data; the developer
  holds none and can only answer questions about the software.

## Children

Amana is a general-purpose storage tool, not directed at children under 13 (or the age of digital
consent in your country). A parent or guardian who runs a family node is responsible for the
accounts they create for their children.

## Changes

If this policy changes, the new version is published here with a new date, and the change appears
in the [changelog](https://github.com/lmolinier/amana/blob/main/CHANGELOG.md).

## Contact

Questions about this policy: write to [lionel@molinier.eu](mailto:lionel@molinier.eu), or open an issue at
[github.com/lmolinier/amana/issues](https://github.com/lmolinier/amana/issues). For a vulnerability,
use GitHub's private reporting, as described in [SECURITY.md](../SECURITY.md).
