//! The overview, devices and the administration of accounts.

use super::*;

// ----- Overview --------------------------------------------------------------------------------

#[derive(Serialize)]
pub(crate) struct CommunityView {
    #[serde(flatten)]
    summary: amana_node::CommunitySummary,
    members: Vec<amana_node::MemberDto>,
}

#[derive(Serialize)]
pub(crate) struct Overview {
    account: String,
    admin: bool,
    status: amana_node::StatusInfo,
    usage: amana_node::UsageInfo,
    net: Option<NetInfo>,
    net_error: Option<String>,
    communities: Vec<CommunityView>,
}

pub(crate) async fn overview(ctx: Ctx) -> ApiResult<Overview> {
    let node = ctx.node.clone();
    let account = ctx.account.clone();
    let admin = ctx.is_admin();
    let view = on_thread(move || {
        let (net, net_error) = match node.net_info() {
            Ok(net) => (Some(net), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let communities = node
            .communities()
            .into_iter()
            .map(|summary| {
                let members = node.community_members(&summary.name).unwrap_or_default();
                CommunityView { summary, members }
            })
            .collect();
        Overview {
            account,
            admin,
            status: node.status(),
            usage: node.usage(),
            net,
            net_error,
            communities,
        }
    })
    .await?;
    Ok(Json(view))
}

// ----- Devices ---------------------------------------------------------------------------------

pub(crate) async fn devices(ctx: Ctx) -> Json<Vec<RemoteClientInfo>> {
    Json(ctx.node.remote_clients())
}

#[derive(Deserialize)]
pub(crate) struct DeviceBody {
    key: String,
    label: String,
}

/// Registers a device (its key, shown by `amana remote init` or by the phone app) for this
/// account. A key belongs to one account of the daemon.
pub(crate) async fn add_device(
    ctx: Ctx,
    Json(body): Json<DeviceBody>,
) -> ApiResult<RemoteClientInfo> {
    let admin = ctx.app.admin.clone();
    let node = ctx.node.clone();
    let account = ctx.account.clone();
    node_call(move || {
        let key = body.key.trim().to_lowercase();
        if let Some(owner) = admin.device_owner(&key) {
            if owner != account {
                return Err(NodeError::Invalid(
                    "this device key already belongs to another account".into(),
                ));
            }
        }
        node.remote_authorize(&key, &body.label)
    })
    .await
}

/// A single-use code to connect one of this account's own devices (the phone app) without
/// typing a key: the token goes to the device, which then authorizes itself.
pub(crate) async fn pair_device(ctx: Ctx) -> ApiResult<amana_node::PairingInfo> {
    let admin = ctx.app.admin.clone();
    let account = ctx.account.clone();
    node_call(move || admin.pair_create(&account, None)).await
}

/// Removes only the secret a device unlocks the account with (it stays a device).
pub(crate) async fn remove_unlock_key(
    ctx: Ctx,
    axum::extract::Path(prefix): axum::extract::Path<String>,
) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.remote_unlock_key_revoke(&prefix).map(|()| json!({}))).await
}

pub(crate) async fn remove_device(
    ctx: Ctx,
    axum::extract::Path(prefix): axum::extract::Path<String>,
) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.remote_revoke(&prefix).map(|()| json!({}))).await
}

#[derive(Deserialize)]
pub(crate) struct PeerBody {
    device: String,
}

pub(crate) async fn remove_peer(ctx: Ctx, Json(b): Json<PeerBody>) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.peer_remove(&b.device).map(|()| json!({}))).await
}

#[derive(Deserialize)]
pub(crate) struct CommunityBody {
    community: String,
    #[serde(default)]
    member: String,
}

pub(crate) async fn leave_community(
    ctx: Ctx,
    Json(b): Json<CommunityBody>,
) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.community_leave(&b.community).map(|()| json!({}))).await
}

#[derive(Deserialize)]
pub(crate) struct NewCommunityBody {
    name: String,
}

pub(crate) async fn create_community(
    ctx: Ctx,
    Json(b): Json<NewCommunityBody>,
) -> ApiResult<amana_node::CommunitySummary> {
    let node = ctx.node.clone();
    node_call(move || node.found_community(&b.name)).await
}

/// An invitation (valid one day) to hand to the person who joins.
pub(crate) async fn invite_to_community(
    ctx: Ctx,
    Json(b): Json<CommunityBody>,
) -> ApiResult<amana_node::TokenInfo> {
    let node = ctx.node.clone();
    node_call(move || node.community_invite(&b.community, 24 * 3600)).await
}

pub(crate) async fn identity(ctx: Ctx) -> ApiResult<amana_node::IdentityInfo> {
    let node = ctx.node.clone();
    node_call(move || node.identity_info()).await
}

#[derive(Deserialize)]
pub(crate) struct InvitationBody {
    invitation: String,
}

/// First step of joining: the request to hand to the administrator, with the fingerprint to
/// announce through another channel.
pub(crate) async fn join_community(
    ctx: Ctx,
    Json(b): Json<InvitationBody>,
) -> ApiResult<amana_node::JoinStarted> {
    let node = ctx.node.clone();
    node_call(move || node.community_join(b.invitation.trim())).await
}

#[derive(Deserialize)]
pub(crate) struct AdmitBody {
    #[serde(default)]
    community: String,
    request: String,
    #[serde(default)]
    fingerprint: String,
}

/// What the administrator checks before admitting someone: the applicant's fingerprint.
pub(crate) async fn inspect_join(
    ctx: Ctx,
    Json(b): Json<AdmitBody>,
) -> ApiResult<amana_node::JoinInfo> {
    let node = ctx.node.clone();
    node_call(move || node.community_inspect_join(b.request.trim())).await
}

pub(crate) async fn admit_to_community(
    ctx: Ctx,
    Json(b): Json<AdmitBody>,
) -> ApiResult<amana_node::TokenInfo> {
    let node = ctx.node.clone();
    node_call(move || node.community_admit(&b.community, b.request.trim(), &b.fingerprint)).await
}

#[derive(Deserialize)]
pub(crate) struct WelcomeBody {
    welcome: String,
}

pub(crate) async fn accept_welcome(
    ctx: Ctx,
    Json(b): Json<WelcomeBody>,
) -> ApiResult<amana_node::CommunitySummary> {
    let node = ctx.node.clone();
    node_call(move || node.community_accept(b.welcome.trim())).await
}

pub(crate) async fn export_roster(
    ctx: Ctx,
    Json(b): Json<CommunityBody>,
) -> ApiResult<amana_node::TokenInfo> {
    let node = ctx.node.clone();
    node_call(move || node.community_export(&b.community)).await
}

#[derive(Deserialize)]
pub(crate) struct RosterBody {
    community: String,
    roster: String,
}

pub(crate) async fn import_roster(
    ctx: Ctx,
    Json(b): Json<RosterBody>,
) -> ApiResult<amana_node::ImportReport> {
    let node = ctx.node.clone();
    node_call(move || node.community_import(&b.community, b.roster.trim())).await
}

#[derive(Deserialize)]
pub(crate) struct AddPeerBody {
    /// An `amana-peer:` ticket, or a member identifier (looked up in the rendezvous service).
    target: String,
}

pub(crate) async fn add_peer(
    ctx: Ctx,
    Json(b): Json<AddPeerBody>,
) -> ApiResult<amana_node::PeerInfo> {
    let node = ctx.node.clone();
    let target = b.target.trim().to_string();
    node_call(move || {
        if target.starts_with("amana-peer:") {
            node.peer_add(&target)
        } else {
            node.peer_add_member(&target)
        }
    })
    .await
}

/// An administrator removes a member: the reply is the update the other members import.
pub(crate) async fn remove_community_member(
    ctx: Ctx,
    Json(b): Json<CommunityBody>,
) -> ApiResult<amana_node::TokenInfo> {
    let node = ctx.node.clone();
    node_call(move || node.community_remove(&b.community, &b.member)).await
}

/// The founder appoints a member administrator: the reply is the update the other members import.
pub(crate) async fn promote_community_member(
    ctx: Ctx,
    Json(b): Json<CommunityBody>,
) -> ApiResult<amana_node::TokenInfo> {
    let node = ctx.node.clone();
    node_call(move || node.community_promote(&b.community, &b.member)).await
}

/// The founder makes an administrator an ordinary member again: the reply is the update the other
/// members import.
pub(crate) async fn demote_community_member(
    ctx: Ctx,
    Json(b): Json<CommunityBody>,
) -> ApiResult<amana_node::TokenInfo> {
    let node = ctx.node.clone();
    node_call(move || node.community_demote(&b.community, &b.member)).await
}

// ----- Administration --------------------------------------------------------------------------

pub(crate) async fn admin_accounts(ctx: Ctx) -> ApiResult<Vec<amana_node::AccountInfo>> {
    ctx.require_admin()?;
    let node = ctx.node.clone();
    node_call(move || node.accounts_info().map(|info| info.accounts)).await
}

#[derive(Deserialize)]
pub(crate) struct NewAccount {
    name: String,
}

/// Reserves an account and returns the enrollment token to hand to its future owner.
pub(crate) async fn admin_create_account(
    ctx: Ctx,
    Json(b): Json<NewAccount>,
) -> ApiResult<EnrollmentInfo> {
    ctx.require_admin()?;
    let node = ctx.node.clone();
    node_call(move || node.account_create(b.name.trim(), None, None)).await
}

#[derive(Deserialize)]
pub(crate) struct RemoveAccount {
    name: String,
    /// The name again: this deletes the account and all its data.
    confirm: String,
}

pub(crate) async fn admin_remove_account(
    ctx: Ctx,
    Json(b): Json<RemoveAccount>,
) -> ApiResult<serde_json::Value> {
    ctx.require_admin()?;
    if b.name == amana_node::ADMIN_ACCOUNT {
        return Err(
            NodeError::Invalid("the administrator's account cannot be deleted".into()).into(),
        );
    }
    let node = ctx.node.clone();
    node_call(move || node.account_remove(&b.name, &b.confirm).map(|()| json!({}))).await
}

#[derive(Deserialize)]
pub(crate) struct QuotaQuery {
    name: String,
}

pub(crate) async fn admin_account_quota(
    ctx: Ctx,
    axum::extract::Query(q): axum::extract::Query<QuotaQuery>,
) -> ApiResult<amana_node::QuotaPolicy> {
    ctx.require_admin()?;
    let node = ctx.node.clone();
    node_call(move || node.account_quota(&q.name, None)).await
}

/// `null` clears a limit; a field left out keeps its value.
fn change<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<u64>>, D::Error> {
    Option::<u64>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
pub(crate) struct QuotaChange {
    name: String,
    /// Most the account stores for its own member (bytes).
    #[serde(default, deserialize_with = "change")]
    storage: Option<Option<u64>>,
    /// Quota it offers to each other member (bytes).
    #[serde(default, deserialize_with = "change")]
    hosting_member: Option<Option<u64>>,
    /// Most it hosts for other members together (bytes).
    #[serde(default, deserialize_with = "change")]
    hosting_total: Option<Option<u64>>,
}

pub(crate) async fn admin_set_account_quota(
    ctx: Ctx,
    Json(b): Json<QuotaChange>,
) -> ApiResult<amana_node::QuotaPolicy> {
    ctx.require_admin()?;
    let as_change = |v: Option<Option<u64>>| match v {
        None => amana_node::Change::Keep,
        Some(None) => amana_node::Change::Clear,
        Some(Some(n)) => amana_node::Change::Set(n),
    };
    let update = amana_node::QuotaUpdate {
        storage: as_change(b.storage),
        hosting_member: as_change(b.hosting_member),
        hosting_total: as_change(b.hosting_total),
        ..Default::default()
    };
    let node = ctx.node.clone();
    node_call(move || node.account_quota(&b.name, Some(update))).await
}
