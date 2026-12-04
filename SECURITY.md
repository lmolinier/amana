# Security

Amana **has not been audited**. Do not entrust real or sensitive data to this version.

## Reporting a vulnerability

Do not publish details in an *issue*. Use GitHub's private reporting
(*Security* tab -> *Report a vulnerability*) of the `lmolinier/amana` repository.

Particularly useful: any way to read a chunk without a key, to forge a version or a
certificate, to get a non-member peer accepted, to bypass revocation, or to make an honest host
lose data.

## Family accounts

A daemon can hold several accounts (`amana account create`). Each is a node of its own, with its own
member key and passphrase, and the administrator holds none of them: they manage accounts, quotas
and sharing. Enrollment is done by the person (their passphrase, their recovery phrase shown only
to them), with a single-use code that expires and is guessed at a limited rate. The administrator
can read or share a member's space only if its owner entrusted it (`amana family manage`), which
gives the administrator's node a full-history grant that shows in the space's readers.

This is a protection at the level of the product, not against whoever has a shell on the NAS: the
keys of unlocked accounts live in the daemon's memory, as the single account's key always has. For
strong isolation, each person runs their own node. Of particular interest: any way for an
administrator command to read or alter a space that was not entrusted, for one account to reach
another, to enroll without a valid code, or to use the quota or pool accounting to read data.

## Remote clients

A **pairing code** (`amana remote pair`, or the web page's "Connect a phone") lets a device
authorize itself for the account that asked for it: it is single-use, lasts 10 minutes by default,
is kept in memory as a hash, at most 5 wait per account (100 in all), and wrong guesses are
limited per client key (it has 80 bits). A device paired this way has exactly the reach of a key
added by hand, as described below: treat the code as the key it creates. The token also carries the
node's key, so the app only ever talks to the node the code came from.

A client key (`amana remote authorize`) is a credential: whoever holds it can list, upload, delete
and read the files of the node's member, through the node's own authorization. It cannot obtain a
space key, a seed or a community secret, but a read gives it the keys of the chunks of the files it
reads. Revocation cuts the control channel at the next request; the one-hour device certificate the
client already holds remains valid for **peers** until it expires. Also of interest: any way for an
unauthorized device to use the control channel, or to obtain a chunk key or a certificate without
being on the allow list.
