//! Text tokens for exchanging invitations and grants by copy-paste.
//!
//! Form: `amana-<type>:<base64url of the canonical serialization>`. The type is checked
//! on decoding: pasting an invitation where a join request is expected gives a
//! clear error.
//!
//! A token is **never an identity secret**, but some contain a limited-use secret
//! (an invitation, space keys wrapped for a single recipient).

use amana_shared_kernel::canonical;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{de::DeserializeOwned, Serialize};

use crate::NodeError;

const MAX_TOKEN_CHARS: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Invitation to join a community (contains a single-use secret token).
    Invitation,
    /// Join request, sent back by the invitee to the administrator.
    Join,
    /// Member certificate, sent back by the administrator to the invitee.
    Welcome,
    /// Updates to a community's roster.
    Roster,
    /// A member's public identity (to share a space with them).
    Member,
    /// Space grant: keys wrapped for one recipient.
    Grant,
    /// Network address of a node (ticket), used to connect to it.
    Peer,
}

impl Kind {
    const ALL: [Kind; 7] = [
        Kind::Invitation,
        Kind::Join,
        Kind::Welcome,
        Kind::Roster,
        Kind::Member,
        Kind::Grant,
        Kind::Peer,
    ];

    pub(crate) fn prefix(self) -> &'static str {
        match self {
            Kind::Invitation => "amana-invite",
            Kind::Join => "amana-join",
            Kind::Welcome => "amana-welcome",
            Kind::Roster => "amana-roster",
            Kind::Member => "amana-member",
            Kind::Grant => "amana-grant",
            Kind::Peer => "amana-peer",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Invitation => "an invitation",
            Kind::Join => "a join request",
            Kind::Welcome => "a member certificate",
            Kind::Roster => "a roster update",
            Kind::Member => "a member identity",
            Kind::Grant => "a space grant",
            Kind::Peer => "a peer address",
        }
    }
}

pub(crate) fn encode<T: Serialize>(kind: Kind, value: &T) -> Result<String, NodeError> {
    let bytes =
        canonical::encode(value).map_err(|_| NodeError::Corrupted("token serialization".into()))?;
    Ok(format!(
        "{}:{}",
        kind.prefix(),
        URL_SAFE_NO_PAD.encode(bytes)
    ))
}

pub(crate) fn decode<T: DeserializeOwned>(kind: Kind, token: &str) -> Result<T, NodeError> {
    let token: String = token.split_whitespace().collect();
    if token.len() > MAX_TOKEN_CHARS {
        return Err(NodeError::Invalid("token too long".into()));
    }
    let Some((prefix, body)) = token.split_once(':') else {
        return Err(NodeError::Invalid(format!(
            "invalid token: expected {} (prefix `{}:`)",
            kind.label(),
            kind.prefix()
        )));
    };
    if prefix != kind.prefix() {
        let found = Kind::ALL.iter().find(|k| k.prefix() == prefix);
        return Err(NodeError::Invalid(match found {
            Some(other) => format!(
                "this token is {}, but {} is expected",
                other.label(),
                kind.label()
            ),
            None => format!("unknown token: expected {}", kind.label()),
        }));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| NodeError::Invalid("unreadable token (incomplete copy?)".into()))?;
    canonical::decode(&bytes)
        .map_err(|_| NodeError::Invalid("unreadable token (incomplete copy?)".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_whitespace_tolerance() {
        let token = encode(Kind::Roster, &vec![1u32, 2, 3]).unwrap();
        assert!(token.starts_with("amana-roster:"));
        let back: Vec<u32> = decode(Kind::Roster, &token).unwrap();
        assert_eq!(back, vec![1, 2, 3]);
        // Line breaks from a copy-paste are ignored.
        let wrapped = format!("  {}\n{}\n", &token[..10], &token[10..]);
        assert_eq!(
            decode::<Vec<u32>>(Kind::Roster, &wrapped).unwrap(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn the_kind_is_checked_with_a_helpful_message() {
        let token = encode(Kind::Invitation, &1u32).unwrap();
        let err = decode::<u32>(Kind::Join, &token).unwrap_err().to_string();
        assert!(err.contains("an invitation"), "{err}");
        assert!(err.contains("a join request"), "{err}");
    }

    #[test]
    fn garbage_is_rejected_without_panicking() {
        for bad in [
            "",
            "anything",
            "amana-join:",
            "amana-join:!!!",
            "amana-unknown:abcd",
            ":",
        ] {
            assert!(decode::<u32>(Kind::Join, bad).is_err(), "{bad:?}");
        }
        let truncated = {
            let t = encode(Kind::Join, &"a sufficiently long string".to_string()).unwrap();
            t[..t.len() - 6].to_string()
        };
        assert!(decode::<String>(Kind::Join, &truncated).is_err());
        let huge = format!("amana-join:{}", "a".repeat(MAX_TOKEN_CHARS + 1));
        assert!(decode::<u32>(Kind::Join, &huge).is_err());
    }
}
