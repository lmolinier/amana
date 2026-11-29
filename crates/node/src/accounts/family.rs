//! Sharing between the accounts of a daemon, and spaces placed under the administrator's care.
//!
//! The daemon knows every unlocked account, so a share needs no token passed by hand: the
//! owner's node issues the grant and the recipient's node accepts it, in-process. The
//! cryptography is unchanged: a grant is still the space key wrapped for the recipient and signed
//! by the owner.
//!
//! - **Self-service.** An account shares its own spaces with other accounts, or with all of them.
//! - **The administrator's own spaces** (family spaces) are shared the same way.
//! - **Managed spaces.** An account owner can place a space under the administrator's care
//!   (`amana family manage <space> on`). Two things follow, both visible to the owner: the
//!   administrator's node receives a full-history grant of the space, so it can read it and keep
//!   it recoverable, and the administrator may share and unshare that space for the owner. The
//!   administrator can do nothing of the kind on a space that was not placed under their care.

use amana_remote::{ManualGrant, ReaderInfo, ShareReport};

use super::*;

/// A space the owner placed under the administrator's care.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Managed {
    pub(super) account: String,
    pub(super) space: String,
}

impl Accounts {
    /// The node of an unlocked account (`admin` is always available).
    fn node_named(&self, name: &str) -> Result<Arc<Node>, NodeError> {
        if name == "admin" {
            return self.admin();
        }
        if !self
            .registry
            .lock()
            .expect("registry lock")
            .accounts
            .iter()
            .any(|e| e.name == name)
        {
            return Err(NodeError::Invalid(format!("unknown account: {name}")));
        }
        self.node(name).ok_or_else(|| {
            NodeError::Invalid(format!(
                "the account {name} is locked: its owner must unlock it first"
            ))
        })
    }

    /// The member identifier of an account, locked or not.
    fn member_of(&self, name: &str) -> Result<String, NodeError> {
        if name == "admin" {
            return Ok(self.admin()?.status().member_id);
        }
        self.registry
            .lock()
            .expect("registry lock")
            .accounts
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.member_id.clone())
            .ok_or_else(|| NodeError::Invalid(format!("unknown account: {name}")))
    }

    /// The account a member identifier belongs to, if it is one of this daemon's.
    fn account_named_by(&self, member_id: &str) -> Option<String> {
        if self.admin().ok()?.status().member_id == member_id {
            return Some("admin".into());
        }
        self.registry
            .lock()
            .expect("registry lock")
            .accounts
            .iter()
            .find(|e| e.member_id == member_id)
            .map(|e| e.name.clone())
    }

    fn is_managed(&self, owner: &str, space: &str) -> bool {
        self.registry
            .lock()
            .expect("registry lock")
            .managed
            .iter()
            .any(|m| m.account == owner && m.space == space)
    }

    /// Who may act on `owner`'s space: the owner, always; the administrator, on their own spaces
    /// and on the spaces the owner placed under their care.
    fn authorize_acting(&self, owner: &str, space: &str, by_admin: bool) -> Result<(), NodeError> {
        if !by_admin || owner == "admin" || self.is_managed(owner, space) {
            return Ok(());
        }
        Err(NodeError::Invalid(format!(
            "the space \"{space}\" of {owner} is not under administrator management: only {owner} \
             can share it (they can place it under your care with `amana family manage`)"
        )))
    }

    /// Every account that can receive a share from `owner`, as (reachable, locked) names.
    fn recipients(
        &self,
        owner: &str,
        with: &[String],
    ) -> Result<(Vec<String>, Vec<String>), NodeError> {
        if with.is_empty() {
            return Err(NodeError::Invalid("name at least one account".into()));
        }
        let all = with.iter().any(|w| w == "all");
        let names: Vec<String> = if all {
            let mut names = vec!["admin".to_string()];
            names.extend(
                self.registry
                    .lock()
                    .expect("registry lock")
                    .accounts
                    .iter()
                    .map(|e| e.name.clone()),
            );
            names
        } else {
            with.to_vec()
        };
        let (mut reachable, mut skipped) = (Vec::new(), Vec::new());
        for name in names.into_iter().filter(|n| n != owner) {
            match self.node_named(&name) {
                Ok(_) => reachable.push(name),
                // "all" skips locked accounts; naming one is an error the person must see.
                Err(_) if all => skipped.push(name),
                Err(e) => return Err(e),
            }
        }
        reachable.dedup();
        if reachable.is_empty() && skipped.is_empty() {
            return Err(NodeError::Invalid(
                "nobody to share with (an account cannot share with itself)".into(),
            ));
        }
        Ok((reachable, skipped))
    }

    /// Shares `owner`'s space with these accounts (read-only), delivering the grants at once.
    pub(crate) fn share(
        &self,
        owner: &str,
        space: &str,
        with: &[String],
        history: bool,
        by_admin: bool,
    ) -> Result<ShareReport, NodeError> {
        self.authorize_acting(owner, space, by_admin)?;
        let owner_node = self.node_named(owner)?;
        let (reachable, skipped) = self.recipients(owner, with)?;
        let mut report = ShareReport {
            skipped,
            ..ShareReport::default()
        };
        for name in reachable {
            let target = self.node_named(&name)?;
            let member = target.identity_info()?.member_token;
            let grant = owner_node.share_space(space, &member, history)?;
            let local_name = format!("{owner}-{space}");
            match target.accept_grant(&grant.token, Some(&local_name)) {
                Ok(_) => {}
                // The name is taken by another space: let the node pick a unique one.
                Err(NodeError::SpaceExists(_)) => {
                    target.accept_grant(&grant.token, None)?;
                }
                Err(e) => return Err(e),
            }
            self.log(owner, format!("shared \"{space}\" with {name}"));
            report.shared.push(name);
        }
        Ok(report)
    }

    /// Stops sharing `owner`'s space with these accounts: the space key rotates, and the new
    /// grants go to the readers that remain.
    pub(crate) fn unshare(
        &self,
        owner: &str,
        space: &str,
        from: &[String],
        by_admin: bool,
    ) -> Result<ShareReport, NodeError> {
        self.authorize_acting(owner, space, by_admin)?;
        if by_admin && owner != "admin" && from.iter().any(|f| f == "admin") {
            return Err(NodeError::Invalid(
                "the administrator is a reader because the owner placed the space under their \
                 care: only the owner can end that (`amana family manage <space> off`)"
                    .into(),
            ));
        }
        if from.is_empty() {
            return Err(NodeError::Invalid("name at least one account".into()));
        }
        let mut report = ShareReport::default();
        for name in from.iter().filter(|n| n.as_str() != owner) {
            self.revoke_from(owner, space, name, &mut report)?;
        }
        Ok(report)
    }

    /// One revocation, with the delivery of the new grants.
    fn revoke_from(
        &self,
        owner: &str,
        space: &str,
        name: &str,
        report: &mut ShareReport,
    ) -> Result<(), NodeError> {
        let owner_node = self.node_named(owner)?;
        let member = self.member_of(name)?;
        let regrants = owner_node.revoke_reader(space, &member)?;
        for regrant in regrants {
            let delivered = self
                .account_named_by(&regrant.member_id)
                .and_then(|account| self.node_named(&account).ok().map(|n| (account, n)))
                .and_then(|(account, node)| {
                    node.accept_grant(&regrant.token, None)
                        .ok()
                        .map(|_| account)
                });
            match delivered {
                Some(account) => report.shared.push(account),
                // A reader that is not an account of this daemon, or one that is locked.
                None => report.manual.push(ManualGrant {
                    member_id: regrant.member_id,
                    token: regrant.token,
                }),
            }
        }
        self.log(owner, format!("stopped sharing \"{space}\" with {name}"));
        Ok(())
    }

    /// Who can read `owner`'s space, with their account name when they are one of ours.
    pub(crate) fn readers(
        &self,
        owner: &str,
        space: &str,
        by_admin: bool,
    ) -> Result<Vec<ReaderInfo>, NodeError> {
        self.authorize_acting(owner, space, by_admin)?;
        Ok(self
            .node_named(owner)?
            .space_readers(space)?
            .into_iter()
            .map(|r| ReaderInfo {
                account: self.account_named_by(&r.member_id),
                member_id: r.member_id,
                fingerprint: r.fingerprint,
            })
            .collect())
    }

    /// The owner places a space under the administrator's care, or takes it back.
    pub(crate) fn set_managed(
        &self,
        owner: &str,
        space: &str,
        managed: bool,
    ) -> Result<(), NodeError> {
        if owner == "admin" {
            return Err(NodeError::Invalid(
                "the administrator's own spaces are already theirs to manage".into(),
            ));
        }
        let node = self.node_named(owner)?;
        let owned = node
            .spaces()
            .into_iter()
            .any(|s| s.name == space && s.owned);
        if !owned {
            return Err(NodeError::Invalid(format!(
                "\"{space}\" is not a space you own"
            )));
        }
        let already = self.is_managed(owner, space);
        if managed && !already {
            // Full history: the administrator must be able to read everything, to recover it.
            self.share(owner, space, &["admin".to_string()], true, false)?;
            self.change_managed(|list| {
                list.push(Managed {
                    account: owner.into(),
                    space: space.into(),
                })
            })?;
            self.log(
                owner,
                format!("placed \"{space}\" under administrator management"),
            );
        } else if !managed && already {
            self.change_managed(|list| list.retain(|m| !(m.account == owner && m.space == space)))?;
            let mut report = ShareReport::default();
            self.revoke_from(owner, space, "admin", &mut report)?;
            self.log(
                owner,
                format!("took \"{space}\" back from administrator management"),
            );
        }
        Ok(())
    }

    fn change_managed(&self, change: impl FnOnce(&mut Vec<Managed>)) -> Result<(), NodeError> {
        let mut registry = self.registry.lock().expect("registry lock");
        change(&mut registry.managed);
        self.save(&registry)
    }

    /// The spaces an account placed under management.
    pub(super) fn managed_of(&self, account: &str) -> Vec<String> {
        self.registry
            .lock()
            .expect("registry lock")
            .managed
            .iter()
            .filter(|m| m.account == account)
            .map(|m| m.space.clone())
            .collect()
    }
}
