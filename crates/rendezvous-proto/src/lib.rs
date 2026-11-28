//! Protocole du service de rendez-vous: ce que les nœuds et le serveur échangent, et comment les
//! requêtes sont authentifiées. Aucune entrée-sortie: le serveur et le client en dépendent tous
//! deux.
//!
//! # Ce que le service est, et n'est pas
//!
//! Un **annuaire de routes**: « où joindre en ce moment les appareils de ce membre ». Il n'est
//! **pas** une racine de confiance. Une route ne contient que des indications (adresses, relais) et
//! un certificat d'appareil signé par le membre; le client revérifie tout, et la connexion
//! elle-même (QUIC, clé de l'appareil) authentifie le pair. Un serveur malveillant peut donc
//! refuser de répondre ou donner de mauvaises adresses, jamais faire passer un appareil pour un
//! autre.
//!
//! # Authentification
//!
//! Chaque requête est signée par la clé du **membre** (Ed25519), avec un horodatage et un nonce
//! (rejeu refusé côté serveur). Le membre est identifié par sa clé publique: pas de compte à
//! créer, pas de mot de passe. La connexion sociale viendra se *lier* à cette clé; elle ne la
//! remplace pas.

use amana_crypto::{Signature, VerifyingKey};
use amana_identity::{DeviceCert, MemberId, MemberIdentity};
use amana_shared_kernel::{canonical, Timestamp};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};

pub const API_VERSION: u16 = 1;
const CONTEXT: &str = "amana/rendezvous/v1";

/// Écart d'horloge toléré entre le client et le serveur.
pub const MAX_CLOCK_SKEW_SECS: u64 = 120;
/// Durée de validité d'une route publiée: le client la republie avant.
pub const ROUTE_TTL_SECS: u64 = 900;
/// Appareils qu'un membre peut publier.
pub const MAX_DEVICES: usize = 8;
/// Adresses par route.
pub const MAX_ADDRS: usize = 8;
pub const MAX_URL_LEN: usize = 256;
/// Taille maximale d'un corps de requête.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

/// Opération demandée (liée à la signature: une signature de publication ne peut pas être rejouée
/// comme une recherche).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Publish,
    Lookup,
}

impl Op {
    pub const fn path(self) -> &'static str {
        match self {
            Op::Publish => "/v1/routes/publish",
            Op::Lookup => "/v1/routes/lookup",
        }
    }
}

/// Une requête signée.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Clé publique du membre, en hexadécimal.
    pub member: String,
    /// Horodatage du client (secondes Unix).
    pub ts: u64,
    /// 16 octets aléatoires, en hexadécimal: chaque requête en a un neuf.
    pub nonce: String,
    /// Corps de la requête (postcard), en base64 sans remplissage.
    pub body: String,
    /// Signature Ed25519, en hexadécimal.
    pub sig: String,
}

/// Une route: comment joindre un appareil du membre.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// Prouve (signature du membre) que cet appareil agit pour lui.
    pub cert: DeviceCert,
    /// Relais à utiliser (`https://relais.exemple.org`), s'il y en a un.
    pub relay: Option<String>,
    /// Adresses directes connues (`ip:port`).
    pub addrs: Vec<String>,
    /// Quand l'appareil a publié cette route (secondes Unix).
    pub published_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishRequest {
    pub routes: Vec<Route>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupRequest {
    /// Membre recherché (clé publique en hexadécimal).
    pub member: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupResponse {
    pub routes: Vec<Route>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishResponse {
    pub accepted: usize,
    /// Durée pendant laquelle la route reste servie.
    pub ttl_secs: u64,
}

/// Erreur renvoyée par le serveur.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Requête mal formée ou hors limites.
    Invalid,
    /// Signature, horodatage ou nonce refusés.
    Unauthorized,
    /// Trop de requêtes.
    RateLimited,
    /// Le serveur est plein ou le membre a atteint son quota.
    QuotaExceeded,
    /// Le membre n'est pas admis sur ce serveur.
    Forbidden,
    Internal,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtoError {
    #[error("requête mal formée: {0}")]
    Malformed(&'static str),
    #[error("horloge trop éloignée (plus de {MAX_CLOCK_SKEW_SECS} s)")]
    ClockSkew,
    #[error("signature invalide")]
    BadSignature,
    #[error("route invalide: {0}")]
    InvalidRoute(&'static str),
}

pub fn member_to_hex(member: &MemberId) -> String {
    hex::encode(member.verifying_key().as_bytes())
}

pub fn member_from_hex(text: &str) -> Result<MemberId, ProtoError> {
    let bytes: [u8; 32] = hex::decode(text)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(ProtoError::Malformed("identifiant de membre"))?;
    Ok(MemberId::from_verifying_key(VerifyingKey::from_bytes(
        bytes,
    )))
}

/// Octets signés: tout ce qui change le sens de la requête y est lié.
fn signed_bytes(op: Op, member: &MemberId, ts: u64, nonce: &[u8; 16], body: &[u8]) -> Vec<u8> {
    canonical::encode(&(
        CONTEXT,
        op,
        member.verifying_key().as_bytes().to_vec(),
        ts,
        nonce.to_vec(),
        body.to_vec(),
    ))
    .expect("encodage de valeurs simples")
}

/// Signe une requête. `nonce` doit être neuf pour chaque requête.
pub fn seal<T: Serialize>(
    identity: &MemberIdentity,
    op: Op,
    request: &T,
    now: Timestamp,
    nonce: [u8; 16],
) -> Envelope {
    let body = canonical::encode(request).expect("encodage de la requête");
    let member = identity.id();
    let ts = now.as_secs();
    let sig = identity.sign(CONTEXT, &signed_bytes(op, &member, ts, &nonce, &body));
    Envelope {
        member: member_to_hex(&member),
        ts,
        nonce: hex::encode(nonce),
        body: URL_SAFE_NO_PAD.encode(&body),
        sig: hex::encode(sig.as_bytes()),
    }
}

/// Une requête dont la signature et l'horodatage sont vérifiés (le rejeu se vérifie à part,
/// avec le nonce).
#[derive(Debug, Clone)]
pub struct Verified {
    pub member: MemberId,
    pub nonce: [u8; 16],
    pub body: Vec<u8>,
}

impl Verified {
    pub fn decode<T: for<'de> Deserialize<'de>>(&self) -> Result<T, ProtoError> {
        canonical::decode(&self.body).map_err(|_| ProtoError::Malformed("corps"))
    }
}

/// Vérifie l'enveloppe: forme, taille, horloge, signature.
pub fn open(envelope: &Envelope, op: Op, now: Timestamp) -> Result<Verified, ProtoError> {
    if envelope.body.len() > MAX_BODY_BYTES * 2 {
        return Err(ProtoError::Malformed("corps trop gros"));
    }
    let member = member_from_hex(&envelope.member)?;
    let nonce: [u8; 16] = hex::decode(&envelope.nonce)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(ProtoError::Malformed("nonce"))?;
    let body = URL_SAFE_NO_PAD
        .decode(&envelope.body)
        .map_err(|_| ProtoError::Malformed("corps (base64)"))?;
    if body.len() > MAX_BODY_BYTES {
        return Err(ProtoError::Malformed("corps trop gros"));
    }
    let skew = now.as_secs().abs_diff(envelope.ts);
    if skew > MAX_CLOCK_SKEW_SECS {
        return Err(ProtoError::ClockSkew);
    }
    let sig_bytes: [u8; 64] = hex::decode(&envelope.sig)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or(ProtoError::Malformed("signature"))?;
    let signature = Signature::from_bytes(sig_bytes);
    member
        .verify(
            CONTEXT,
            &signed_bytes(op, &member, envelope.ts, &nonce, &body),
            &signature,
        )
        .map_err(|_| ProtoError::BadSignature)?;
    Ok(Verified {
        member,
        nonce,
        body,
    })
}

impl Route {
    /// La route est-elle recevable pour ce membre à cet instant ? Le certificat doit être valide et
    /// signé par `member`; les champs libres sont bornés.
    pub fn validate(&self, member: &MemberId, now: Timestamp) -> Result<(), ProtoError> {
        self.cert
            .verify(now)
            .map_err(|_| ProtoError::InvalidRoute("certificat d'appareil"))?;
        if self.cert.body.member != *member {
            return Err(ProtoError::InvalidRoute(
                "le certificat est celui d'un autre membre",
            ));
        }
        if self.addrs.len() > MAX_ADDRS {
            return Err(ProtoError::InvalidRoute("trop d'adresses"));
        }
        if self
            .addrs
            .iter()
            .any(|a| a.parse::<std::net::SocketAddr>().is_err())
        {
            return Err(ProtoError::InvalidRoute("adresse illisible"));
        }
        if let Some(url) = &self.relay {
            let ok = url.len() <= MAX_URL_LEN
                && (url.starts_with("https://") || url.starts_with("http://"))
                && url.chars().all(|c| c.is_ascii_graphic());
            if !ok {
                return Err(ProtoError::InvalidRoute("URL du relais"));
            }
        }
        if now.as_secs().abs_diff(self.published_at) > MAX_CLOCK_SKEW_SECS + ROUTE_TTL_SECS {
            return Err(ProtoError::InvalidRoute("date de publication"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use amana_identity::{DeviceIdentity, MemberSeed};

    fn now() -> Timestamp {
        Timestamp::from_secs(1_000_000)
    }

    fn route(member: &MemberIdentity, at: u64) -> Route {
        let device = DeviceIdentity::generate();
        Route {
            cert: member
                .certify_device(device.id(), "nas", now(), None)
                .unwrap(),
            relay: Some("https://relay.example.org".into()),
            addrs: vec!["203.0.113.7:7653".into()],
            published_at: at,
        }
    }

    #[test]
    fn a_sealed_request_opens_and_decodes() {
        let alice = MemberSeed::generate().identity();
        let req = LookupRequest {
            member: member_to_hex(&alice.id()),
        };
        let env = seal(&alice, Op::Lookup, &req, now(), [7; 16]);
        let ok = open(&env, Op::Lookup, now()).unwrap();
        assert_eq!(ok.member, alice.id());
        assert_eq!(ok.nonce, [7; 16]);
        assert_eq!(ok.decode::<LookupRequest>().unwrap(), req);
    }

    #[test]
    fn every_part_of_the_request_is_bound_to_the_signature() {
        let alice = MemberSeed::generate().identity();
        let bob = MemberSeed::generate().identity();
        let req = LookupRequest { member: "x".into() };
        let env = seal(&alice, Op::Lookup, &req, now(), [1; 16]);
        // Une autre opération: refusée (pas de rejeu d'une requête comme une autre).
        assert_eq!(
            open(&env, Op::Publish, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        // Un autre membre, un autre horodatage, un autre nonce, un autre corps.
        let mut e = env.clone();
        e.member = member_to_hex(&bob.id());
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        let mut e = env.clone();
        e.ts += 1;
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        let mut e = env.clone();
        e.nonce = hex::encode([2u8; 16]);
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        let other = seal(
            &alice,
            Op::Lookup,
            &LookupRequest { member: "y".into() },
            now(),
            [1; 16],
        );
        let mut e = env.clone();
        e.body = other.body;
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
        // Une signature d'un autre membre.
        let mut e = env;
        e.sig = seal(&bob, Op::Lookup, &req, now(), [1; 16]).sig;
        assert_eq!(
            open(&e, Op::Lookup, now()).unwrap_err(),
            ProtoError::BadSignature
        );
    }

    #[test]
    fn clock_skew_and_malformed_fields_are_rejected() {
        let alice = MemberSeed::generate().identity();
        let env = seal(
            &alice,
            Op::Lookup,
            &LookupRequest { member: "x".into() },
            now(),
            [1; 16],
        );
        let late = Timestamp::from_secs(now().as_secs() + MAX_CLOCK_SKEW_SECS + 1);
        assert_eq!(
            open(&env, Op::Lookup, late).unwrap_err(),
            ProtoError::ClockSkew
        );
        let early = Timestamp::from_secs(now().as_secs() - MAX_CLOCK_SKEW_SECS - 1);
        assert_eq!(
            open(&env, Op::Lookup, early).unwrap_err(),
            ProtoError::ClockSkew
        );
        let just = Timestamp::from_secs(now().as_secs() + MAX_CLOCK_SKEW_SECS);
        assert!(open(&env, Op::Lookup, just).is_ok());
        for mutate in [
            |e: &mut Envelope| e.member = "zz".into(),
            |e: &mut Envelope| e.member = "ab".repeat(31),
            |e: &mut Envelope| e.nonce = "00".into(),
            |e: &mut Envelope| e.sig = "00".repeat(63),
            |e: &mut Envelope| e.body = "!!pas du base64!!".into(),
            |e: &mut Envelope| e.body = "a".repeat(MAX_BODY_BYTES * 3),
        ] {
            let mut e = env.clone();
            mutate(&mut e);
            assert!(
                matches!(open(&e, Op::Lookup, now()), Err(ProtoError::Malformed(_))),
                "{e:?}"
            );
        }
    }

    #[test]
    fn routes_must_carry_a_valid_certificate_of_the_publishing_member() {
        let alice = MemberSeed::generate().identity();
        let mallory = MemberSeed::generate().identity();
        let good = route(&alice, now().as_secs());
        assert!(good.validate(&alice.id(), now()).is_ok());
        // Le certificat d'un autre membre.
        assert!(matches!(
            route(&mallory, now().as_secs()).validate(&alice.id(), now()),
            Err(ProtoError::InvalidRoute(m)) if m.contains("autre membre")
        ));
        // Certificat falsifié.
        let mut forged = good.clone();
        forged.cert.body.name = "pirate".into();
        assert!(forged.validate(&alice.id(), now()).is_err());
        // Certificat expiré.
        let mut r = good.clone();
        r.cert = alice
            .certify_device(r.cert.body.device, "nas", Timestamp::from_secs(1), Some(10))
            .unwrap();
        assert!(r.validate(&alice.id(), now()).is_err());
    }

    #[test]
    fn free_fields_are_bounded() {
        let alice = MemberSeed::generate().identity();
        let base = route(&alice, now().as_secs());
        let bad = |f: fn(&mut Route)| {
            let mut r = base.clone();
            f(&mut r);
            assert!(r.validate(&alice.id(), now()).is_err());
        };
        bad(|r| r.addrs = vec!["1.2.3.4:1".into(); MAX_ADDRS + 1]);
        bad(|r| r.addrs = vec!["pas une adresse".into()]);
        bad(|r| r.relay = Some("ftp://relay".into()));
        bad(|r| r.relay = Some(format!("https://{}", "a".repeat(MAX_URL_LEN))));
        bad(|r| r.relay = Some("https://re lay".into()));
        bad(|r| r.published_at = 5);
        let mut ok = base;
        ok.addrs = vec!["[2001:db8::1]:7653".into(), "10.0.0.2:1".into()];
        ok.relay = None;
        assert!(ok.validate(&alice.id(), now()).is_ok());
    }

    #[test]
    fn member_ids_roundtrip_as_hex() {
        let alice = MemberSeed::generate().identity();
        let hex = member_to_hex(&alice.id());
        assert_eq!(hex.len(), 64);
        assert_eq!(member_from_hex(&hex).unwrap(), alice.id());
        assert!(member_from_hex("nope").is_err());
    }
}
