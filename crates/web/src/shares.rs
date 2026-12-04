//! Sharing spaces with accounts and members, synchronization and audit.

use super::*;
use amana_shared_kernel::LockExt;

// ----- Shares ----------------------------------------------------------------------------------

#[derive(Serialize)]
pub(crate) struct SpaceShare {
    #[serde(flatten)]
    space: amana_node::SpaceSummary,
    /// Who can read it (own spaces only).
    readers: Vec<amana_node::ReaderInfo>,
    /// Reliable hosts holding it, from the last audit.
    copies: Option<amana_node::SpaceCopies>,
}

#[derive(Serialize)]
pub(crate) struct AccountName {
    name: String,
    state: String,
}

#[derive(Serialize)]
pub(crate) struct SharesView {
    spaces: Vec<SpaceShare>,
    /// Other accounts of this daemon, to share with.
    accounts: Vec<AccountName>,
    /// When the last audit ran (Unix seconds), and what it found.
    audited_at: Option<u64>,
    audit: Option<AuditReport>,
    replication_wanted: usize,
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) async fn shares(ctx: Ctx) -> ApiResult<SharesView> {
    let node = ctx.node.clone();
    let admin = ctx.app.admin.clone();
    let account = ctx.account.clone();
    let last = ctx.app.audits.locked().get(&account).cloned();
    let view = on_thread(move || {
        let spaces = node
            .spaces()
            .into_iter()
            .map(|space| {
                let readers = if space.owned {
                    node.family_readers(&account, &space.name)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let copies = last.as_ref().and_then(|(_, report)| {
                    report
                        .spaces
                        .iter()
                        .find(|c| c.space == space.name)
                        .cloned()
                });
                SpaceShare {
                    space,
                    readers,
                    copies,
                }
            })
            .collect();
        let accounts = admin
            .accounts_info()
            .map(|info| {
                info.accounts
                    .into_iter()
                    .filter(|a| a.name != account && a.state != "pending")
                    .map(|a| AccountName {
                        name: a.name,
                        state: a.state,
                    })
                    .chain((account != ADMIN_ACCOUNT).then(|| AccountName {
                        name: ADMIN_ACCOUNT.into(),
                        state: "open".into(),
                    }))
                    .collect()
            })
            .unwrap_or_default();
        SharesView {
            spaces,
            accounts,
            audited_at: last.as_ref().map(|(at, _)| *at),
            audit: last.map(|(_, report)| report),
            replication_wanted: node.replication_factor(),
        }
    })
    .await?;
    Ok(Json(view))
}

#[derive(Deserialize)]
pub(crate) struct ShareBody {
    space: String,
    accounts: Vec<String>,
    #[serde(default)]
    history: bool,
}

pub(crate) async fn share_with_accounts(
    ctx: Ctx,
    Json(b): Json<ShareBody>,
) -> ApiResult<amana_node::ShareReport> {
    let (node, owner) = (ctx.app.admin.clone(), ctx.account.clone());
    node_call(move || node.family_share(&owner, &b.space, &b.accounts, b.history)).await
}

pub(crate) async fn unshare_accounts(
    ctx: Ctx,
    Json(b): Json<ShareBody>,
) -> ApiResult<amana_node::ShareReport> {
    let (node, owner) = (ctx.app.admin.clone(), ctx.account.clone());
    node_call(move || node.family_unshare(&owner, &b.space, &b.accounts)).await
}

#[derive(Deserialize)]
pub(crate) struct MemberShareBody {
    space: String,
    member_token: String,
    #[serde(default)]
    history: bool,
}

/// Shares with someone outside the daemon: the grant to hand over to them.
pub(crate) async fn share_with_member(
    ctx: Ctx,
    Json(b): Json<MemberShareBody>,
) -> ApiResult<amana_node::ShareInfo> {
    let node = ctx.node.clone();
    node_call(move || node.share_space(&b.space, b.member_token.trim(), b.history)).await
}

#[derive(Deserialize)]
pub(crate) struct RevokeBody {
    space: String,
    member: String,
}

pub(crate) async fn revoke_reader(
    ctx: Ctx,
    Json(b): Json<RevokeBody>,
) -> ApiResult<Vec<amana_node::RegrantDto>> {
    let node = ctx.node.clone();
    node_call(move || node.revoke_reader(&b.space, &b.member)).await
}

pub(crate) async fn sync(ctx: Ctx) -> ApiResult<amana_node::SyncReport> {
    let node = ctx.node.clone();
    node_call(move || node.sync_now()).await
}

pub(crate) async fn audit(ctx: Ctx) -> ApiResult<AuditReport> {
    let node = ctx.node.clone();
    let report = on_thread(move || node.audit_now(DEFAULT_AUDIT_SAMPLE)).await??;
    ctx.app
        .audits
        .locked()
        .insert(ctx.account, (now_secs(), report.clone()));
    Ok(Json(report))
}

#[derive(Deserialize)]
pub(crate) struct AcceptBody {
    grant: String,
    #[serde(default)]
    name: Option<String>,
}

/// Accepts a space shared with us (the grant handed over by its owner).
pub(crate) async fn accept_grant(
    ctx: Ctx,
    Json(b): Json<AcceptBody>,
) -> ApiResult<amana_node::SpaceSummary> {
    let node = ctx.node.clone();
    let name = b
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string);
    node_call(move || node.accept_grant(b.grant.trim(), name.as_deref())).await
}

/// Downloads a complete local copy of a shared space.
pub(crate) async fn pull_space(
    ctx: Ctx,
    Json(b): Json<NameBody>,
) -> ApiResult<amana_node::PullReport> {
    let node = ctx.node.clone();
    node_call(move || node.pull_space(&b.name)).await
}

#[derive(Deserialize)]
pub(crate) struct NameBody {
    name: String,
}

/// Forgets a space that was shared with us.
pub(crate) async fn forget_space(
    ctx: Ctx,
    Json(b): Json<NameBody>,
) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.forget_shared_space(&b.name).map(|()| json!({}))).await
}
