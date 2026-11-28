//! Jetons textuels pour échanger invitations et partages par copier-coller.
//!
//! Forme: `amana-<type>:<base64url de la sérialisation canonique>`. Le type est vérifié
//! au décodage: coller une invitation là où l'on attend une demande d'adhésion donne une
//! erreur claire.
//!
//! Un jeton n'est **jamais un secret d'identité**, mais certains contiennent un secret à
//! usage limité (une invitation, des clés d'espace enveloppées pour un seul destinataire).

use amana_shared_kernel::canonical;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{de::DeserializeOwned, Serialize};

use crate::NodeError;

const MAX_TOKEN_CHARS: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Invitation à rejoindre une communauté (contient un jeton secret à usage unique).
    Invitation,
    /// Demande d'adhésion, renvoyée par l'invité à l'administrateur.
    Join,
    /// Certificat de membre, renvoyé par l'administrateur à l'invité.
    Welcome,
    /// Mises à jour de l'annuaire d'une communauté.
    Roster,
    /// Identité publique d'un membre (pour lui partager un espace).
    Member,
    /// Partage d'un espace: clés enveloppées pour un destinataire.
    Grant,
    /// Adresse réseau d'un nœud (billet), pour s'y connecter.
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
            Kind::Invitation => "une invitation",
            Kind::Join => "une demande d'adhésion",
            Kind::Welcome => "un certificat de membre",
            Kind::Roster => "une mise à jour d'annuaire",
            Kind::Member => "une identité de membre",
            Kind::Grant => "un partage d'espace",
            Kind::Peer => "une adresse de pair",
        }
    }
}

pub(crate) fn encode<T: Serialize>(kind: Kind, value: &T) -> Result<String, NodeError> {
    let bytes = canonical::encode(value)
        .map_err(|_| NodeError::Corrupted("sérialisation du jeton".into()))?;
    Ok(format!(
        "{}:{}",
        kind.prefix(),
        URL_SAFE_NO_PAD.encode(bytes)
    ))
}

pub(crate) fn decode<T: DeserializeOwned>(kind: Kind, token: &str) -> Result<T, NodeError> {
    let token: String = token.split_whitespace().collect();
    if token.len() > MAX_TOKEN_CHARS {
        return Err(NodeError::Invalid("jeton trop long".into()));
    }
    let Some((prefix, body)) = token.split_once(':') else {
        return Err(NodeError::Invalid(format!(
            "jeton invalide: {} attendue(e) (préfixe `{}:`)",
            kind.label(),
            kind.prefix()
        )));
    };
    if prefix != kind.prefix() {
        let found = Kind::ALL.iter().find(|k| k.prefix() == prefix);
        return Err(NodeError::Invalid(match found {
            Some(other) => format!(
                "ce jeton est {}, mais {} est attendue(e)",
                other.label(),
                kind.label()
            ),
            None => format!("jeton inconnu: {} attendue(e)", kind.label()),
        }));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| NodeError::Invalid("jeton illisible (copie incomplète ?)".into()))?;
    canonical::decode(&bytes)
        .map_err(|_| NodeError::Invalid("jeton illisible (copie incomplète ?)".into()))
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
        // Les retours à la ligne d'un copier-coller sont ignorés.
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
        assert!(err.contains("une invitation"), "{err}");
        assert!(err.contains("une demande d'adhésion"), "{err}");
    }

    #[test]
    fn garbage_is_rejected_without_panicking() {
        for bad in [
            "",
            "n'importe quoi",
            "amana-join:",
            "amana-join:!!!",
            "amana-inconnu:abcd",
            ":",
        ] {
            assert!(decode::<u32>(Kind::Join, bad).is_err(), "{bad:?}");
        }
        let truncated = {
            let t = encode(Kind::Join, &"une chaîne assez longue".to_string()).unwrap();
            t[..t.len() - 6].to_string()
        };
        assert!(decode::<String>(Kind::Join, &truncated).is_err());
        let huge = format!("amana-join:{}", "a".repeat(MAX_TOKEN_CHARS + 1));
        assert!(decode::<u32>(Kind::Join, &huge).is_err());
    }
}
