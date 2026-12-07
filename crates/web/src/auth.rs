//! Who is calling: the session cookie, the CSRF token, sign-in, sign-out and enrollment.

use super::*;
use amana_shared_kernel::LockExt;

// ----- Authentication --------------------------------------------------------------------------

/// A signed-in request: whose account, and which node serves it.
pub(crate) struct Ctx {
    pub(crate) app: Shared,
    pub(crate) account: String,
    pub(crate) node: Arc<Node>,
    pub(crate) csrf: String,
}

pub(crate) fn cookie_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_string())
}

/// A browser sends `Origin` on cross-site and on state-changing requests: it must be this very
/// host (this also stops DNS-rebinding pages from driving the interface).
pub(crate) fn origin_is_ours(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let origin = origin.to_str().ok().and_then(|o| o.split_once("://"));
    match (origin, host) {
        (Some((_, origin_host)), Some(host)) => origin_host == host,
        _ => false,
    }
}

impl FromRequestParts<Shared> for Ctx {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, ApiError> {
        let unauthorized =
            || ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized", "sign in first");
        if !origin_is_ours(&parts.headers) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "request from another origin",
            ));
        }
        let token = cookie_of(&parts.headers).ok_or_else(unauthorized)?;
        let (account, csrf) = {
            let mut sessions = app.sessions.locked();
            let session = sessions.get_mut(&token).ok_or_else(unauthorized)?;
            if session.last_seen.elapsed() >= SESSION_IDLE {
                sessions.remove(&token);
                return Err(unauthorized());
            }
            session.last_seen = Instant::now();
            (session.account.clone(), session.csrf.clone())
        };
        let safe = matches!(parts.method, Method::GET | Method::HEAD);
        if !safe
            && parts.headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok()) != Some(csrf.as_str())
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "csrf",
                "missing or wrong CSRF token",
            ));
        }
        let node = app.admin.account_node(&account).ok_or_else(|| {
            ApiError::new(
                StatusCode::LOCKED,
                "account_locked",
                format!("the account {account} is locked: sign in again to unlock it"),
            )
        })?;
        Ok(Ctx {
            app: app.clone(),
            account,
            node,
            csrf,
        })
    }
}

impl Ctx {
    pub(crate) fn is_admin(&self) -> bool {
        self.account == ADMIN_ACCOUNT
    }

    pub(crate) fn require_admin(&self) -> Result<(), ApiError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "reserved to the administrator",
            ))
        }
    }
}

// ----- Session ---------------------------------------------------------------------------------

#[derive(Serialize)]
pub(crate) struct SessionInfo {
    account: String,
    admin: bool,
    csrf: String,
}

/// What an app needs to find this node from its web address, before anybody has logged in: the
/// node's `amana-peer:` ticket. It is public by nature (the node's key and where to reach it) and
/// opens nothing: the node still refuses every request from a device it does not know.
pub(crate) async fn well_known(
    State(app): State<Shared>,
) -> Result<Json<serde_json::Value>, axum::http::StatusCode> {
    let admin = app.admin.clone();
    let info = tokio::task::spawn_blocking(move || admin.net_info())
        .await
        .map_err(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR)?;
    match info {
        Ok(info) => Ok(Json(serde_json::json!({ "ticket": info.ticket }))),
        Err(_) => Err(axum::http::StatusCode::SERVICE_UNAVAILABLE),
    }
}

pub(crate) async fn session_info(ctx: Ctx) -> Json<SessionInfo> {
    Json(SessionInfo {
        admin: ctx.is_admin(),
        account: ctx.account,
        csrf: ctx.csrf,
    })
}

#[derive(Deserialize)]
pub(crate) struct LoginBody {
    account: String,
    passphrase: String,
}

pub(crate) fn secure_cookie(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

pub(crate) async fn login(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    if !origin_is_ours(&headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "request from another origin",
        ));
    }
    let account = body.account.trim().to_lowercase();
    let keys = [
        format!("account:{account}"),
        format!("addr:{}", client_ip(&headers, peer)),
    ];
    for key in &keys {
        app.throttle(key)?;
    }
    let admin = app.admin.clone();
    let name = account.clone();
    let result = on_thread(move || admin.login(&name, &body.passphrase)).await?;
    if let Err(error) = result {
        if matches!(error, NodeError::WrongPassphrase) {
            for key in &keys {
                app.failed(key);
            }
        }
        return Err(error.into());
    }
    let (token, csrf) = app.open_session(&account);
    let mut cookie = format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/");
    if secure_cookie(&headers) {
        cookie.push_str("; Secure");
    }
    let info = SessionInfo {
        admin: account == ADMIN_ACCOUNT,
        account,
        csrf,
    };
    Ok(([(header::SET_COOKIE, cookie)], Json(info)).into_response())
}

pub(crate) async fn logout(
    State(app): State<Shared>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !origin_is_ours(&headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "request from another origin",
        ));
    }
    if let Some(token) = cookie_of(&headers) {
        app.sessions.locked().remove(&token);
    }
    let expired = format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    Ok(([(header::SET_COOKIE, expired)], Json(json!({}))).into_response())
}

#[derive(Deserialize)]
pub(crate) struct RegisterBody {
    code: String,
    passphrase: String,
    /// The key of a first device, if the person has one: without it they sign in here and
    /// connect devices afterwards (Devices, Connect a phone).
    #[serde(default)]
    device_key: String,
    #[serde(default)]
    label: String,
}

/// First contact of a new person: the single-use code the administrator gave them, the
/// passphrase they choose, and, optionally, the key of their first device.
pub(crate) async fn register(
    State(app): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<RegisterBody>,
) -> ApiResult<EnrollInfo> {
    if !origin_is_ours(&headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "request from another origin",
        ));
    }
    // Guessing a code is limited per address: the key sent in the request is the guesser's to
    // choose, and a limit shared by everybody would let one visitor stop everyone from enrolling.
    let key = format!("register:{}", client_ip(&headers, peer));
    app.throttle(&key)?;
    let admin = app.admin.clone();
    let label = body.label.trim().to_string();
    let info = on_thread(move || {
        let device = Some(body.device_key.trim()).filter(|k| !k.is_empty());
        let info = admin.account_enroll(device, &body.code, &body.passphrase)?;
        // The enrollment authorized the key under the account's name: give it its label.
        if let (Some(device), false) = (device, label.is_empty()) {
            if let Some(node) = admin.account_node(&info.account) {
                node.remote_authorize(device, &label)?;
            }
        }
        Ok::<_, NodeError>(info)
    })
    .await?;
    let info = info.inspect_err(|_| app.failed(&key))?;
    Ok(Json(info))
}
