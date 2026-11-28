# Security

Amana **has not been audited**. Do not entrust real or sensitive data to this version.

## Reporting a vulnerability

Do not publish details in an *issue*. Use GitHub's private reporting
(*Security* tab -> *Report a vulnerability*) of the `lmolinier/amana` repository.

Particularly useful: any way to read a chunk without a key, to forge a version or a
certificate, to get a non-member peer accepted, to bypass revocation, or to make an honest host
lose data.

## Remote clients

A client key (`amana remote authorize`) is a credential: whoever holds it can list, upload, delete
and read the files of the node's member, through the node's own authorization. It cannot obtain a
space key, a seed or a community secret, but a read gives it the keys of the chunks of the files it
reads. Revocation cuts the control channel at the next request; the one-hour device certificate the
client already holds remains valid for **peers** until it expires. Also of interest: any way for an
unauthorized device to use the control channel, or to obtain a chunk key or a certificate without
being on the allow list.
