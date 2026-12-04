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

pub(crate) async fn remove_device(
    ctx: Ctx,
    axum::extract::Path(prefix): axum::extract::Path<String>,
) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.remote_revoke(&prefix).map(|()| json!({}))).await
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
