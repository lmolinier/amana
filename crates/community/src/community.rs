use std::{collections::BTreeMap, fmt};

use amana_crypto::{random_bytes, Hash};
use amana_identity::{MemberId, MemberIdentity};
use amana_shared_kernel::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    model::{invitation_id, join_proof},
    CommunityError, CommunityId, CommunityRoot, Invitation, JoinRequest, MembershipCert,
    Revocation, Role,
};

/// Invitation en attente, côté administrateur. **Contient le jeton secret.**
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

/// Mise à jour réplicable entre membres (synchronisation de l'annuaire).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommunityUpdate {
    Cert(MembershipCert),
    Revocation(Revocation),
}

/// Événements de domaine, à consommer par les autres contextes (réplication, réseau…).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommunityEvent {
    InvitationIssued { inviter: MemberId },
    MemberAdmitted { member: MemberId, role: Role },
    MemberRevoked { member: MemberId },
}

/// Résultat de l'application d'un lot de mises à jour.
#[derive(Debug, Default)]
pub struct ApplyReport {
    /// Mises à jour qui ont effectivement modifié l'état (hors doublons déjà connus).
    pub applied: usize,
    pub rejected: Vec<CommunityError>,
}

/// Agrégat **Community**: la vue locale qu'un nœud a de sa communauté.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Community {
    root: CommunityRoot,
    /// Tous les certificats connus, y compris ceux de membres révoqués (historique
    /// nécessaire pour valider les certificats qu'ils ont émis avant leur révocation).
    members: BTreeMap<MemberId, MembershipCert>,
    revoked: BTreeMap<MemberId, Revocation>,
    pending: BTreeMap<Hash, PendingInvitation>,
    #[serde(skip)]
    events: Vec<CommunityEvent>,
}

impl Community {
    // ----- Création et adhésion -------------------------------------------------------

    /// Fonde une communauté. Le fondateur en est la racine de confiance.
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

    /// Vue vide d'une communauté dont on ne connaît que l'origine. Les mises à jour
    /// arrivent ensuite par [`Community::apply`] ou [`Community::apply_many`].
    pub fn from_root(root: CommunityRoot) -> Self {
        Self {
            root,
            members: BTreeMap::new(),
            revoked: BTreeMap::new(),
            pending: BTreeMap::new(),
            events: Vec::new(),
        }
    }

    /// Un invité rejoint la communauté avec le certificat reçu de l'administrateur.
    ///
    /// Vérifie toute la chaîne: origine de la communauté, certificats d'administrateurs
    /// jusqu'au fondateur, puis certificat personnel.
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

    // ----- Lecture --------------------------------------------------------------------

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

    /// Rôle actuel d'un membre, `None` s'il est inconnu, expiré ou révoqué.
    pub fn role_of(&self, member: &MemberId, now: Timestamp) -> Option<Role> {
        if self.is_revoked(member, now) {
            return None;
        }
        let cert = self.members.get(member)?;
        if cert.is_expired(now) {
            return None;
        }
        Some(cert.body.role)
    }

    /// Certificat d'un membre tel que connu localement (à présenter à un pair).
    pub fn certificate_of(&self, member: &MemberId) -> Option<&MembershipCert> {
        self.members.get(member)
    }

    pub fn is_revoked(&self, member: &MemberId, now: Timestamp) -> bool {
        self.revoked
            .get(member)
            .is_some_and(|r| r.body.revoked_at <= now)
    }

    /// Membres actifs, triés par identifiant.
    pub fn roster(&self, now: Timestamp) -> Vec<(MemberId, Role)> {
        self.members
            .keys()
            .filter_map(|id| self.role_of(id, now).map(|role| (*id, role)))
            .collect()
    }

    pub fn revoked_members(&self) -> Vec<MemberId> {
        self.revoked.keys().copied().collect()
    }

    /// Vérifie le certificat présenté par un pair et renvoie son rôle.
    ///
    /// Aucun serveur n'intervient: la signature, la chaîne jusqu'au fondateur, l'expiration
    /// et les révocations connues localement suffisent.
    pub fn authorize_peer(
        &self,
        cert: &MembershipCert,
        now: Timestamp,
    ) -> Result<Role, CommunityError> {
        self.check_cert(cert, now)?;
        if self.is_revoked(&cert.body.member, now) {
            return Err(CommunityError::MemberRevoked);
        }
        Ok(cert.body.role)
    }

    /// Événements accumulés depuis le dernier appel.
    pub fn take_events(&mut self) -> Vec<CommunityEvent> {
        std::mem::take(&mut self.events)
    }

    /// Tout l'annuaire sous forme de mises à jour, pour synchroniser un pair.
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
            .collect()
    }

    // ----- Invitation et admission ----------------------------------------------------

    /// Crée une invitation à usage unique. Réservé aux administrateurs.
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
            .filter(|c| c.body.role == Role::Admin && !self.is_revoked(&c.body.member, now))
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

    /// Admet un demandeur. **L'administrateur doit avoir fait confirmer l'empreinte**
    /// du demandeur ([`JoinRequest::applicant_fingerprint`]) avant cet appel.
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

    // ----- Gouvernance ----------------------------------------------------------------

    /// Retire un membre. Un administrateur retire les membres ordinaires; seul le
    /// fondateur retire un administrateur; le fondateur ne peut pas être retiré.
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

    /// Nomme un membre administrateur. Réservé au fondateur.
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
                let cert =
                    MembershipCert::issue(founder, self.id(), member, Role::Admin, now, None)?;
                self.apply_cert(cert.clone(), now)?;
                Ok(cert)
            }
        }
    }

    // ----- Synchronisation ------------------------------------------------------------

    /// Applique une mise à jour reçue d'un pair, après vérification complète.
    /// Renvoie `true` si l'état a changé.
    pub fn apply(
        &mut self,
        update: CommunityUpdate,
        now: Timestamp,
    ) -> Result<bool, CommunityError> {
        match update {
            CommunityUpdate::Cert(cert) => self.apply_cert(cert, now),
            CommunityUpdate::Revocation(rev) => self.apply_revocation(rev, now),
        }
    }

    /// Applique un lot de mises à jour **indépendamment de leur ordre**: celles dont
    /// l'émetteur n'est pas encore connu sont retentées tant que le lot progresse.
    pub fn apply_many(&mut self, updates: Vec<CommunityUpdate>, now: Timestamp) -> ApplyReport {
        let mut report = ApplyReport::default();
        let mut queue = updates;
        loop {
            let mut retry = Vec::new();
            let mut progressed = false;
            for update in queue {
                match self.apply(update.clone(), now) {
                    Ok(changed) => {
                        // Une mise à jour déjà connue est valide mais ne change rien.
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
        // Une révocation d'administrateur n'est valable que si elle vient du fondateur.
        // Si elle est arrivée avant le certificat d'administrateur de sa cible, on la
        // retire maintenant: le résultat ne dépend pas de l'ordre de réception.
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
            .is_some_and(|c| c.body.role == Role::Admin);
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

    // ----- Règles de validation -------------------------------------------------------

    /// Un certificat est recevable si sa signature est valide, s'il n'est pas expiré, s'il
    /// n'a pas été émis après la révocation de son titulaire, et si son émetteur avait
    /// l'autorité de l'émettre au moment de l'émission.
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

    /// `member` était-il administrateur à l'instant `at` ?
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

    /// Alice fonde, Bob rejoint. Renvoie (communauté d'Alice, vue de Bob).
    fn alice_and_bob(alice: &MemberIdentity, bob: &MemberIdentity) -> (Community, Community) {
        let mut ca = Community::found(alice, "Famille", t(0)).unwrap();
        let inv = ca.invite(alice, t(1), 3600).unwrap();
        let req = JoinRequest::new(&inv, bob).unwrap();
        let cert = ca.admit(alice, &req, t(2)).unwrap();
        let cb = Community::join(&inv, cert, bob, t(3)).unwrap();
        (ca, cb)
    }

    #[test]
    fn founder_is_admin_of_a_new_community() {
        let alice = person();
        let c = Community::found(&alice, "Famille", t(0)).unwrap();
        assert_eq!(c.role_of(&alice.id(), t(1)), Some(Role::Admin));
        assert_eq!(c.roster(t(1)), vec![(alice.id(), Role::Admin)]);
        assert_eq!(c.name(), "Famille");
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
        let a = Community::found(&alice, "Famille", t(0)).unwrap();
        let b = Community::found(&alice, "Famille", t(0)).unwrap();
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
        let mut ca = Community::found(&alice, "Famille", t(0)).unwrap();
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
        let mut ca = Community::found(&alice, "Famille", t(0)).unwrap();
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
        let mut ca = Community::found(&alice, "Famille", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 3600).unwrap();
        // Eve connaît l'identifiant public de l'invitation mais pas le jeton.
        let mut guessed = inv.clone();
        guessed.token = [0; 32];
        let mut req = JoinRequest::new(&guessed, &eve).unwrap();
        req.body.invitation_id = inv.invitation_id();
        // Elle re-signe sa demande avec sa propre clé.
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
        let mut ca = Community::found(&alice, "Famille", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 3600).unwrap();
        let mut req = JoinRequest::new(&inv, &bob).unwrap();
        // Eve remplace la clé de Bob par la sienne et re-signe.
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
        let mut ca = Community::found(&alice, "Famille", t(0)).unwrap();
        let inv = ca.invite(&alice, t(1), 3600).unwrap();
        let mut req = JoinRequest::new(&inv, &bob).unwrap();
        req.body.proof = Hash::of(b"autre");
        assert_eq!(
            ca.admit(&alice, &req, t(2)).err(),
            Some(CommunityError::InvalidSignature)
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
        // Alice promeut Bob; Bob invite; Alice ne peut pas admettre à sa place.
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
        let mut ca = Community::found(&alice, "Famille", t(0)).unwrap();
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
        let mut ca = Community::found(&alice, "Famille", t(0)).unwrap();
        let mut inv = ca.invite(&alice, t(1), 3600).unwrap();
        // Mallory se fait passer pour l'invitant avec un faux certificat d'administrateur.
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
        // Un certificat émis après la révocation est refusé.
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

        // Personne ne retire le fondateur.
        assert_eq!(
            ca.remove_member(&alice, alice.id(), t(20)).err(),
            Some(CommunityError::CannotRevokeFounder)
        );
        assert_eq!(
            cb.remove_member(&bob, alice.id(), t(20)).err(),
            Some(CommunityError::CannotRevokeFounder)
        );
        // Un administrateur ne retire pas un autre administrateur.
        let mut ca2 = ca.clone();
        assert_eq!(
            ca2.remove_member(&bob, alice.id(), t(20)).err(),
            Some(CommunityError::CannotRevokeFounder)
        );
        // Un membre ordinaire ne retire personne.
        assert_eq!(
            ca.remove_member(&carol, bob.id(), t(21)).err(),
            Some(CommunityError::NotAdmin)
        );
        // Un administrateur retire un membre ordinaire.
        assert!(cb.remove_member(&bob, carol.id(), t(22)).is_err()); // carol inconnue de Bob
        assert!(ca.remove_member(&alice, carol.id(), t(22)).is_ok());
        // Seul le fondateur retire un administrateur.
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
        // Seul le fondateur promeut.
        assert_eq!(
            cb.promote(&bob, bob.id(), t(40)).err(),
            Some(CommunityError::NotFounder)
        );
    }

    #[test]
    fn an_admin_cannot_remove_another_admin() {
        let (alice, bob, carol) = (person(), person(), person());
        let mut ca = Community::found(&alice, "Famille", t(0)).unwrap();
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

        // Le fondateur retire l'administrateur Bob.
        ca.remove_member(&alice, bob.id(), t(20)).unwrap();
        // Carol, admise avant la révocation, reste reconnue.
        assert_eq!(ca.authorize_peer(&carol_cert, t(21)), Ok(Role::Member));
        // Bob n'a plus aucune autorité après t(20).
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
        let other = Community::found(&alice, "Autre", t(0)).unwrap();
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

        // t10: Bob devient administrateur. t12: Alice admet Dave.
        let promo = ca.promote(&alice, bob.id(), t(10)).unwrap();
        cb.apply(CommunityUpdate::Cert(promo), t(11)).unwrap();
        let inv = ca.invite(&alice, t(12), 600).unwrap();
        ca.admit(&alice, &JoinRequest::new(&inv, &dave).unwrap(), t(13))
            .unwrap();
        // t20: Bob admet Carol. t40: Alice retire Dave.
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
        let ca = Community::found(&alice, "Famille", t(0)).unwrap();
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
        let mut c = Community::found(&alice, "Famille", t(0)).unwrap();
        let inv = c.invite(&alice, t(1), 60).unwrap();
        assert!(!format!("{inv:?}").contains(&format!("{:?}", inv.token)));
    }

    #[test]
    fn debug_output_hides_invitation_tokens() {
        let alice = person();
        let mut c = Community::found(&alice, "Famille", t(0)).unwrap();
        let inv = c.invite(&alice, t(1), 60).unwrap();
        let dump = format!("{c:?}");
        assert!(!dump.contains(&format!("{:?}", inv.token)));
    }
}
