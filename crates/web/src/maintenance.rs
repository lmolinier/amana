//! Maintenance of the account's node: integrity check, garbage collection, packing, retention,
//! rate limits, and the deletion of a space.

use super::*;
use amana_node::{
    schedule::RateSpec, Change, DeleteSpaceReport, GcOptions, GcReport, LimitsInfo,
    MaintenanceStatus, PackInfo, RetentionInfo,
};

#[derive(Serialize)]
pub(crate) struct MaintenanceView {
    status: MaintenanceStatus,
    retention: RetentionInfo,
    limits: LimitsInfo,
}

pub(crate) async fn maintenance(ctx: Ctx) -> ApiResult<MaintenanceView> {
    let node = ctx.node.clone();
    node_call(move || {
        Ok(MaintenanceView {
            status: node.maintenance_status(),
            retention: node.retention_info()?,
            limits: node.limits_info(),
        })
    })
    .await
}

/// Set from the request that starts a check until that check ends.
static STARTING: AtomicBool = AtomicBool::new(false);

/// Starts an integrity check of the whole storage, which can last hours: it goes on in the
/// background, and the progress is in the status.
pub(crate) async fn verify(ctx: Ctx) -> ApiResult<MaintenanceStatus> {
    let node = ctx.node.clone();
    if node.maintenance_status().scrub.in_progress {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "busy",
            "a check is already running",
        ));
    }
    // The status only says "running" once the pass has begun: two requests close together would
    // both pass the check above and start two passes that last for hours.
    if STARTING.swap(true, Ordering::SeqCst) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "busy",
            "a check is already running",
        ));
    }
    std::thread::spawn({
        let node = node.clone();
        move || {
            // Reset even if the pass panics: otherwise no check could be started again.
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    STARTING.store(false, Ordering::SeqCst);
                }
            }
            let _reset = Reset;
            let _ = node.scrub_now();
        }
    });
    // Let the pass announce itself, so the answer already says that it is running.
    tokio::time::sleep(Duration::from_millis(300)).await;
    Ok(Json(node.maintenance_status()))
}

#[derive(Deserialize)]
pub(crate) struct GcBody {
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    hosted: bool,
}

pub(crate) async fn gc(ctx: Ctx, Json(b): Json<GcBody>) -> ApiResult<GcReport> {
    let node = ctx.node.clone();
    node_call(move || {
        node.gc_now(GcOptions {
            dry_run: b.dry_run,
            hosted: b.hosted,
            ..GcOptions::default()
        })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct PackBody {
    #[serde(default)]
    stats_only: bool,
}

pub(crate) async fn pack(ctx: Ctx, Json(b): Json<PackBody>) -> ApiResult<PackInfo> {
    let node = ctx.node.clone();
    node_call(move || node.pack_now(b.stats_only)).await
}

pub(crate) async fn rescan(ctx: Ctx) -> ApiResult<serde_json::Value> {
    let node = ctx.node.clone();
    node_call(move || node.rescan().map(|()| json!({}))).await
}

pub(crate) async fn jobs(ctx: Ctx) -> ApiResult<amana_node::jobs::JobsView> {
    let node = ctx.node.clone();
    node_call(move || Ok(node.jobs_status())).await
}

/// Where each index stands in each space: how many pictures, how many have their record, how many
/// of those say something.
pub(crate) async fn jobs_index(ctx: Ctx) -> ApiResult<Vec<amana_node::IndexStat>> {
    let node = ctx.node.clone();
    node_call(move || Ok(node.index_status(true))).await
}

#[derive(Deserialize)]
pub(crate) struct RebuildBody {
    kind: String,
}

/// Forgets the records of a kind of index and makes them again.
pub(crate) async fn jobs_rebuild(
    ctx: Ctx,
    Json(b): Json<RebuildBody>,
) -> ApiResult<amana_node::jobs::JobsView> {
    let node = ctx.node.clone();
    node_call(move || {
        node.index_rebuild(&b.kind)?;
        Ok(node.jobs_status())
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct JobsBody {
    /// The kind of work; all of it when absent.
    #[serde(default)]
    kind: Option<String>,
}

pub(crate) async fn jobs_pause(
    ctx: Ctx,
    Json(b): Json<JobsBody>,
) -> ApiResult<amana_node::jobs::JobsView> {
    let node = ctx.node.clone();
    node_call(move || Ok(node.jobs_pause(b.kind.as_deref()))).await
}

pub(crate) async fn jobs_resume(
    ctx: Ctx,
    Json(b): Json<JobsBody>,
) -> ApiResult<amana_node::jobs::JobsView> {
    let node = ctx.node.clone();
    node_call(move || Ok(node.jobs_resume(b.kind.as_deref()))).await
}

#[derive(Deserialize)]
pub(crate) struct RetentionBody {
    #[serde(default)]
    versions: Change<u32>,
    #[serde(default)]
    days: Change<u32>,
    #[serde(default)]
    cache_max_bytes: Change<u64>,
}

pub(crate) async fn set_retention(
    ctx: Ctx,
    Json(b): Json<RetentionBody>,
) -> ApiResult<RetentionInfo> {
    let node = ctx.node.clone();
    node_call(move || node.retention_update(b.versions, b.days, b.cache_max_bytes)).await
}

#[derive(Deserialize)]
pub(crate) struct LimitsBody {
    up: Option<RateSpec>,
    down: Option<RateSpec>,
    disk: Option<RateSpec>,
}

pub(crate) async fn set_limits(ctx: Ctx, Json(b): Json<LimitsBody>) -> ApiResult<LimitsInfo> {
    let node = ctx.node.clone();
    node_call(move || node.limits_set_defaults(b.up, b.down, b.disk)).await
}

#[derive(Deserialize)]
pub(crate) struct RuleBody {
    name: String,
}

pub(crate) async fn remove_limit_window(
    ctx: Ctx,
    Json(b): Json<RuleBody>,
) -> ApiResult<LimitsInfo> {
    let node = ctx.node.clone();
    node_call(move || node.limits_remove_rule(&b.name)).await
}

#[derive(Deserialize)]
pub(crate) struct DeleteSpaceBody {
    name: String,
    confirm: String,
}

/// Deletes one of our spaces and everything that belongs to it, here and at the hosts.
pub(crate) async fn delete_space(
    ctx: Ctx,
    Json(b): Json<DeleteSpaceBody>,
) -> ApiResult<DeleteSpaceReport> {
    let node = ctx.node.clone();
    node_call(move || node.delete_space(&b.name, &b.confirm)).await
}
