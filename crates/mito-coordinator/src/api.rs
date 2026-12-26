//! HTTP API, live event stream, worker WebSocket and the embedded dashboard.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, warn};
use mito_proto::{AgentRequest, CoordMsg, Event, JobSpec, JobState, PairRequest, PairResponse, Role, WorkerMsg};

use crate::state::Coordinator;

type Shared = Arc<Coordinator>;

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, e.to_string())
}

fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, format!("no such {what}"))
}

type ApiResult<T> = Result<Json<T>, ApiError>;

pub fn router(c: Shared) -> Router {
    let protected = Router::new()
        .route("/api/cluster", get(cluster))
        .route("/api/devices", get(devices))
        .route("/api/devices/{id}", get(device))
        .route("/api/jobs", get(list_jobs).post(submit))
        .route("/api/jobs/{id}", get(job))
        .route("/api/jobs/{id}/cancel", post(cancel))
        .route("/api/jobs/{id}/pause", post(pause))
        .route("/api/jobs/{id}/resume", post(resume))
        .route("/api/jobs/{id}/input", post(job_input))
        .route("/api/jobs/{id}/resize", post(job_resize))
        .route("/api/jobs/{id}/logs", get(logs))
        .route("/api/jobs/{id}/changes", get(changes))
        .route("/api/jobs/{id}/continue", post(continue_job))
        .route("/api/jobs/{id}/restart", post(restart_job))
        .route("/api/jobs/{id}/apply", post(apply_changes))
        .route("/api/jobs/{id}/undo", post(undo_changes))
        .route("/api/workspaces", get(list_workspaces).post(add_workspace))
        .route("/api/workspaces/{name}", axum::routing::delete(remove_workspace).post(set_workspace))
        .route("/api/workspaces/{name}/changes", get(workspace_changes))
        .route("/api/runs", get(runs))
        .route("/api/runs/{run}", get(run_one))
        .route("/api/runs/{run}/heartbeat", post(run_heartbeat))
        .route("/api/runs/{run}/peers", get(run_peers))
        .route("/api/runs/{run}/messages", get(run_messages).post(run_send))
        .route("/api/runs/{run}/inbox", get(run_inbox))
        .route("/api/sessions", get(sessions))
        .route("/api/agents", post(spawn_agent))
        .route("/api/events", get(events))
        .merge(crate::monitor::router());

    // Managing devices and handing out access is for admins only.
    let admin = Router::new()
        .route("/api/devices/{id}", axum::routing::delete(forget_device))
        .route("/api/devices/{id}/drain", post(drain))
        .route("/api/devices/{id}/clean", post(clean))
        .route("/api/devices/{id}/share", axum::routing::put(set_share))
        .route("/api/pair/code", post(new_pairing_code))
        .route("/api/tokens", get(list_tokens))
        .route("/api/tokens/{id}", axum::routing::delete(revoke_token))
        .route("/api/replica", get(replica))
        .route("/api/standby", post(set_standby))
        .route("/api/stepdown", post(step_down))
        .merge(crate::monitor::admin_router())
        .route_layer(middleware::from_fn(require_admin));

    let protected = protected
        .merge(crate::schedules::router())
        .merge(admin)
        .route_layer(middleware::from_fn_with_state(c.clone(), auth));

    Router::new()
        .merge(protected)
        .route("/api/health", get(health))
        .route("/api/pair", post(pair))
        .route("/ws/worker", get(worker_ws))
        .route("/worker/workspaces/{name}", get(workspace_files))
        .route("/", get(dashboard))
        .route("/app.js", get(dashboard_js))
        .route("/app.css", get(dashboard_css))
        .route("/shared/{file}", get(shared_asset))
        .route("/shared/vendor/xterm/{file}", get(xterm_asset))
        .layer(middleware::map_response(security_headers))
        .with_state(c)
}

async fn security_headers<B>(mut res: axum::http::Response<B>) -> axum::http::Response<B> {
    let h = res.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    h.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    res
}

// ----- auth ----------------------------------------------------------------

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

async fn auth(State(c): State<Shared>, Query(q): Query<TokenQuery>, headers: HeaderMap, req: Request, next: Next) -> Response {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string);
    // Browsers cannot set headers on a WebSocket, so only the event stream
    // may carry the token in the URL (URLs end up in logs and history).
    let query_token = if req.uri().path() == "/api/events" { q.token } else { None };
    let token = bearer.or(query_token);
    let role = token.as_deref().and_then(|t| c.token_role(t.trim()));
    let caller = Caller { job: token.as_deref().and_then(|t| c.token_job(t.trim())) };
    // A standby's token pulls copies and does nothing else.
    if token.as_deref().is_some_and(|t| c.is_standby_token(t.trim())) && req.uri().path() != "/api/replica" {
        return ApiError(StatusCode::FORBIDDEN, "a standby's token only pulls copies".into()).into_response();
    }
    match role {
        None => ApiError(StatusCode::UNAUTHORIZED, "missing or invalid token".into()).into_response(),
        Some(role) if !role.can_use_api() => {
            ApiError(StatusCode::FORBIDDEN, format!("a {} token cannot use the API", role.as_str())).into_response()
        }
        Some(role) => {
            let mut req = req;
            req.extensions_mut().insert(role);
            req.extensions_mut().insert(caller);
            next.run(req).await
        }
    }
}

async fn require_admin(req: Request, next: Next) -> Response {
    match req.extensions().get::<Role>() {
        Some(Role::Admin) => next.run(req).await,
        _ => ApiError(StatusCode::FORBIDDEN, "this needs an admin token".into()).into_response(),
    }
}

/// Who is calling, beyond their role: the job, when it calls with a job's own
/// token (an agent working as a cell of a run).
#[derive(Clone, Debug, Default)]
struct Caller {
    job: Option<String>,
}

// ----- handlers ----------------------------------------------------------------

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "ok": true, "service": "mito-coordinator", "version": env!("CARGO_PKG_VERSION") }))
}

async fn pair(State(c): State<Shared>, Json(req): Json<PairRequest>) -> ApiResult<PairResponse> {
    let name = req.client_name.unwrap_or_else(|| "client".into());
    let p = c.pair(&req.code, &name).map_err(|e| ApiError(StatusCode::FORBIDDEN, e.to_string()))?;
    Ok(Json(PairResponse { token: p.token, role: p.role, worker_token: p.worker_token }))
}

#[derive(Deserialize, Default)]
struct PairCodeRequest {
    /// `client` (default), `worker` or `admin`.
    role: Option<String>,
    /// Also hand out a worker token (for the Mitochondria desktop app).
    #[serde(default)]
    with_worker: bool,
}

async fn new_pairing_code(State(c): State<Shared>, body: Option<Json<PairCodeRequest>>) -> ApiResult<serde_json::Value> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let role = match body.role {
        None => Role::Client,
        Some(r) => Role::parse(&r).ok_or_else(|| bad(format!("unknown role '{r}' (admin, client or worker)")))?,
    };
    let (code, expires_ms) = c.new_pairing_code_with(role, body.with_worker);
    Ok(Json(json!({ "code": code, "expires_ms": expires_ms, "role": role, "with_worker": body.with_worker })))
}

async fn cluster(State(c): State<Shared>) -> Json<mito_proto::ClusterSummary> {
    Json(c.summary())
}

#[derive(Deserialize)]
struct ReplicaQuery {
    /// The version of the copy the standby already has.
    since: Option<u64>,
    /// Where the standby would serve from (`host:port`).
    addr: Option<String>,
}

/// Choose the device that takes over when this machine goes away.
async fn set_standby(State(c): State<Shared>, Json(req): Json<mito_proto::SetStandby>) -> ApiResult<mito_proto::ClusterSummary> {
    c.set_standby(req.device.as_deref().map(str::trim).filter(|d| !d.is_empty())).map_err(bad)?;
    Ok(Json(c.summary()))
}

/// The main machine is back and has taken this standby's copy.
async fn step_down(State(c): State<Shared>) -> Result<StatusCode, ApiError> {
    c.step_down().map_err(|e| ApiError(StatusCode::CONFLICT, e.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

/// A copy of the database for the standby, or 304 if it has the latest.
async fn replica(State(c): State<Shared>, Query(q): Query<ReplicaQuery>) -> Result<Response, ApiError> {
    let dir = c.config.db_path.as_deref().and_then(std::path::Path::parent).map(|d| d.join("replicas")).unwrap_or_else(std::env::temp_dir);
    // VACUUM INTO reads the whole database: off the async threads.
    let r = tokio::task::spawn_blocking(move || c.replica(q.since, q.addr.as_deref(), &dir))
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("could not copy the database: {e:#}")))?;
    Ok(match r {
        None => StatusCode::NOT_MODIFIED.into_response(),
        Some(r) => ([(header::CONTENT_TYPE, "application/vnd.sqlite3".to_string()), (header::HeaderName::from_static("x-mito-version"), r.version.to_string())], r.bytes).into_response(),
    })
}

async fn devices(State(c): State<Shared>) -> Json<Vec<mito_proto::DeviceView>> {
    Json(c.devices())
}

async fn device(State(c): State<Shared>, Path(id): Path<String>) -> ApiResult<mito_proto::DeviceView> {
    c.device(&id).map(Json).ok_or_else(|| not_found("device"))
}

async fn forget_device(State(c): State<Shared>, Path(id): Path<String>) -> ApiResult<serde_json::Value> {
    c.forget_device(&id).map_err(bad)?;
    Ok(Json(json!({ "ok": true })))
}

async fn list_tokens(State(c): State<Shared>) -> Json<Vec<crate::state::TokenView>> {
    Json(c.list_tokens())
}

async fn revoke_token(State(c): State<Shared>, Path(id): Path<String>) -> ApiResult<serde_json::Value> {
    c.revoke_token(&id).map_err(|_| not_found("token"))?;
    Ok(Json(json!({ "ok": true })))
}

/// Change a device's sharing limits from another device.
async fn set_share(State(c): State<Shared>, Path(id): Path<String>, Json(share): Json<mito_proto::Share>) -> ApiResult<mito_proto::DeviceView> {
    use crate::state::ShareError;
    c.set_share(&id, share).map(Json).map_err(|e| match e {
        ShareError::NoDevice => not_found("device"),
        ShareError::Refused => ApiError(StatusCode::CONFLICT, "this device doesn't allow changes from other devices".into()),
        ShareError::Offline => ApiError(StatusCode::CONFLICT, "this device is offline".into()),
        ShareError::Invalid(m) => bad(m),
    })
}

#[derive(Deserialize)]
struct DrainBody {
    #[serde(default = "yes")]
    drain: bool,
}

fn yes() -> bool {
    true
}

async fn drain(State(c): State<Shared>, Path(id): Path<String>, body: Option<Json<DrainBody>>) -> ApiResult<mito_proto::DeviceView> {
    let drain = body.map(|b| b.drain).unwrap_or(true);
    c.set_draining(&id, drain).map(Json).map_err(bad)
}

async fn clean(
    State(c): State<Shared>,
    Path(id): Path<String>,
    body: Option<Json<mito_proto::CleanRequest>>,
) -> ApiResult<mito_proto::CleanResponse> {
    let req = body.map(|b| b.0).unwrap_or_default();
    match c.clean_device(&id, req, std::time::Duration::from_secs(30)).await {
        Ok(Some(r)) => Ok(Json(r)),
        Ok(None) => Err(ApiError(
            StatusCode::GATEWAY_TIMEOUT,
            "the device didn't answer (an older worker can't clean; update it)".into(),
        )),
        Err(e) => Err(ApiError(StatusCode::NOT_FOUND, e.to_string())),
    }
}

#[derive(Deserialize)]
struct JobsQuery {
    state: Option<String>,
    limit: Option<usize>,
}

async fn list_jobs(State(c): State<Shared>, Query(q): Query<JobsQuery>) -> ApiResult<Vec<mito_proto::Job>> {
    let state = match q.state.as_deref() {
        None | Some("") => None,
        Some(s) => Some(JobState::parse(s).ok_or_else(|| bad(format!("unknown state {s}")))?),
    };
    Ok(Json(c.jobs(state, q.limit.unwrap_or(200).min(5000))))
}

async fn submit(State(c): State<Shared>, Json(spec): Json<JobSpec>) -> ApiResult<mito_proto::Job> {
    if spec.continues.is_some() || spec.resume_session.is_some() {
        return Err(bad("continue a job with POST /api/jobs/{id}/continue"));
    }
    c.submit(spec).map(Json).map_err(bad)
}

#[derive(Deserialize)]
struct ContinueBody {
    prompt: String,
    timeout_secs: Option<u64>,
    /// Permissions to add, as the agent's own rules.
    #[serde(default)]
    allow: Vec<String>,
}

async fn continue_job(
    State(c): State<Shared>,
    Path(id): Path<String>,
    Json(b): Json<ContinueBody>,
) -> Result<(StatusCode, Json<mito_proto::Job>), ApiError> {
    use crate::sessions::ContinueError;
    c.continue_job_allowing(&id, &b.prompt, b.timeout_secs, &b.allow).map(|j| (StatusCode::CREATED, Json(j))).map_err(|e| match e {
        ContinueError::NotFound => not_found("job"),
        ContinueError::Conflict(m) => ApiError(StatusCode::CONFLICT, m),
        ContinueError::Invalid(m) => bad(m),
    })
}

#[derive(Deserialize)]
struct SessionsQuery {
    limit: Option<usize>,
}

async fn sessions(State(c): State<Shared>, Query(q): Query<SessionsQuery>) -> Json<Vec<mito_proto::Session>> {
    Json(c.sessions(q.limit.unwrap_or(50).min(500)))
}

async fn spawn_agent(State(c): State<Shared>, Json(req): Json<AgentRequest>) -> ApiResult<mito_proto::Job> {
    c.submit(req.into_spec()).map(Json).map_err(bad)
}

// ----- workspaces -----------------------------------------------------------

/// git on the disk, off the server's own threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// The user's own folder is for the user, and the agent they talk to: an agent
/// working in a job sends its changes back and leaves putting them in to them.
fn not_from_a_job(caller: &Caller) -> Result<(), ApiError> {
    match caller.job {
        Some(_) => Err(ApiError(StatusCode::FORBIDDEN, "an agent in a job can't change the user's workspaces".into())),
        None => Ok(()),
    }
}

async fn list_workspaces(State(c): State<Shared>) -> ApiResult<Vec<mito_proto::Workspace>> {
    blocking(move || {
        let mut v = c.workspaces.list();
        for w in &mut v {
            w.waiting = c.workspace_changes(&w.name).iter().filter(|x| x.applied_ms.is_none() && !x.closed).count() as u32;
        }
        Json(v)
    })
    .await
}

#[derive(Deserialize)]
struct NewWorkspace {
    /// The folder, on the machine the coordinator runs on. It has a `MITO.md`.
    path: String,
    /// Write the `MITO.md` if there is none (admin only).
    #[serde(default)]
    create: bool,
}

async fn add_workspace(
    State(c): State<Shared>,
    axum::Extension(role): axum::Extension<Role>,
    axum::Extension(caller): axum::Extension<Caller>,
    Json(b): Json<NewWorkspace>,
) -> ApiResult<serde_json::Value> {
    not_from_a_job(&caller)?;
    if b.create && role != Role::Admin {
        return Err(ApiError(StatusCode::FORBIDDEN, "only the main computer can make a new workspace".into()));
    }
    let name = blocking(move || c.workspaces.add(&b.path, b.create)).await?.map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(json!({ "name": name })))
}

async fn remove_workspace(
    State(c): State<Shared>,
    axum::Extension(caller): axum::Extension<Caller>,
    Path(name): Path<String>,
) -> ApiResult<serde_json::Value> {
    not_from_a_job(&caller)?;
    blocking(move || c.workspaces.remove(&name)).await?.map_err(|e| ApiError(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({ "removed": true })))
}

async fn workspace_changes(State(c): State<Shared>, Path(name): Path<String>) -> ApiResult<Vec<mito_proto::WorkspaceChange>> {
    if !c.workspaces.exists(&name) {
        return Err(not_found("workspace"));
    }
    Ok(Json(c.workspace_changes(&name)))
}

#[derive(Deserialize, Default)]
struct ApplyBody {
    /// Only say whether it would work.
    #[serde(default)]
    check: bool,
}

/// Put what a job changed into its workspace's folder.
async fn apply_changes(
    State(c): State<Shared>,
    axum::Extension(caller): axum::Extension<Caller>,
    Path(id): Path<String>,
    body: Option<Json<ApplyBody>>,
) -> ApiResult<serde_json::Value> {
    use crate::workspaces::ApplyError;
    not_from_a_job(&caller)?;
    let check = body.is_some_and(|b| b.check);
    let job = c.job(&id).ok_or_else(|| not_found("job"))?;
    if !job.state.is_terminal() {
        return Err(bad("this job is still running"));
    }
    let (name, ch, patch) = c.workspace_patch(&job).map_err(bad)?;
    let into = name.clone();
    blocking(move || c.workspaces.apply(&into, &id, &patch, check)).await?.map_err(|e| match e {
        ApplyError::Conflict(m) => ApiError(StatusCode::CONFLICT, m),
        ApplyError::Other(e) => bad(format!("{e:#}")),
    })?;
    Ok(Json(json!({ "applied": !check, "workspace": name, "files": ch.summary.files, "stat": ch.stat })))
}

/// Take what a job changed out of its workspace's folder again.
async fn undo_changes(
    State(c): State<Shared>,
    axum::Extension(caller): axum::Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    use crate::workspaces::ApplyError;
    not_from_a_job(&caller)?;
    let job = c.job(&id).ok_or_else(|| not_found("job"))?;
    let (name, ch, patch) = c.workspace_patch(&job).map_err(bad)?;
    let from = name.clone();
    blocking(move || c.workspaces.undo(&from, &id, &patch)).await?.map_err(|e| match e {
        ApplyError::Conflict(m) => ApiError(StatusCode::CONFLICT, m),
        ApplyError::Other(e) => bad(format!("{e:#}")),
    })?;
    Ok(Json(json!({ "undone": true, "workspace": name, "files": ch.summary.files })))
}

#[derive(Deserialize)]
struct WorkspaceSettings {
    /// Changes go into the folder by themselves when a job succeeds.
    auto: bool,
}

async fn set_workspace(
    State(c): State<Shared>,
    axum::Extension(caller): axum::Extension<Caller>,
    Path(name): Path<String>,
    Json(b): Json<WorkspaceSettings>,
) -> ApiResult<serde_json::Value> {
    not_from_a_job(&caller)?;
    c.workspaces.set_auto(&name, b.auto).map_err(|e| ApiError(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({ "name": name, "auto": b.auto })))
}

#[derive(Deserialize)]
struct FilesQuery {
    job: String,
    /// The snapshot the device already has.
    have: Option<String>,
}

/// For workers: the workspace as it is now, for a job placed on one of them.
async fn workspace_files(State(c): State<Shared>, Path(name): Path<String>, Query(q): Query<FilesQuery>, headers: HeaderMap) -> Result<Response, ApiError> {
    let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").trim().to_string();
    if !matches!(c.token_role(&token), Some(Role::Worker | Role::Admin)) || c.is_standby_token(&token) || c.token_job(&token).is_some() {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "only a worker gets a workspace's files".into()));
    }
    if !c.job(&q.job).is_some_and(|j| j.state.is_active() && j.spec.workspace.name() == Some(&name)) {
        return Err(ApiError(StatusCode::FORBIDDEN, "no job is running in this workspace".into()));
    }
    let (commit, bundle) = blocking(move || c.workspaces.bundle(&name, q.have.as_deref())).await?.map_err(|e| ApiError(StatusCode::CONFLICT, format!("{e:#}")))?;
    let status = if bundle.is_some() { StatusCode::OK } else { StatusCode::NO_CONTENT };
    Ok((status, [("x-mito-commit", commit)], bundle.unwrap_or_default()).into_response())
}

async fn job(State(c): State<Shared>, Path(id): Path<String>) -> ApiResult<mito_proto::Job> {
    c.job(&id).map(Json).ok_or_else(|| not_found("job"))
}

#[derive(Deserialize, Default)]
struct RestartBody {
    device: Option<String>,
}

async fn restart_job(
    State(c): State<Shared>,
    Path(id): Path<String>,
    body: Option<Json<RestartBody>>,
) -> Result<(StatusCode, Json<mito_proto::Job>), ApiError> {
    let device = body.and_then(|b| b.0.device).filter(|d| !d.trim().is_empty());
    match c.job(&id) {
        None => Err(not_found("job")),
        Some(_) => c.restart_job(&id, device).map(|j| (StatusCode::CREATED, Json(j))).map_err(bad),
    }
}

// ----- runs: who is in them, and the mail between their agents --------------

/// A cell may only see its own run.
fn own_run(c: &Shared, caller: &Caller, run: &str) -> Result<(), ApiError> {
    match &caller.job {
        Some(job) if !c.may_reach(job, run) => Err(ApiError(StatusCode::FORBIDDEN, "a job can only reach its own run".into())),
        _ => Ok(()),
    }
}

async fn runs(State(c): State<Shared>, axum::Extension(caller): axum::Extension<Caller>) -> Json<Vec<mito_proto::RunView>> {
    let mut v = c.runs();
    if let Some(job) = &caller.job {
        v.retain(|r| c.may_reach(job, &r.id));
    }
    Json(v)
}

async fn run_one(State(c): State<Shared>, axum::Extension(caller): axum::Extension<Caller>, Path(run): Path<String>) -> ApiResult<mito_proto::RunView> {
    own_run(&c, &caller, &run)?;
    c.run_view(&run).map(Json).ok_or_else(|| not_found("run"))
}

async fn run_heartbeat(
    State(c): State<Shared>,
    axum::Extension(caller): axum::Extension<Caller>,
    Path(run): Path<String>,
    Json(mut hb): Json<mito_proto::RunHeartbeat>,
) -> Result<StatusCode, ApiError> {
    if let Some(job) = &caller.job {
        // Only a cell orchestrating children of its own heartbeats, and it
        // can't take over a run it merely belongs to.
        let joined = c.job(job).is_some_and(|j| j.spec.group.as_deref() == Some(run.as_str()));
        if joined || !c.may_reach(job, &run) {
            return Err(ApiError(StatusCode::FORBIDDEN, "a job heartbeats only a run it orchestrates".into()));
        }
        hb.job_id = Some(job.clone());
    }
    c.heartbeat(&run, hb);
    Ok(StatusCode::NO_CONTENT)
}

async fn run_peers(State(c): State<Shared>, axum::Extension(caller): axum::Extension<Caller>, Path(run): Path<String>) -> ApiResult<Vec<mito_proto::Peer>> {
    own_run(&c, &caller, &run)?;
    Ok(Json(c.peers(&run)))
}

async fn run_messages(State(c): State<Shared>, axum::Extension(caller): axum::Extension<Caller>, Path(run): Path<String>) -> ApiResult<Vec<mito_proto::Message>> {
    own_run(&c, &caller, &run)?;
    Ok(Json(c.messages(&run)))
}

#[derive(Deserialize)]
struct SendBody {
    to: String,
    text: String,
    /// `orchestrator` (default) or `user`; a job always sends as itself.
    from: Option<String>,
}

async fn run_send(
    State(c): State<Shared>,
    axum::Extension(caller): axum::Extension<Caller>,
    Path(run): Path<String>,
    Json(b): Json<SendBody>,
) -> Result<(StatusCode, Json<mito_proto::Message>), ApiError> {
    own_run(&c, &caller, &run)?;
    let from = match (&caller.job, b.from.as_deref()) {
        (Some(job), _) => job.clone(),
        (None, None | Some("orchestrator")) => crate::state::runs::ORCHESTRATOR.to_string(),
        (None, Some("user")) => crate::state::runs::USER.to_string(),
        (None, Some(other)) => return Err(bad(format!("send as orchestrator or user, not {other}"))),
    };
    c.send_message(&run, &from, &b.to, &b.text).map(|m| (StatusCode::CREATED, Json(m))).map_err(bad)
}

#[derive(Deserialize)]
struct InboxQuery {
    /// Whose mail: `orchestrator` (default), `user` or a job id. A job reads its own.
    #[serde(rename = "as")]
    reader: Option<String>,
    /// Wait this many seconds (at most 120) for a message to arrive.
    wait: Option<u64>,
}

async fn run_inbox(
    State(c): State<Shared>,
    axum::Extension(caller): axum::Extension<Caller>,
    Path(run): Path<String>,
    Query(q): Query<InboxQuery>,
) -> ApiResult<Vec<mito_proto::Message>> {
    own_run(&c, &caller, &run)?;
    let reader = caller.job.clone().or(q.reader).unwrap_or_else(|| crate::state::runs::ORCHESTRATOR.to_string());
    let wait = Duration::from_secs(q.wait.unwrap_or(0).min(120));
    Ok(Json(c.wait_inbox(&run, &reader, wait).await))
}

async fn cancel(State(c): State<Shared>, Path(id): Path<String>) -> ApiResult<mito_proto::Job> {
    c.cancel(&id).map(Json).map_err(|e| ApiError(StatusCode::NOT_FOUND, e.to_string()))
}

async fn pause(State(c): State<Shared>, Path(id): Path<String>) -> ApiResult<mito_proto::Job> {
    set_paused(&c, &id, true)
}

async fn resume(State(c): State<Shared>, Path(id): Path<String>) -> ApiResult<mito_proto::Job> {
    set_paused(&c, &id, false)
}

fn set_paused(c: &Shared, id: &str, paused: bool) -> ApiResult<mito_proto::Job> {
    c.set_paused(id, paused).map(Json).map_err(|e| {
        let code = if e.to_string() == "no such job" { StatusCode::NOT_FOUND } else { StatusCode::CONFLICT };
        ApiError(code, e.to_string())
    })
}

#[derive(Deserialize)]
struct InputBody {
    data: String,
}

#[derive(Deserialize)]
struct ResizeBody {
    cols: u16,
    rows: u16,
}

fn pty_err(e: anyhow::Error) -> ApiError {
    let code = if e.to_string() == "no such job" { StatusCode::NOT_FOUND } else { StatusCode::CONFLICT };
    ApiError(code, e.to_string())
}

/// Keystrokes for a job running in a terminal.
async fn job_input(State(c): State<Shared>, Path(id): Path<String>, Json(b): Json<InputBody>) -> ApiResult<serde_json::Value> {
    if b.data.len() > 64 * 1024 {
        return Err(bad("input is at most 64 KB at a time"));
    }
    c.job_input(&id, b.data).map_err(pty_err)?;
    Ok(Json(json!({ "ok": true })))
}

async fn job_resize(State(c): State<Shared>, Path(id): Path<String>, Json(b): Json<ResizeBody>) -> ApiResult<serde_json::Value> {
    c.job_resize(&id, b.cols, b.rows).map_err(|e| if e.to_string().starts_with("cols") { bad(e) } else { pty_err(e) })?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct LogsQuery {
    after: Option<u64>,
    limit: Option<usize>,
}

async fn changes(State(c): State<Shared>, Path(id): Path<String>) -> ApiResult<mito_proto::JobChanges> {
    if c.job(&id).is_none() {
        return Err(not_found("job"));
    }
    c.changes(&id).map_err(bad)?.map(Json).ok_or_else(|| not_found("change record for this job (only jobs in a git workspace have one)"))
}

async fn logs(State(c): State<Shared>, Path(id): Path<String>, Query(q): Query<LogsQuery>) -> ApiResult<Vec<mito_proto::LogChunk>> {
    if c.job(&id).is_none() {
        return Err(not_found("job"));
    }
    c.logs(&id, q.after, q.limit.unwrap_or(1000).min(10_000)).map(Json).map_err(bad)
}

// ----- live events -----------------------------------------------------------

#[derive(Deserialize)]
struct EventsQuery {
    /// Only events about this job.
    job: Option<String>,
}

async fn events(State(c): State<Shared>, Query(q): Query<EventsQuery>, ws: WebSocketUpgrade) -> Response {
    let rx = c.subscribe();
    ws.on_upgrade(move |socket| pump_events(socket, rx, q.job))
}

async fn pump_events(mut socket: WebSocket, mut rx: broadcast::Receiver<Event>, job: Option<String>) {
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    if !ev.visible_to(job.as_deref()) { continue; }
                    let Ok(text) = serde_json::to_string(&ev) else { continue };
                    if socket.send(Message::Text(text.into())).await.is_err() { return; }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    let note = json!({ "type": "lagged", "missed": n }).to_string();
                    if socket.send(Message::Text(note.into())).await.is_err() { return; }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
        }
    }
}

// ----- workers -----------------------------------------------------------------

async fn worker_ws(State(c): State<Shared>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(16 << 20).on_upgrade(move |socket| worker_session(c, socket))
}

async fn worker_session(c: Shared, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();

    let hello = match tokio::time::timeout(Duration::from_secs(10), stream.next()).await {
        Ok(Some(Ok(Message::Text(t)))) => match serde_json::from_str::<WorkerMsg>(&t) {
            Ok(m) => m,
            Err(e) => {
                warn!(error = %e, "bad hello from worker");
                return;
            }
        },
        _ => return,
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<CoordMsg>();
    let (device_id, conn_id) = match c.worker_connected(hello, tx) {
        Ok(v) => v,
        Err(refusal) => {
            warn!(reason = %refusal.0, "refused worker");
            let msg = serde_json::to_string(&CoordMsg::Refused { reason: refusal.0 }).unwrap_or_default();
            let _ = sink.send(Message::Text(msg.into())).await;
            let _ = sink.close().await;
            return;
        }
    };

    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let last = matches!(msg, CoordMsg::Refused { .. });
            let Ok(text) = serde_json::to_string(&msg) else { continue };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
            if last {
                let _ = sink.close().await;
                break;
            }
        }
    });

    while let Some(msg) = stream.next().await {
        match msg {
            Ok(Message::Text(t)) => match serde_json::from_str::<WorkerMsg>(&t) {
                Ok(m) => c.worker_message(&device_id, conn_id, m),
                Err(e) => debug!(error = %e, "unparseable worker message"),
            },
            Ok(Message::Close(_)) | Err(_) => break,
            _ => {}
        }
        if writer.is_finished() {
            break;
        }
    }
    writer.abort();
    c.worker_disconnected(&device_id, conn_id);
}

// ----- dashboard -----------------------------------------------------------------

const DASHBOARD_HTML: &str = include_str!("../../../dashboard/index.html");

/// The page's CSP. Every script comes from this origin: the dashboard has no
/// inline scripts or handlers (a test below keeps it that way).
const DASHBOARD_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
     connect-src 'self' ws: wss:; frame-ancestors 'none'; base-uri 'none'; object-src 'none'";

async fn dashboard() -> impl IntoResponse {
    ([(header::CONTENT_SECURITY_POLICY, DASHBOARD_CSP)], Html(DASHBOARD_HTML))
}

async fn dashboard_js() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("../../../dashboard/app.js"))
}

async fn dashboard_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("../../../dashboard/app.css"))
}

/// xterm.js (MIT, vendored in shared/vendor/xterm) for interactive terminals.
async fn xterm_asset(Path(file): Path<String>) -> Response {
    let (kind, body) = match file.as_str() {
        "xterm.js" => ("text/javascript; charset=utf-8", include_str!("../../../shared/vendor/xterm/xterm.js")),
        "addon-fit.js" => ("text/javascript; charset=utf-8", include_str!("../../../shared/vendor/xterm/addon-fit.js")),
        "xterm.css" => ("text/css; charset=utf-8", include_str!("../../../shared/vendor/xterm/xterm.css")),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

/// The plain-JS files shared with the desktop app and the phone app (see
/// `shared/`). Served from this origin so the page's CSP stays `script-src 'self'`.
async fn shared_asset(Path(file): Path<String>) -> Response {
    let (kind, body) = match file.as_str() {
        "agent-events.js" => ("text/javascript; charset=utf-8", include_str!("../../../shared/agent-events.js")),
        "ansi.js" => ("text/javascript; charset=utf-8", include_str!("../../../shared/ansi.js")),
        "loom.js" => ("text/javascript; charset=utf-8", include_str!("../../../shared/loom.js")),
        "loom.css" => ("text/css; charset=utf-8", include_str!("../../../shared/loom.css")),
        "memory-bar.js" => ("text/javascript; charset=utf-8", include_str!("../../../shared/memory-bar.js")),
        "terminal.js" => ("text/javascript; charset=utf-8", include_str!("../../../shared/terminal.js")),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dashboard_runs_under_a_strict_csp() {
        assert!(DASHBOARD_CSP.contains("script-src 'self';"));
        assert!(DASHBOARD_CSP.contains("frame-ancestors 'none'"));
        // Inline scripts and handlers would be blocked by script-src 'self'.
        let html = DASHBOARD_HTML.to_ascii_lowercase();
        for tag in html.match_indices("<script").map(|(i, _)| &html[i..i + html[i..].find('>').unwrap_or(0)]) {
            assert!(tag.contains(" src="), "inline <script> in dashboard/index.html: {tag}");
        }
        assert!(!html.contains(" onclick=") && !html.contains(" onload="), "inline handler in dashboard/index.html");
    }
}
