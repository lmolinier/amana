use std::{collections::BTreeMap, fmt};

use amana_crypto::{random_bytes, Hash};
use amana_identity::{MemberId, MemberIdentity};
use amana_shared_kernel::Timestamp;
use serde::{Deserialize, Serialize};

use crate::Demotion;
use crate::{
    model::{invitation_id, join_proof},
    CommunityError, CommunityId, CommunityRoot, Invitation, JoinRequest, MembershipCert,
    Revocation, Role,
};

/// Pending invitation, admin side. **Contains the secret token.**
#[derive(Clone, Serialize, Deserialize)]
struct PendingInvitation {
    token: [u8; 32],
    inviter: MemberId,
    expires_at: Timestamp,
}

impl fmt::Debug for PendingInvitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingInvitation")
            .field("inviter", &self.inviter)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Update replicable between members (roster synchronization).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommunityUpdate {
    Cert(MembershipCert),
    Revocation(Revocation),
    /// Appended last: the order of the variants is the wire format.
    Demotion(Demotion),
}

/// Domain events, to be consumed by other contexts (replication, network...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommunityEvent {
    InvitationIssued { inviter: MemberId },
    MemberAdmitted { member: MemberId, role: Role },
    MemberRevoked { member: MemberId },
    MemberDemoted { member: MemberId },
}

/// Result of applying a batch of updates.
#[derive(Debug, Default)]
pub struct ApplyReport {
    /// Updates that actually changed the state (excluding already-known duplicates).
    pub applied: usize,
    pub rejected: Vec<CommunityError>,
}

/// **Community** aggregate: a node's local view of its community.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Community {
    root: CommunityRoot,
    /// All known certificates, including those of revoked members (history
    /// needed to validate the certificates they issued before their revocation).
    members: BTreeMap<MemberId, MembershipCert>,
    revoked: BTreeMap<MemberId, Revocation>,
    pending: BTreeMap<Hash, PendingInvitation>,
    /// Appended last (stored positionally): the format before it is [`CommunityV1`].
    demoted: BTreeMap<MemberId, Demotion>,
    #[serde(skip)]
    events: Vec<CommunityEvent>,
}

/// Previous stored format of a community (without demotions), re-read and migrated.
#[derive(Serialize, Deserialize)]
pub struct CommunityV1 {
    root: CommunityRoot,
    members: BTreeMap<MemberId, MembershipCert>,
    revoked: BTreeMap<MemberId, Revocation>,
    pending: BTreeMap<Hash, PendingInvitation>,
}

impl Community {
    /// The community in its previous stored layout (to test the migration from it).
    #[doc(hidden)]
    pub fn to_v1(&self) -> CommunityV1 {
        CommunityV1 {
            root: self.root.clone(),
            members: self.members.clone(),
            revoked: self.revoked.clone(),
            pending: self.pending.clone(),
        }
    }
}

impl From<CommunityV1> for Community {
    fn from(v1: CommunityV1) -> Self {
        Self {
            root: v1.root,
            members: v1.members,
            revoked: v1.revoked,
            pending: v1.pending,
            demoted: BTreeMap::new(),
            events: Vec::new(),
        }
    }
}

impl Community {
    // ----- Creation and joining --------------------------------------------------------

    /// Founds a community. The founder is its root of trust.
    pub fn found(
        founder: &MemberIdentity,
        name: &str,
        now: Timestamp,
    ) -> Result<Self, CommunityError> {
        let root = CommunityRoot::new(founder.id(), name)?;
        let cert = MembershipCert::issue(founder, root.id(), founder.id(), Role::Admin, now, None)?;
        let mut community = Self::from_root(root);
        community.members.insert(founder.id(), cert);
        community.events.push(CommunityEvent::MemberAdmitted {
            member: founder.id(),
            role: Role::Admin,
        });
        Ok(community)
    }

    /// Empty view of a community of which only the origin is known. Updates
    /// then arrive through [`Community::apply`] or [`Community::apply_many`].
    pub fn from_root(root: CommunityRoot) -> Self {
        Self {
            root,
            members: BTreeMap::new(),
            revoked: BTreeMap::new(),
            pending: BTreeMap::new(),
            demoted: BTreeMap::new(),
            events: Vec::new(),
        }
    }

    /// A guest joins the community with the certificate received from the admin.
    ///
    /// Verifies the whole chain: community origin, admin certificates
    /// up to the founder, then the personal certificate.
    pub fn join(
        invitation: &Invitation,
        cert: MembershipCert,
        me: &MemberIdentity,
        now: Timestamp,
    ) -> Result<Self, CommunityError> {
        let mut community = Self::from_root(invitation.root.clone());
        let updates = invitation
            .admin_certs
            .iter()
            .cloned()
            .map(CommunityUpdate::Cert)
            .collect();
        let report = community.apply_many(updates, now);
        if let Some(err) = report.rejected.into_iter().next() {
            return Err(err);
        }
        if !community.admin_at(&invitation.inviter.id, now) {
            return Err(CommunityError::IssuerNotAuthorized);
        }
        if cert.body.member != me.id() {
            return Err(CommunityError::CertificateNotForYou);
        }
        if cert.body.issuer != invitation.inviter.id || cert.body.role != Role::Member {
            return Err(CommunityError::IssuerNotAuthorized);
        }
        community.apply_cert(cert, now)?;
        community.events.clear();
        Ok(community)
    }

    // ----- Reading ---------------------------------------------------------------------

    pub fn id(&self) -> CommunityId {
        self.root.id()
    }

    pub fn name(&self) -> &str {
        &self.root.name
    }

    pub fn root(&self) -> &CommunityRoot {
        &self.root
    }

    pub fn founder(&self) -> MemberId {
        self.root.founder
    }

    /// A member's current role, `None` if unknown, expired or revoked.
    pub fn role_of(&self, member: &MemberId, now: Timestamp) -> Option<Role> {
        if self.is_revoked(member, now) {
            return None;
        }
        let cert = self.members.get(member)?;
        if cert.is_expired(now) {
            return None;
        }
        Some(self.role_at(cert, now))
    }

    /// The role a certificate gives at `at`: an administrator certificate is an ordinary
    /// membership from the date of a demotion issued after it.
    fn role_at(&self, cert: &MembershipCert, at: Timestamp) -> Role {
        match (cert.body.role, self.demoted.get(&cert.body.member)) {
            (Role::Admin, Some(d))
                if d.body.demoted_at >= cert.body.issued_at && d.body.demoted_at <= at =>
            {
                Role::Member
            }
            (role, _) => role,
        }
    }

    /// A member's certificate as known locally (to present to a peer).
    pub fn certificate_of(&self, member: &MemberId) -> Option<&MembershipCert> {
        self.members.get(member)
    }

    pub fn is_revoked(&self, member: &MemberId, now: Timestamp) -> bool {
        self.revoked
            .get(member)
            .is_some_and(|r| r.body.revoked_at <= now)
    }

    /// Active members, sorted by identifier.
    pub fn roster(&self, now: Timestamp) -> Vec<(MemberId, Role)> {
        self.members
            .keys()
            .filter_map(|id| self.role_of(id, now).map(|role| (*id, role)))
            .collect()
    }

    pub fn revoked_members(&self) -> Vec<MemberId> {
        self.revoked.keys().copied().collect()
    }

    /// Verifies the certificate presented by a peer and returns its role.
    ///
    /// No server is involved: the signature, the chain up to the founder, expiry
    /// and locally known revocations are enough.
    pub fn authorize_peer(
        &self,
        cert: &MembershipCert,
        now: Timestamp,
    ) -> Result<Role, CommunityError> {
        self.check_cert(cert, now)?;
        if self.is_revoked(&cert.body.member, now) {
            return Err(CommunityError::MemberRevoked);
        }
        Ok(self.role_at(cert, now))
    }

    /// Events accumulated since the last call.
    pub fn take_events(&mut self) -> Vec<CommunityEvent> {
        std::mem::take(&mut self.events)
    }

    /// The whole roster as updates, to synchronize a peer.
    pub fn export_updates(&self) -> Vec<CommunityUpdate> {
        self.members
            .values()
            .cloned()
            .map(CommunityUpdate::Cert)
            .chain(
                self.revoked
                    .values()
                    .cloned()
                    .map(CommunityUpdate::Revocation),
            )
            .chain(
                self.demoted
                    .values()
                    .cloned()
                    .map(CommunityUpdate::Demotion),
            )
            .collect()
    }

    // ----- Invitation and admission -----------------------------------------------------

    /// Creates a single-use invitation. Restricted to admins.
    pub fn invite(
        &mut self,
        admin: &MemberIdentity,
        now: Timestamp,
        ttl_secs: u64,
    ) -> Result<Invitation, CommunityError> {
        if !self.admin_at(&admin.id(), now) {
            return Err(CommunityError::NotAdmin);
        }
        self.pending.retain(|_, p| now < p.expires_at);

        let token: [u8; 32] = random_bytes();
        let expires_at = now.plus_secs(ttl_secs);
        self.pending.insert(
            invitation_id(&token),
            PendingInvitation {
                token,
                inviter: admin.id(),
                expires_at,
            },
        );
        let admin_certs = self
            .members
            .values()
            .filter(|c| {
                self.role_at(c, now) == Role::Admin && !self.is_revoked(&c.body.member, now)
            })
            .cloned()
            .collect();
        self.events.push(CommunityEvent::InvitationIssued {
            inviter: admin.id(),
        });
        Ok(Invitation {
            root: self.root.clone(),
            inviter: admin.public(),
            admin_certs,
            token,
            expires_at,
        })
    }

    /// Admits an applicant. **The admin must have had the applicant's fingerprint**
    /// ([`JoinRequest::applicant_fingerprint`]) **confirmed** before this call.
    pub fn admit(
        &mut self,
        admin: &MemberIdentity,
        request: &JoinRequest,
        now: Timestamp,
    ) -> Result<MembershipCert, CommunityError> {
        if !self.admin_at(&admin.id(), now) {
            return Err(CommunityError::NotAdmin);
        }
        if request.body.community != self.id() {
            return Err(CommunityError::WrongCommunity);
        }
        request.verify_signature()?;

        let pending = self
            .pending
            .get(&request.body.invitation_id)
            .cloned()
            .ok_or(CommunityError::UnknownInvitation)?;
        if now >= pending.expires_at {
            self.pending.remove(&request.body.invitation_id);
            return Err(CommunityError::InvitationExpired);
        }
        if pending.inviter != admin.id() {
            return Err(CommunityError::NotTheInviter);
        }
        let expected = join_proof(&pending.token, &self.id(), &request.body.applicant);
        if !expected.ct_eq(&request.body.proof) {
            return Err(CommunityError::InvalidInvitationProof);
        }

        let applicant = request.body.applicant.id;
        if self.revoked.contains_key(&applicant) {
            return Err(CommunityError::MemberRevoked);
        }
        if self.role_of(&applicant, now).is_some() {
            return Err(CommunityError::AlreadyMember);
        }

        let cert = MembershipCert::issue(admin, self.id(), applicant, Role::Member, now, None)?;
        self.apply_cert(cert.clone(), now)?;
        self.pending.remove(&request.body.invitation_id);
        Ok(cert)
    }

    // ----- Governance ------------------------------------------------------------------

    /// Removes a member. An admin removes ordinary members; only the
    /// founder removes an admin; the founder cannot be removed.
    pub fn remove_member(
        &mut self,
        admin: &MemberIdentity,
        member: MemberId,
        now: Timestamp,
    ) -> Result<Revocation, CommunityError> {
        if member == self.root.founder {
            return Err(CommunityError::CannotRevokeFounder);
        }
        if !self.admin_at(&admin.id(), now) {
            return Err(CommunityError::NotAdmin);
        }
        if !self.members.contains_key(&member) {
            return Err(CommunityError::UnknownMember);
        }
        if self.is_revoked(&member, now) {
            return Err(CommunityError::MemberRevoked);
        }
        let target_is_admin = self.role_of(&member, now) == Some(Role::Admin);
        if target_is_admin && admin.id() != self.root.founder {
            return Err(CommunityError::NotFounder);
        }
        let revocation = Revocation::issue(admin, self.id(), member, now)?;
        self.apply_revocation(revocation.clone(), now)?;
        Ok(revocation)
    }

    /// Appoints a member as admin. Restricted to the founder.
    pub fn promote(
        &mut self,
        founder: &MemberIdentity,
        member: MemberId,
        now: Timestamp,
    ) -> Result<MembershipCert, CommunityError> {
        if founder.id() != self.root.founder {
            return Err(CommunityError::NotFounder);
        }
        match self.role_of(&member, now) {
            None => Err(CommunityError::UnknownMember),
            Some(Role::Admin) => Err(CommunityError::AlreadyMember),
            Some(Role::Member) => {
                // A certificate replaces the previous one only if it is strictly newer: admitted
                // and promoted within the same second, the promotion would silently be ignored.
                let after = self
                    .members
                    .get(&member)
                    .map_or(0, |c| c.body.issued_at.as_secs() + 1)
                    .max(
                        self.demoted
                            .get(&member)
                            .map_or(0, |d| d.body.demoted_at.as_secs() + 1),
                    );
                let at = Timestamp::from_secs(now.as_secs().max(after));
                let cert =
                    MembershipCert::issue(founder, self.id(), member, Role::Admin, at, None)?;
                self.apply_cert(cert.clone(), now)?;
                Ok(cert)
            }
        }
    }

    /// Makes an administrator an ordinary member again. Restricted to the founder, who cannot be
    /// demoted: the community always has an administrator. What the member did as an
    /// administrator before stays valid.
    pub fn demote(
        &mut self,
        founder: &MemberIdentity,
        member: MemberId,
        now: Timestamp,
    ) -> Result<Demotion, CommunityError> {
        if founder.id() != self.root.founder {
            return Err(CommunityError::NotFounder);
        }
        if member == self.root.founder {
            return Err(CommunityError::CannotDemoteFounder);
        }
        let demoted = self.members.get(&member).is_some_and(|c| {
            self.demoted
                .get(&member)
                .is_some_and(|d| d.body.demoted_at >= c.body.issued_at)
        });
        match self.role_of(&member, now) {
            None => Err(CommunityError::UnknownMember),
            Some(Role::Member) => Err(CommunityError::NotAnAdmin),
            Some(Role::Admin) if demoted => Err(CommunityError::NotAnAdmin),
            Some(Role::Admin) => {
                // Not before the certificate it ends (a promotion may be dated a second ahead).
                let after = self
                    .members
                    .get(&member)
                    .map_or(0, |c| c.body.issued_at.as_secs());
                let at = Timestamp::from_secs(now.as_secs().max(after));
                let demotion = Demotion::issue(founder, self.id(), member, at)?;
                self.apply_demotion(demotion.clone(), now)?;
                Ok(demotion)
            }
        }
    }

    // ----- Synchronization -------------------------------------------------------------

    /// Applies an update received from a peer, after full verification.
    /// Returns `true` if the state changed.
    pub fn apply(
        &mut self,
        update: CommunityUpdate,
        now: Timestamp,
    ) -> Result<bool, CommunityError> {
        match update {
            CommunityUpdate::Cert(cert) => self.apply_cert(cert, now),
            CommunityUpdate::Revocation(rev) => self.apply_revocation(rev, now),
            CommunityUpdate::Demotion(d) => self.apply_demotion(d, now),
        }
    }

    /// Applies a batch of updates **regardless of their order**: those whose
    /// issuer is not yet known are retried as long as the batch makes progress.
    pub fn apply_many(&mut self, updates: Vec<CommunityUpdate>, now: Timestamp) -> ApplyReport {
        let mut report = ApplyReport::default();
        let mut queue = updates;
        loop {
            let mut retry = Vec::new();
            let mut progressed = false;
            for update in queue {
                match self.apply(update.clone(), now) {
                    Ok(changed) => {
                        // An already-known update is valid but changes nothing.
                        if changed {
                            report.applied += 1;
                        }
                        progressed = true;
                    }
                    Err(CommunityError::IssuerNotAuthorized) => retry.push(update),
                    Err(e) => report.rejected.push(e),
                }
            }
            if retry.is_empty() {
                break;
            }
            if !progressed {
                report
                    .rejected
                    .extend(retry.iter().map(|_| CommunityError::IssuerNotAuthorized));
                break;
            }
            queue = retry;
        }
        report
    }

    fn apply_cert(&mut self, cert: MembershipCert, now: Timestamp) -> Result<bool, CommunityError> {
        self.check_cert(&cert, now)?;
        let member = cert.body.member;
        if let Some(existing) = self.members.get(&member) {
            if existing.body.issued_at >= cert.body.issued_at {
                return Ok(false);
            }
        }
        let role = cert.body.role;
        self.members.insert(member, cert);
        // An admin revocation is only valid if it comes from the founder.
        // If it arrived before its target's admin certificate, we drop it
        // now: the result does not depend on the order of reception.
        if role == Role::Admin {
            if let Some(rev) = self.revoked.get(&member) {
                if rev.body.issuer != self.root.founder {
                    self.revoked.remove(&member);
                }
            }
        }
        self.events
            .push(CommunityEvent::MemberAdmitted { member, role });
        Ok(true)
    }

    fn apply_revocation(
        &mut self,
        rev: Revocation,
        _now: Timestamp,
    ) -> Result<bool, CommunityError> {
        if rev.body.community != self.id() {
            return Err(CommunityError::WrongCommunity);
        }
        rev.verify_signature()?;
        let issuer = rev.body.issuer;
        let target = rev.body.member;
        if target == self.root.founder {
            return Err(CommunityError::CannotRevokeFounder);
        }
        if !self.admin_at(&issuer, rev.body.revoked_at) {
            return Err(CommunityError::IssuerNotAuthorized);
        }
        let target_is_admin = self
            .members
            .get(&target)
            .is_some_and(|c| self.role_at(c, rev.body.revoked_at) == Role::Admin);
        if target_is_admin && issuer != self.root.founder {
            return Err(CommunityError::IssuerNotAuthorized);
        }
        if let Some(existing) = self.revoked.get(&target) {
            if existing.body.revoked_at <= rev.body.revoked_at {
                return Ok(false);
            }
        }
        self.revoked.insert(target, rev);
        self.events
            .push(CommunityEvent::MemberRevoked { member: target });
        Ok(true)
    }

    fn apply_demotion(&mut self, d: Demotion, _now: Timestamp) -> Result<bool, CommunityError> {
        if d.body.community != self.id() {
            return Err(CommunityError::WrongCommunity);
        }
        d.verify_signature()?;
        if d.body.issuer != self.root.founder {
            return Err(CommunityError::IssuerNotAuthorized);
        }
        if d.body.member == self.root.founder {
            return Err(CommunityError::CannotDemoteFounder);
        }
        if let Some(existing) = self.demoted.get(&d.body.member) {
            if existing.body.demoted_at >= d.body.demoted_at {
                return Ok(false);
            }
        }
        let member = d.body.member;
        self.demoted.insert(member, d);
        self.events.push(CommunityEvent::MemberDemoted { member });
        Ok(true)
    }

    // ----- Validation rules ------------------------------------------------------------

    /// A certificate is acceptable if its signature is valid, it is not expired, it
    /// was not issued after its holder's revocation, and its issuer had the
    /// authority to issue it at the time of issuance.
    fn check_cert(&self, cert: &MembershipCert, now: Timestamp) -> Result<(), CommunityError> {
        let body = &cert.body;
        if body.community != self.id() {
            return Err(CommunityError::WrongCommunity);
        }
        cert.verify_signature()?;
        if cert.is_expired(now) {
            return Err(CommunityError::Expired);
        }
        if let Some(rev) = self.revoked.get(&body.member) {
            if body.issued_at >= rev.body.revoked_at {
                return Err(CommunityError::MemberRevoked);
            }
        }
        let founder = self.root.founder;
        let authorized = if body.member == founder {
            body.issuer == founder && body.role == Role::Admin
        } else {
            match body.role {
                Role::Admin => body.issuer == founder,
                Role::Member => self.admin_at(&body.issuer, body.issued_at),
            }
        };
        if authorized {
            Ok(())
        } else {
            Err(CommunityError::IssuerNotAuthorized)
        }
    }

    /// Was `member` an admin at instant `at`?
    fn admin_at(&self, member: &MemberId, at: Timestamp) -> bool {
        if *member == self.root.founder {
            return true;
        }
        let Some(cert) = self.members.get(member) else {
            return false;
        };
        if cert.body.role != Role::Admin || cert.is_expired(at) {
            return false;
        }
        // Demoted: an administrator until then.
        if self.role_at(cert, at) != Role::Admin {
            return false;
        }
        match self.revoked.get(member) {
            Some(rev) => at < rev.body.revoked_at,
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use amana_identity::MemberSeed;

    fn t(secs: u64) -> Timestamp {
        Timestamp::from_secs(secs)
    }

    fn person() -> MemberIdentity {
        MemberSeed::generate().identity()
    }

    /// Alice founds, Bob joins. Returns (Alice's community, Bob's view).
    fn alice_and_bob(alice: &MemberIdentity, bob: &MemberIdentity) -> (Community, Community) {
        let mut ca = Community::found(alice, "Family", t(0)).unwrap();
        let inv = ca.invite(alice, t(1), 3600).unwrap();
        let req = JoinRequest::new(&inv, bob).unwrap();
        let cert = ca.admit(alice, &req, t(2)).unwrap();
        let cb = Community::join(&inv, cert, bob, t(3)).unwrap();
        (ca, cb)
    }

    #[test]
    fn founder_is_admin_of_a_new_community() {
        let alice = person();
        let c = Community::found(&alice, "Family", t(0)).unwrap();
        assert_eq!(c.role_of(&alice.id(), t(1)), Some(Role::Admin));
        assert_eq!(c.roster(t(1)), vec![(alice.id(), Role::Admin)]);
        assert_eq!(c.name(), "Family");
    }

    #[test]
    fn invalid_names_are_rejected() {
        let alice = person();
        assert_eq!(
            Community::found(&alice, "  ", t(0)).err(),
            Some(CommunityError::InvalidName)
        );
        assert!(Community::found(&alice, &"x".repeat(65), t(0)).is_err());
    }

    #[test]
    fn community_ids_are_unique_even_for_same_founder_and_name() {
        let alice = person();
        let a = Community::found(&alice, "Family", t(0)).unwrap();
        let b = Community::found(&alice, "Family", t(0)).unwrap();
        assert_ne!(a.id(), b.id());
    }

    #[test]
    fn full_join_flow() {
        let (alice, bob) = (person(), person());
        let (ca, cb) = alice_and_bob(&alice, &bob);
        assert_eq!(ca.id(), cb.id());
        assert_eq!(ca.role_of(&bob.id(), t(5)), Some(Role::Member));
        assert_eq!(cb.role_of(&alice.id(), t(5)), Some(Role::Admin));
        assert_eq!(cb.role_of(&bob.id(), t(5)), Some(Role::Member));
    }

    #[test]
    fn peers_authenticate_each_other_with_certificates() {
        let (alice, bob) = (person(), person());
        let (ca, cb) = alice_and_bob(&alice, &bob);
        let bob_cert = ca.members.get(&bob.id()).unwrap().clone();
        assert_eq!(ca.authorize_peer(&bob_cert, t(10)), Ok(Role::Member));
        assert_eq!(cb.authorize_peer(&bob_cert, t(10)), Ok(Role::Member));
    }

    #[test]
    fn invitation_is_single_use() {
        let (alice, bob, carol) = (person(), person(), person());
        let mut ca = Community::found(&alice, "Family", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 3600).unwrap();
        ca.admit(&alice, &JoinRequest::new(&inv, &bob).unwrap(), t(2))
            .unwrap();
        assert_eq!(
            ca.admit(&alice, &JoinRequest::new(&inv, &carol).unwrap(), t(3))
                .err(),
            Some(CommunityError::UnknownInvitation)
        );
    }

    #[test]
    fn invitation_expires() {
        let (alice, bob) = (person(), person());
        let mut ca = Community::found(&alice, "Family", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 60).unwrap();
        let req = JoinRequest::new(&inv, &bob).unwrap();
        assert_eq!(
            ca.admit(&alice, &req, t(61)).err(),
            Some(CommunityError::InvitationExpired)
        );
    }

    #[test]
    fn request_without_the_token_is_refused() {
        let (alice, eve) = (person(), person());
        let mut ca = Community::found(&alice, "Family", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 3600).unwrap();
        // Eve knows the invitation's public identifier but not the token.
        let mut guessed = inv.clone();
        guessed.token = [0; 32];
        let mut req = JoinRequest::new(&guessed, &eve).unwrap();
        req.body.invitation_id = inv.invitation_id();
        // She re-signs her request with her own key.
        let bytes = amana_shared_kernel::canonical::encode(&req.body).unwrap();
        req.signature = eve.sign(crate::model::CTX_JOIN, &bytes);
        assert_eq!(
            ca.admit(&alice, &req, t(2)).err(),
            Some(CommunityError::InvalidInvitationProof)
        );
    }

    #[test]
    fn intercepted_request_cannot_be_redirected_to_another_key() {
        let (alice, bob, eve) = (person(), person(), person());
        let mut ca = Community::found(&alice, "Family", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 3600).unwrap();
        let mut req = JoinRequest::new(&inv, &bob).unwrap();
        // Eve replaces Bob's key with her own and re-signs.
        req.body.applicant = eve.public();
        let bytes = amana_shared_kernel::canonical::encode(&req.body).unwrap();
        req.signature = eve.sign(crate::model::CTX_JOIN, &bytes);
        assert_eq!(
            ca.admit(&alice, &req, t(2)).err(),
            Some(CommunityError::InvalidInvitationProof)
        );
    }

    #[test]
    fn tampered_request_is_refused() {
        let (alice, bob) = (person(), person());
        let mut ca = Community::found(&alice, "Family", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 3600).unwrap();
        let mut req = JoinRequest::new(&inv, &bob).unwrap();
        req.body.proof = Hash::of(b"other");
        assert_eq!(
            ca.admit(&alice, &req, t(2)).err(),
            Some(CommunityError::InvalidSignature)
        );
    }

    #[test]
    fn a_promotion_in_the_same_second_as_the_admission_still_takes_effect() {
        let (alice, bob) = (person(), person());
        let (mut ca, mut cb) = alice_and_bob(&alice, &bob);
        let admitted = ca.certificate_of(&bob.id()).unwrap().body.issued_at;
        let cert = ca.promote(&alice, bob.id(), admitted).unwrap();
        assert_eq!(ca.role_of(&bob.id(), t(100)), Some(Role::Admin));
        // The other members take it too.
        assert!(cb.apply(CommunityUpdate::Cert(cert), t(100)).unwrap());
        assert_eq!(cb.role_of(&bob.id(), t(100)), Some(Role::Admin));
    }

    #[test]
    fn a_demoted_admin_is_a_member_again_and_what_they_did_before_stays_valid() {
        let (alice, bob, carol) = (person(), person(), person());
        let (mut ca, mut cb) = alice_and_bob(&alice, &bob);
        let promo = ca.promote(&alice, bob.id(), t(10)).unwrap();
        cb.apply(CommunityUpdate::Cert(promo), t(10)).unwrap();
        // Bob, an administrator, admits Carol.
        let inv = cb.invite(&bob, t(12), 600).unwrap();
        let req = JoinRequest::new(&inv, &carol).unwrap();
        let carol_cert = cb.admit(&bob, &req, t(13)).unwrap();
        ca.apply(CommunityUpdate::Cert(carol_cert.clone()), t(14))
            .unwrap();

        // Only the founder demotes; neither the founder nor an ordinary member can be demoted.
        assert_eq!(
            cb.demote(&bob, bob.id(), t(20)).err(),
            Some(CommunityError::NotFounder)
        );
        assert_eq!(
            ca.demote(&alice, alice.id(), t(20)).err(),
            Some(CommunityError::CannotDemoteFounder)
        );
        assert_eq!(
            ca.demote(&alice, carol.id(), t(20)).err(),
            Some(CommunityError::NotAnAdmin)
        );
        assert_eq!(
            ca.demote(&alice, person().id(), t(20)).err(),
            Some(CommunityError::UnknownMember)
        );

        let demotion = ca.demote(&alice, bob.id(), t(20)).unwrap();
        assert_eq!(ca.role_of(&bob.id(), t(21)), Some(Role::Member));
        assert_eq!(ca.role_of(&alice.id(), t(21)), Some(Role::Admin));
        // He cannot invite any more, and the founder cannot demote him twice.
        assert!(ca.invite(&bob, t(21), 60).is_err());
        assert_eq!(
            ca.demote(&alice, bob.id(), t(22)).err(),
            Some(CommunityError::NotAnAdmin)
        );
        // Bob learns it; his earlier certificate for Carol still verifies.
        assert!(cb
            .apply(CommunityUpdate::Demotion(demotion.clone()), t(21))
            .unwrap());
        assert!(!cb
            .apply(CommunityUpdate::Demotion(demotion.clone()), t(21))
            .unwrap());
        assert_eq!(cb.role_of(&bob.id(), t(21)), Some(Role::Member));
        assert_eq!(
            cb.invite(&bob, t(22), 60).err(),
            Some(CommunityError::NotAdmin)
        );
        assert_eq!(ca.authorize_peer(&carol_cert, t(30)), Ok(Role::Member));

        // A newcomer rebuilds the whole roster from the export, in any order.
        let mut fresh = Community::from_root(ca.root().clone());
        let mut updates = ca.export_updates();
        updates.reverse();
        let report = fresh.apply_many(updates, t(30));
        assert!(report.rejected.is_empty(), "{:?}", report.rejected);
        assert_eq!(fresh.role_of(&bob.id(), t(30)), Some(Role::Member));
        assert_eq!(fresh.role_of(&carol.id(), t(30)), Some(Role::Member));

        // The founder can appoint him again afterwards.
        let again = ca.promote(&alice, bob.id(), t(25)).unwrap();
        assert_eq!(ca.role_of(&bob.id(), t(26)), Some(Role::Admin));
        assert!(cb.apply(CommunityUpdate::Cert(again), t(26)).unwrap());
        assert_eq!(cb.role_of(&bob.id(), t(26)), Some(Role::Admin));
    }

    #[test]
    fn a_demotion_is_signed_by_the_founder_and_belongs_to_its_community() {
        let (alice, bob, mallory) = (person(), person(), person());
        let (mut ca, _) = alice_and_bob(&alice, &bob);
        ca.promote(&alice, bob.id(), t(10)).unwrap();
        let other = Community::found(&alice, "Other", t(0)).unwrap();
        // Forged by another member.
        let forged = Demotion::issue(&mallory, ca.id(), bob.id(), t(20)).unwrap();
        assert_eq!(
            ca.apply(CommunityUpdate::Demotion(forged), t(21)).err(),
            Some(CommunityError::IssuerNotAuthorized)
        );
        // Signed for another community.
        let wrong = Demotion::issue(&alice, other.id(), bob.id(), t(20)).unwrap();
        assert_eq!(
            ca.apply(CommunityUpdate::Demotion(wrong), t(21)).err(),
            Some(CommunityError::WrongCommunity)
        );
        // Against the founder.
        let against = Demotion::issue(&alice, ca.id(), alice.id(), t(20)).unwrap();
        assert_eq!(
            ca.apply(CommunityUpdate::Demotion(against), t(21)).err(),
            Some(CommunityError::CannotDemoteFounder)
        );
        assert_eq!(ca.role_of(&bob.id(), t(21)), Some(Role::Admin));
    }

    #[test]
    fn a_demotion_in_the_same_second_as_the_promotion_still_takes_effect() {
        let (alice, bob) = (person(), person());
        let (mut ca, _) = alice_and_bob(&alice, &bob);
        ca.promote(&alice, bob.id(), t(10)).unwrap();
        ca.demote(&alice, bob.id(), t(10)).unwrap();
        assert_eq!(ca.role_of(&bob.id(), t(11)), Some(Role::Member));
        ca.promote(&alice, bob.id(), t(12)).unwrap();
        assert_eq!(ca.role_of(&bob.id(), t(13)), Some(Role::Admin));
    }

    #[test]
    fn a_community_stored_before_demotions_is_read_and_migrated() {
        let (alice, bob) = (person(), person());
        let (ca, _) = alice_and_bob(&alice, &bob);
        // The previous layout: the same fields without the last one.
        #[derive(Serialize)]
        struct Old<'a> {
            root: &'a CommunityRoot,
            members: &'a BTreeMap<MemberId, MembershipCert>,
            revoked: &'a BTreeMap<MemberId, Revocation>,
            pending: &'a BTreeMap<Hash, PendingInvitation>,
        }
        let old = amana_shared_kernel::canonical::encode(&Old {
            root: &ca.root,
            members: &ca.members,
            revoked: &ca.revoked,
            pending: &ca.pending,
        })
        .unwrap();
        let migrated: Community = amana_shared_kernel::canonical::decode::<CommunityV1>(&old)
            .unwrap()
            .into();
        assert_eq!(migrated.id(), ca.id());
        assert_eq!(migrated.roster(t(5)), ca.roster(t(5)));
        // And the current layout round-trips.
        let now = amana_shared_kernel::canonical::encode(&migrated).unwrap();
        assert_eq!(
            amana_shared_kernel::canonical::decode::<Community>(&now)
                .unwrap()
                .roster(t(5)),
            ca.roster(t(5))
        );
    }

    #[test]
    fn only_admins_invite_and_only_the_inviter_admits() {
        let (alice, bob, carol) = (person(), person(), person());
        let (mut ca, mut cb) = alice_and_bob(&alice, &bob);
        assert_eq!(
            cb.invite(&bob, t(10), 60).err(),
            Some(CommunityError::NotAdmin)
        );
        // Alice promotes Bob; Bob invites; Alice cannot admit in his place.
        let cert = ca.promote(&alice, bob.id(), t(10)).unwrap();
        cb.apply(CommunityUpdate::Cert(cert), t(11)).unwrap();
        let inv = cb.invite(&bob, t(12), 600).unwrap();
        let req = JoinRequest::new(&inv, &carol).unwrap();
        assert_eq!(
            ca.admit(&alice, &req, t(13)).err(),
            Some(CommunityError::UnknownInvitation)
        );
        assert!(cb.admit(&bob, &req, t(13)).is_ok());
    }

    #[test]
    fn promoted_admin_can_onboard_members_verified_back_to_the_founder() {
        let (alice, bob, carol) = (person(), person(), person());
        let (mut ca, mut cb) = alice_and_bob(&alice, &bob);
        let cert = ca.promote(&alice, bob.id(), t(10)).unwrap();
        cb.apply(CommunityUpdate::Cert(cert), t(11)).unwrap();

        let inv = cb.invite(&bob, t(12), 600).unwrap();
        let req = JoinRequest::new(&inv, &carol).unwrap();
        let carol_cert = cb.admit(&bob, &req, t(13)).unwrap();
        let cc = Community::join(&inv, carol_cert, &carol, t(14)).unwrap();
        assert_eq!(cc.role_of(&bob.id(), t(15)), Some(Role::Admin));
        assert_eq!(cc.role_of(&carol.id(), t(15)), Some(Role::Member));
    }

    #[test]
    fn join_rejects_a_certificate_meant_for_someone_else() {
        let (alice, bob, carol) = (person(), person(), person());
        let mut ca = Community::found(&alice, "Family", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 3600).unwrap();
        let cert = ca
            .admit(&alice, &JoinRequest::new(&inv, &bob).unwrap(), t(2))
            .unwrap();
        assert_eq!(
            Community::join(&inv, cert, &carol, t(3)).err(),
            Some(CommunityError::CertificateNotForYou)
        );
    }

    #[test]
    fn join_rejects_a_forged_admin_chain() {
        let (alice, bob, mallory) = (person(), person(), person());
        let mut ca = Community::found(&alice, "Family", t(0)).unwrap();
        let mut inv = ca.invite(&alice, t(1), 3600).unwrap();
        // Mallory impersonates the inviter with a fake admin certificate.
        let fake = MembershipCert::issue(&mallory, ca.id(), mallory.id(), Role::Admin, t(1), None)
            .unwrap();
        inv.inviter = mallory.public();
        inv.admin_certs = vec![fake];
        let cert =
            MembershipCert::issue(&mallory, ca.id(), bob.id(), Role::Member, t(2), None).unwrap();
        assert!(Community::join(&inv, cert, &bob, t(3)).is_err());
    }

    #[test]
    fn removed_member_is_refused_by_peers() {
        let (alice, bob) = (person(), person());
        let (mut ca, _cb) = alice_and_bob(&alice, &bob);
        let bob_cert = ca.members.get(&bob.id()).unwrap().clone();
        assert!(ca.authorize_peer(&bob_cert, t(5)).is_ok());

        ca.remove_member(&alice, bob.id(), t(10)).unwrap();
        assert_eq!(ca.role_of(&bob.id(), t(11)), None);
        assert_eq!(
            ca.authorize_peer(&bob_cert, t(11)),
            Err(CommunityError::MemberRevoked)
        );
        assert_eq!(ca.revoked_members(), vec![bob.id()]);
    }

    #[test]
    fn revoked_key_cannot_come_back() {
        let (alice, bob) = (person(), person());
        let (mut ca, _) = alice_and_bob(&alice, &bob);
        ca.remove_member(&alice, bob.id(), t(10)).unwrap();
        let inv = ca.invite(&alice, t(11), 600).unwrap();
        let req = JoinRequest::new(&inv, &bob).unwrap();
        assert_eq!(
            ca.admit(&alice, &req, t(12)).err(),
            Some(CommunityError::MemberRevoked)
        );
        // A certificate issued after the revocation is rejected.
        let late =
            MembershipCert::issue(&alice, ca.id(), bob.id(), Role::Member, t(12), None).unwrap();
        assert_eq!(
            ca.authorize_peer(&late, t(13)),
            Err(CommunityError::MemberRevoked)
        );
    }

    #[test]
    fn governance_rules() {
        let (alice, bob, carol) = (person(), person(), person());
        let (mut ca, mut cb) = alice_and_bob(&alice, &bob);
        let cert = ca.promote(&alice, bob.id(), t(10)).unwrap();
        cb.apply(CommunityUpdate::Cert(cert), t(11)).unwrap();
        let inv = ca.invite(&alice, t(12), 600).unwrap();
        ca.admit(&alice, &JoinRequest::new(&inv, &carol).unwrap(), t(13))
            .unwrap();

        // Nobody removes the founder.
        assert_eq!(
            ca.remove_member(&alice, alice.id(), t(20)).err(),
            Some(CommunityError::CannotRevokeFounder)
        );
        assert_eq!(
            cb.remove_member(&bob, alice.id(), t(20)).err(),
            Some(CommunityError::CannotRevokeFounder)
        );
        // An admin does not remove another admin.
        let mut ca2 = ca.clone();
        assert_eq!(
            ca2.remove_member(&bob, alice.id(), t(20)).err(),
            Some(CommunityError::CannotRevokeFounder)
        );
        // An ordinary member removes nobody.
        assert_eq!(
            ca.remove_member(&carol, bob.id(), t(21)).err(),
            Some(CommunityError::NotAdmin)
        );
        // An admin removes an ordinary member.
        assert!(cb.remove_member(&bob, carol.id(), t(22)).is_err()); // carol unknown to Bob
        assert!(ca.remove_member(&alice, carol.id(), t(22)).is_ok());
        // Only the founder removes an admin.
        let mut ca3 = ca.clone();
        ca3.members.insert(
            bob.id(),
            MembershipCert::issue(&alice, ca3.id(), bob.id(), Role::Admin, t(10), None).unwrap(),
        );
        assert_eq!(
            ca3.remove_member(&bob, alice.id(), t(30)).err(),
            Some(CommunityError::CannotRevokeFounder)
        );
        assert!(ca3.remove_member(&alice, bob.id(), t(31)).is_ok());
        // Only the founder promotes.
        assert_eq!(
            cb.promote(&bob, bob.id(), t(40)).err(),
            Some(CommunityError::NotFounder)
        );
    }

    #[test]
    fn an_admin_cannot_remove_another_admin() {
        let (alice, bob, carol) = (person(), person(), person());
        let mut ca = Community::found(&alice, "Family", t(0)).unwrap();
        for (who, at) in [(&bob, 1u64), (&carol, 10)] {
            let inv = ca.invite(&alice, t(at), 600).unwrap();
            ca.admit(&alice, &JoinRequest::new(&inv, who).unwrap(), t(at + 1))
                .unwrap();
            ca.promote(&alice, who.id(), t(at + 2)).unwrap();
        }
        assert_eq!(
            ca.remove_member(&bob, carol.id(), t(30)).err(),
            Some(CommunityError::NotFounder)
        );
        assert!(ca.remove_member(&alice, carol.id(), t(31)).is_ok());
    }

    #[test]
    fn certificates_issued_by_an_admin_before_revocation_stay_valid() {
        let (alice, bob, carol) = (person(), person(), person());
        let (mut ca, mut cb) = alice_and_bob(&alice, &bob);
        let promo = ca.promote(&alice, bob.id(), t(10)).unwrap();
        cb.apply(CommunityUpdate::Cert(promo.clone()), t(11))
            .unwrap();
        ca.members.insert(bob.id(), promo);

        let inv = cb.invite(&bob, t(12), 600).unwrap();
        let carol_cert = cb
            .admit(&bob, &JoinRequest::new(&inv, &carol).unwrap(), t(13))
            .unwrap();

        // The founder removes admin Bob.
        ca.remove_member(&alice, bob.id(), t(20)).unwrap();
        // Carol, admitted before the revocation, remains recognized.
        assert_eq!(ca.authorize_peer(&carol_cert, t(21)), Ok(Role::Member));
        // Bob has no authority left after t(20).
        let late =
            MembershipCert::issue(&bob, ca.id(), person().id(), Role::Member, t(21), None).unwrap();
        assert_eq!(
            ca.authorize_peer(&late, t(22)),
            Err(CommunityError::IssuerNotAuthorized)
        );
    }

    #[test]
    fn expired_certificates_are_refused() {
        let (alice, bob) = (person(), person());
        let (ca, _) = alice_and_bob(&alice, &bob);
        let cert =
            MembershipCert::issue(&alice, ca.id(), bob.id(), Role::Member, t(5), Some(60)).unwrap();
        assert!(ca.authorize_peer(&cert, t(64)).is_ok());
        assert_eq!(
            ca.authorize_peer(&cert, t(65)),
            Err(CommunityError::Expired)
        );
    }

    #[test]
    fn certificate_of_another_community_is_refused() {
        let (alice, bob) = (person(), person());
        let (ca, _) = alice_and_bob(&alice, &bob);
        let other = Community::found(&alice, "Other", t(0)).unwrap();
        let cert = other.members.get(&alice.id()).unwrap().clone();
        assert_eq!(
            ca.authorize_peer(&cert, t(5)),
            Err(CommunityError::WrongCommunity)
        );
    }

    #[test]
    fn certificate_from_a_non_admin_is_refused() {
        let (alice, bob, eve) = (person(), person(), person());
        let (ca, _) = alice_and_bob(&alice, &bob);
        let forged =
            MembershipCert::issue(&bob, ca.id(), eve.id(), Role::Member, t(5), None).unwrap();
        assert_eq!(
            ca.authorize_peer(&forged, t(6)),
            Err(CommunityError::IssuerNotAuthorized)
        );
    }

    #[test]
    fn synchronisation_converges_whatever_the_order() {
        let (alice, bob, carol, dave) = (person(), person(), person(), person());
        let (mut ca, mut cb) = alice_and_bob(&alice, &bob);

        // t10: Bob becomes admin. t12: Alice admits Dave.
        let promo = ca.promote(&alice, bob.id(), t(10)).unwrap();
        cb.apply(CommunityUpdate::Cert(promo), t(11)).unwrap();
        let inv = ca.invite(&alice, t(12), 600).unwrap();
        ca.admit(&alice, &JoinRequest::new(&inv, &dave).unwrap(), t(13))
            .unwrap();
        // t20: Bob admits Carol. t40: Alice removes Dave.
        let inv = cb.invite(&bob, t(20), 600).unwrap();
        cb.admit(&bob, &JoinRequest::new(&inv, &carol).unwrap(), t(21))
            .unwrap();
        ca.remove_member(&alice, dave.id(), t(40)).unwrap();

        let mut updates = ca.export_updates();
        updates.extend(cb.export_updates());

        let reference = {
            let mut c = Community::from_root(ca.root().clone());
            let report = c.apply_many(updates.clone(), t(100));
            assert!(report.rejected.is_empty(), "{:?}", report.rejected);
            (c.roster(t(100)), c.revoked_members())
        };
        assert_eq!(reference.0.len(), 3); // Alice, Bob, Carol
        assert_eq!(reference.1, vec![dave.id()]);

        let mut reversed = updates.clone();
        reversed.reverse();
        let mut rotated = updates.clone();
        rotated.rotate_left(updates.len() / 2);
        for order in [reversed, rotated] {
            let mut c = Community::from_root(ca.root().clone());
            let report = c.apply_many(order, t(100));
            assert!(report.rejected.is_empty(), "{:?}", report.rejected);
            assert_eq!((c.roster(t(100)), c.revoked_members()), reference);
        }
    }

    #[test]
    fn applying_the_same_batch_twice_changes_nothing_the_second_time() {
        let (alice, bob) = (person(), person());
        let (ca, _) = alice_and_bob(&alice, &bob);
        let mut view = Community::from_root(ca.root().clone());
        let first = view.apply_many(ca.export_updates(), t(10));
        assert_eq!((first.applied, first.rejected.len()), (2, 0));
        let second = view.apply_many(ca.export_updates(), t(10));
        assert_eq!((second.applied, second.rejected.len()), (0, 0));
    }

    #[test]
    fn forged_update_is_rejected_in_a_batch() {
        let (alice, mallory) = (person(), person());
        let ca = Community::found(&alice, "Family", t(0)).unwrap();
        let forged =
            MembershipCert::issue(&mallory, ca.id(), mallory.id(), Role::Admin, t(1), None)
                .unwrap();
        let mut view = Community::from_root(ca.root().clone());
        let mut updates = ca.export_updates();
        updates.push(CommunityUpdate::Cert(forged));
        let report = view.apply_many(updates, t(5));
        assert_eq!(report.applied, 1);
        assert_eq!(report.rejected.len(), 1);
        assert_eq!(view.role_of(&mallory.id(), t(5)), None);
    }

    #[test]
    fn events_are_emitted_and_drained() {
        let (alice, bob) = (person(), person());
        let (mut ca, _) = alice_and_bob(&alice, &bob);
        let events = ca.take_events();
        assert!(events.contains(&CommunityEvent::MemberAdmitted {
            member: bob.id(),
            role: Role::Member
        }));
        assert!(ca.take_events().is_empty());
    }

    #[test]
    fn aggregate_survives_serialization() {
        let (alice, bob) = (person(), person());
        let (ca, _) = alice_and_bob(&alice, &bob);
        let bytes = amana_shared_kernel::canonical::encode(&ca).unwrap();
        let back: Community = amana_shared_kernel::canonical::decode(&bytes).unwrap();
        assert_eq!(back.id(), ca.id());
        assert_eq!(back.roster(t(10)), ca.roster(t(10)));
    }

    #[test]
    fn invitation_debug_hides_its_token() {
        let alice = person();
        let mut c = Community::found(&alice, "Family", t(0)).unwrap();
        let inv = c.invite(&alice, t(1), 60).unwrap();
        assert!(!format!("{inv:?}").contains(&format!("{:?}", inv.token)));
    }

    #[test]
    fn debug_output_hides_invitation_tokens() {
        let alice = person();
        let mut c = Community::found(&alice, "Family", t(0)).unwrap();
        let inv = c.invite(&alice, t(1), 60).unwrap();
        let dump = format!("{c:?}");
        assert!(!dump.contains(&format!("{:?}", inv.token)));
    }
}
