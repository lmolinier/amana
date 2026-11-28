use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use amana_crypto::{aead, random_bytes, seal, ExchangePublic, Hash, Signature, SymmetricKey};
use amana_identity::{MemberId, MemberIdentity, MemberPublic};
use amana_shared_kernel::{canonical, Timestamp};
use serde::{Deserialize, Serialize};

use crate::LibraryError;

const CTX_GRANT: &str = "amana/v1/grant";
const GRANT_INFO: &[u8] = b"amana/v1/grant";

/// Identifier of a space.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SpaceId(Hash);

impl SpaceId {
    pub const fn as_hash(&self) -> &Hash {
        &self.0
    }

    /// Rebuilds an identifier read from storage (directory name, message...).
    pub const fn from_hash(hash: Hash) -> Self {
        Self(hash)
    }
}

impl fmt::Debug for SpaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SpaceId({})", self.0.short())
    }
}

impl fmt::Display for SpaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// Key epoch: it increases on each rotation (removal of a reader).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Epoch(u32);

impl Epoch {
    pub const FIRST: Epoch = Epoch(0);

    pub const fn as_u32(self) -> u32 {
        self.0
    }

    pub(crate) const fn next(self) -> Epoch {
        Epoch(self.0 + 1)
    }

    pub(crate) const fn to_be_bytes(self) -> [u8; 4] {
        self.0.to_be_bytes()
    }

    pub(crate) const fn from_be_bytes(bytes: [u8; 4]) -> Epoch {
        Epoch(u32::from_be_bytes(bytes))
    }
}

/// Right of a recipient on a space. Only reading exists for now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpaceRole {
    Reader,
}

/// Which key epochs to hand to the recipient?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryAccess {
    /// Only the current epoch: the recipient cannot read the past encrypted with older
    /// keys.
    CurrentOnly,
    /// All epochs: the recipient reads the whole history.
    FullHistory,
}

/// Result of a key rotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rotation {
    pub new_epoch: Epoch,
    /// Remaining readers, to whom a new [`Grant`] must be issued.
    pub remaining_readers: Vec<MemberPublic>,
}

/// **Space** aggregate: the space's identity and the keys we hold.
///
/// The owner holds all epochs. A reader holds those their [`Grant`] contains. **Contains
/// secret keys**: only to be stored encrypted.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Space {
    id: SpaceId,
    owner: MemberId,
    current: Epoch,
    keys: BTreeMap<Epoch, SymmetricKey>,
    readers: BTreeMap<MemberId, ExchangePublic>,
}

impl Space {
    /// Creates a space owned by `owner`, at epoch 0.
    ///
    /// Epoch keys are derived from the owner's identity
    /// ([`MemberIdentity::derive_space_key`]): see [`Space::recover`].
    pub fn create(owner: &MemberIdentity) -> Self {
        let id = SpaceId(Hash::of_parts(&[
            b"amana/v1/space",
            owner.id().verifying_key().as_bytes(),
            &random_bytes::<16>(),
        ]));
        Self::recover(owner, id, Epoch::FIRST)
    }

    /// Rebuilds a space we own from the identity alone.
    ///
    /// `id` and `current` can be read from the space's heads (public and signed). Readers
    /// are not recovered: re-invite them or take them over from the community.
    pub fn recover(owner: &MemberIdentity, id: SpaceId, current: Epoch) -> Self {
        let keys = (0..=current.0)
            .map(|e| (Epoch(e), owner.derive_space_key(id.0.as_bytes(), e)))
            .collect();
        Self {
            id,
            owner: owner.id(),
            current,
            keys,
            readers: BTreeMap::new(),
        }
    }

    pub fn id(&self) -> SpaceId {
        self.id
    }

    pub fn owner(&self) -> MemberId {
        self.owner
    }

    pub fn current_epoch(&self) -> Epoch {
        self.current
    }

    pub fn is_owned_by(&self, member: &MemberId) -> bool {
        self.owner == *member
    }

    /// Known readers (only populated at the owner).
    pub fn readers(&self) -> impl Iterator<Item = MemberPublic> + '_ {
        self.readers.iter().map(|(id, exchange)| MemberPublic {
            id: *id,
            exchange: *exchange,
        })
    }

    pub(crate) fn key(&self, epoch: Epoch) -> Result<&SymmetricKey, LibraryError> {
        self.keys.get(&epoch).ok_or(LibraryError::MissingKey(epoch))
    }

    pub(crate) fn current_key(&self) -> &SymmetricKey {
        self.keys
            .get(&self.current)
            .expect("the current epoch always has its key")
    }

    /// Encrypts a space object with the current key.
    /// Output: `epoch (4 bytes) || nonce || ciphertext`.
    pub(crate) fn seal_object(&self, kind: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let sealed = aead::seal(
            self.current_key(),
            plaintext,
            &self.object_aad(kind, self.current),
        );
        let mut out = Vec::with_capacity(4 + sealed.len());
        out.extend_from_slice(&self.current.to_be_bytes());
        out.extend_from_slice(&sealed);
        out
    }

    pub(crate) fn open_object(&self, kind: &[u8], bytes: &[u8]) -> Result<Vec<u8>, LibraryError> {
        if bytes.len() < 4 {
            return Err(LibraryError::Corrupted("object too short".into()));
        }
        let epoch = Epoch::from_be_bytes(bytes[..4].try_into().expect("4 bytes"));
        let key = self.key(epoch)?;
        Ok(aead::open(key, &bytes[4..], &self.object_aad(kind, epoch))?)
    }

    fn object_aad(&self, kind: &[u8], epoch: Epoch) -> Vec<u8> {
        let mut aad = Vec::with_capacity(kind.len() + 32 + 4);
        aad.extend_from_slice(kind);
        aad.extend_from_slice(self.id.0.as_bytes());
        aad.extend_from_slice(&epoch.to_be_bytes());
        aad
    }

    // ----- Sharing --------------------------------------------------------------------

    /// Gives `recipient` access to the space. Owner only.
    pub fn grant_to(
        &mut self,
        owner: &MemberIdentity,
        recipient: &MemberPublic,
        history: HistoryAccess,
        now: Timestamp,
    ) -> Result<Grant, LibraryError> {
        if owner.id() != self.owner {
            return Err(LibraryError::NotOwner);
        }
        let epochs: Vec<Epoch> = match history {
            HistoryAccess::CurrentOnly => vec![self.current],
            HistoryAccess::FullHistory => self.keys.keys().copied().collect(),
        };
        let body = GrantBody {
            space: self.id,
            owner: self.owner,
            recipient: recipient.id,
            role: SpaceRole::Reader,
            current_epoch: self.current,
            epochs: epochs.clone(),
            issued_at: now,
        };
        let body_bytes = canonical::encode(&body)?;
        let payload: Vec<(Epoch, SymmetricKey)> =
            epochs.iter().map(|e| (*e, self.keys[e].clone())).collect();
        let payload_bytes = canonical::encode(&payload)?;
        let wrapped = seal::seal_to(&recipient.exchange, GRANT_INFO, &body_bytes, &payload_bytes)?;
        let signature = owner.sign(CTX_GRANT, &signed_bytes(&body_bytes, &wrapped));
        self.readers.insert(recipient.id, recipient.exchange);
        Ok(Grant {
            body,
            wrapped,
            signature,
        })
    }

    /// Removes a reader and moves to a new key epoch.
    ///
    /// Future writes are encrypted with the new key, which the removed reader does not
    /// receive. The caller must issue a new [`Grant`] to each remaining reader
    /// (`remaining_readers`). What the removed reader could already read stays readable to them.
    pub fn revoke_reader(
        &mut self,
        owner: &MemberIdentity,
        reader: MemberId,
    ) -> Result<Rotation, LibraryError> {
        if owner.id() != self.owner {
            return Err(LibraryError::NotOwner);
        }
        if self.readers.remove(&reader).is_none() {
            return Err(LibraryError::UnknownReader);
        }
        let next = self.current.next();
        self.keys
            .insert(next, owner.derive_space_key(self.id.0.as_bytes(), next.0));
        self.current = next;
        Ok(Rotation {
            new_epoch: next,
            remaining_readers: self.readers().collect(),
        })
    }

    /// Opens a received grant and builds a read-capable space from it.
    pub fn from_grant(grant: &Grant, me: &MemberIdentity) -> Result<Self, LibraryError> {
        let (keys, body) = grant.open(me)?;
        Ok(Self {
            id: body.space,
            owner: body.owner,
            current: body.current_epoch,
            keys,
            readers: BTreeMap::new(),
        })
    }

    /// Merges a new grant for the same space (after a key rotation, for example).
    pub fn apply_grant(&mut self, grant: &Grant, me: &MemberIdentity) -> Result<(), LibraryError> {
        let (keys, body) = grant.open(me)?;
        if body.space != self.id || body.owner != self.owner {
            return Err(LibraryError::WrongSpace);
        }
        self.keys.extend(keys);
        if body.current_epoch > self.current {
            self.current = body.current_epoch;
        }
        Ok(())
    }
}

/// Signed content of a grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantBody {
    pub space: SpaceId,
    pub owner: MemberId,
    pub recipient: MemberId,
    pub role: SpaceRole,
    pub current_epoch: Epoch,
    pub epochs: Vec<Epoch>,
    pub issued_at: Timestamp,
}

/// Grant of a space: the keys, wrapped for a recipient, signed by the owner. Can travel
/// through any intermediary without revealing them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub body: GrantBody,
    wrapped: Vec<u8>,
    signature: Signature,
}

impl Grant {
    fn open(
        &self,
        me: &MemberIdentity,
    ) -> Result<(BTreeMap<Epoch, SymmetricKey>, GrantBody), LibraryError> {
        if self.body.recipient != me.id() {
            return Err(LibraryError::GrantNotForYou);
        }
        let body_bytes = canonical::encode(&self.body)?;
        self.body
            .owner
            .verify(
                CTX_GRANT,
                &signed_bytes(&body_bytes, &self.wrapped),
                &self.signature,
            )
            .map_err(|_| LibraryError::InvalidGrant)?;
        let payload_bytes = me
            .open_sealed(GRANT_INFO, &body_bytes, &self.wrapped)
            .map_err(|_| LibraryError::InvalidGrant)?;
        let payload: Vec<(Epoch, SymmetricKey)> = canonical::decode(&payload_bytes)?;

        let announced: BTreeSet<Epoch> = self.body.epochs.iter().copied().collect();
        let delivered: BTreeSet<Epoch> = payload.iter().map(|(e, _)| *e).collect();
        if announced != delivered || !announced.contains(&self.body.current_epoch) {
            return Err(LibraryError::InvalidGrant);
        }
        Ok((payload.into_iter().collect(), self.body.clone()))
    }
}

fn signed_bytes(body_bytes: &[u8], wrapped: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body_bytes.len() + 32);
    out.extend_from_slice(body_bytes);
    out.extend_from_slice(Hash::of(wrapped).as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use amana_identity::MemberSeed;

    fn person() -> MemberIdentity {
        MemberSeed::generate().identity()
    }

    fn t(s: u64) -> Timestamp {
        Timestamp::from_secs(s)
    }

    #[test]
    fn owner_grants_and_reader_opens() {
        let (alice, bob) = (person(), person());
        let mut space = Space::create(&alice);
        let grant = space
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let bobs = Space::from_grant(&grant, &bob).unwrap();
        assert_eq!(bobs.id(), space.id());
        assert_eq!(bobs.owner(), alice.id());
        assert_eq!(bobs.current_epoch(), Epoch::FIRST);
        // Both see the same keys: what one encrypts, the other reads.
        let sealed = space.seal_object(b"k", b"secret");
        assert_eq!(bobs.open_object(b"k", &sealed).unwrap(), b"secret");
        assert_eq!(space.readers().count(), 1);
    }

    #[test]
    fn only_the_owner_can_grant() {
        let (alice, bob, carol) = (person(), person(), person());
        let mut space = Space::create(&alice);
        let grant = space
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let mut bobs = Space::from_grant(&grant, &bob).unwrap();
        assert!(matches!(
            bobs.grant_to(&bob, &carol.public(), HistoryAccess::CurrentOnly, t(2)),
            Err(LibraryError::NotOwner)
        ));
    }

    #[test]
    fn grant_is_useless_to_anyone_else() {
        let (alice, bob, eve) = (person(), person(), person());
        let mut space = Space::create(&alice);
        let grant = space
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        assert!(matches!(
            Space::from_grant(&grant, &eve),
            Err(LibraryError::GrantNotForYou)
        ));
        // Eve rewrites the recipient to her own name: the owner's signature no longer holds.
        let mut forged = grant.clone();
        forged.body.recipient = eve.id();
        assert!(matches!(
            Space::from_grant(&forged, &eve),
            Err(LibraryError::InvalidGrant)
        ));
    }

    #[test]
    fn tampered_grants_are_rejected() {
        let (alice, bob) = (person(), person());
        let mut space = Space::create(&alice);
        let grant = space
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();

        let mut body_changed = grant.clone();
        body_changed.body.current_epoch = Epoch(9);
        assert!(Space::from_grant(&body_changed, &bob).is_err());

        let mut wrapped_changed = grant.clone();
        let last = wrapped_changed.wrapped.len() - 1;
        wrapped_changed.wrapped[last] ^= 1;
        assert!(Space::from_grant(&wrapped_changed, &bob).is_err());
    }

    #[test]
    fn grant_signed_by_a_stranger_is_rejected() {
        let (alice, bob, mallory) = (person(), person(), person());
        let mut real = Space::create(&alice);
        // Mallory forges a grant "from Alice" with her own signing key.
        let mut fake = real
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let body_bytes = canonical::encode(&fake.body).unwrap();
        fake.signature = mallory.sign(CTX_GRANT, &signed_bytes(&body_bytes, &fake.wrapped));
        assert!(matches!(
            Space::from_grant(&fake, &bob),
            Err(LibraryError::InvalidGrant)
        ));
    }

    #[test]
    fn revoking_rotates_the_key_and_excludes_the_reader_from_new_data() {
        let (alice, bob, carol) = (person(), person(), person());
        let mut space = Space::create(&alice);
        let g_bob = space
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let g_carol = space
            .grant_to(&alice, &carol.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let mut bobs = Space::from_grant(&g_bob, &bob).unwrap();
        let mut carols = Space::from_grant(&g_carol, &carol).unwrap();
        let before = space.seal_object(b"k", b"before");

        let rotation = space.revoke_reader(&alice, bob.id()).unwrap();
        assert_eq!(rotation.new_epoch, Epoch(1));
        assert_eq!(
            rotation
                .remaining_readers
                .iter()
                .map(|m| m.id)
                .collect::<Vec<_>>(),
            vec![carol.id()]
        );
        let after = space.seal_object(b"k", b"after");

        // Carol receives the new key; Bob keeps only the old one.
        let g_carol2 = space
            .grant_to(&alice, &carol.public(), HistoryAccess::CurrentOnly, t(2))
            .unwrap();
        carols.apply_grant(&g_carol2, &carol).unwrap();
        assert_eq!(carols.open_object(b"k", &after).unwrap(), b"after");
        assert_eq!(bobs.open_object(b"k", &before).unwrap(), b"before");
        assert!(matches!(
            bobs.open_object(b"k", &after),
            Err(LibraryError::MissingKey(Epoch(1)))
        ));
        // A former reader cannot get a key re-issued to themselves.
        assert!(matches!(
            bobs.apply_grant(&g_carol2, &bob),
            Err(LibraryError::GrantNotForYou)
        ));
    }

    #[test]
    fn history_access_controls_which_epochs_are_delivered() {
        let (alice, bob, carol) = (person(), person(), person());
        let mut space = Space::create(&alice);
        let g = space
            .grant_to(&alice, &carol.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let _ = g;
        let old = space.seal_object(b"k", b"old");
        space.revoke_reader(&alice, carol.id()).unwrap();

        let current_only = space
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(2))
            .unwrap();
        let full = space
            .grant_to(&alice, &bob.public(), HistoryAccess::FullHistory, t(2))
            .unwrap();
        let s1 = Space::from_grant(&current_only, &bob).unwrap();
        let s2 = Space::from_grant(&full, &bob).unwrap();
        assert!(s1.open_object(b"k", &old).is_err());
        assert_eq!(s2.open_object(b"k", &old).unwrap(), b"old");
    }

    #[test]
    fn owner_recovers_every_epoch_from_the_identity_alone() {
        let alice = person();
        let bob = person();
        let mut space = Space::create(&alice);
        space
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let old = space.seal_object(b"k", b"epoch 0");
        space.revoke_reader(&alice, bob.id()).unwrap();
        let new = space.seal_object(b"k", b"epoch 1");

        // The device is lost: only the identity (24 words), the id and the epoch remain.
        let recovered = Space::recover(&alice, space.id(), space.current_epoch());
        assert_eq!(recovered.open_object(b"k", &old).unwrap(), b"epoch 0");
        assert_eq!(recovered.open_object(b"k", &new).unwrap(), b"epoch 1");
        assert_eq!(recovered.current_epoch(), Epoch(1));
    }

    #[test]
    fn revoking_an_unknown_reader_or_without_ownership_fails() {
        let (alice, bob) = (person(), person());
        let mut space = Space::create(&alice);
        assert!(matches!(
            space.revoke_reader(&alice, bob.id()),
            Err(LibraryError::UnknownReader)
        ));
        assert!(matches!(
            space.revoke_reader(&bob, alice.id()),
            Err(LibraryError::NotOwner)
        ));
    }

    #[test]
    fn objects_are_bound_to_their_kind_and_space() {
        let alice = person();
        let space = Space::create(&alice);
        let other = Space::create(&alice);
        let sealed = space.seal_object(b"dir", b"x");
        assert!(space.open_object(b"chunk", &sealed).is_err());
        assert!(other.open_object(b"dir", &sealed).is_err());
    }

    #[test]
    fn apply_grant_refuses_another_space() {
        let (alice, bob) = (person(), person());
        let mut a = Space::create(&alice);
        let mut b = Space::create(&alice);
        let ga = a
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let gb = b
            .grant_to(&alice, &bob.public(), HistoryAccess::CurrentOnly, t(1))
            .unwrap();
        let mut bobs_a = Space::from_grant(&ga, &bob).unwrap();
        assert!(matches!(
            bobs_a.apply_grant(&gb, &bob),
            Err(LibraryError::WrongSpace)
        ));
    }
}
