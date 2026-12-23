//! Per-user subdomains: `https://<label>.<base host>/` serves one user's
//! public galleries, as an alternative address for `/@<username>/...` on
//! the apex site.
//!
//! - [`HostConfig`] knows the base host (from `ASTRA_PUBLIC_URL`) and sorts
//!   a `Host` header into apex / user subdomain / neither. With no usable
//!   base host everything is the apex and the feature is inert.
//! - [`rewrite`] is the middleware in front of the whole router (see
//!   [`super::router_with_web`]). On a user host it maps `/slug/...` onto
//!   the existing `/@username/slug/...` handlers and refuses everything
//!   that is not the public gallery surface.
//! - `users.subdomain_enabled` is the per-user opt-in
//!   (`PUT /api/me/subdomain`); `users.subdomain_label` is an optional
//!   operator-set label that replaces the username in the hostname.
//!
//! # A user host is public only
//!
//! Sessions live on the apex: the session cookie is host-only and the SPA,
//! sign-in and `/api` are not served on user hosts. The middleware also
//! strips `Cookie` and `Authorization` from user-host requests, so no
//! handler ever sees a viewer identity there and `circle:` galleries 404 by
//! the ordinary ACL. Path URLs on the apex keep working unchanged.
//!
//! # Label and username can differ
//!
//! With a custom label the hostname label (`deepfield`) is not the username
//! (`erewhon`). Requests are always rewritten to the *username*; the label
//! is only ever used to build a host name.

use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use diesel::prelude::*;
use serde::Deserialize;

use super::auth::AuthedUser;
use super::DaemonState;
use crate::db::schema::users;
use crate::db::tenancy;

/// First path segments a user host does not map into the user's gallery
/// namespace: they pass through or go to the apex (see [`rewrite`]). A
/// collection whose slug is one of these cannot be reached host-style, so
/// links to it must use the apex path URL.
pub const USER_HOST_RESERVED_SEGMENTS: &[&str] = &[
    "healthz",
    "blob",
    ".well-known",
    "api",
    "app",
    "auth",
    "xrpc",
    "at",
];

/// What a `Host` header names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKind {
    /// The main site, or any host that is not a subdomain of the base host
    /// (loopback, health checks), or a reserved label such as `staging`.
    Apex,
    /// `<label>.<base host>` with a label a user could hold. Whether a user
    /// does, and has opted in, is [`enabled_subdomain_user`]'s question.
    User(String),
    /// A subdomain of the base host that can never be a user's.
    Unknown,
}

/// Request extension set by [`rewrite`] on a user-subdomain request.
/// `label` is the hostname label that was requested; `username` is the
/// account it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserHost {
    pub label: String,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Base {
    scheme: String,
    host: String,
    /// `:port` suffix of the public URL, kept for generated origins.
    port: Option<String>,
}

/// The base host user subdomains hang off, parsed from the public URL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostConfig {
    base: Option<Base>,
}

impl HostConfig {
    /// Parse scheme, host and port out of a public URL. `None`, a URL
    /// without a scheme, or an IP-literal host (the unconfigured default is
    /// the bind address) gives an inert config.
    pub fn new(public_url: Option<&str>) -> Self {
        Self {
            base: public_url.and_then(parse_base),
        }
    }

    /// From `ASTRA_PUBLIC_URL`.
    pub fn from_env() -> Self {
        Self::new(
            std::env::var(crate::share::records::PUBLIC_URL_ENV)
                .ok()
                .as_deref(),
        )
    }

    /// True when user subdomains can exist at all.
    pub fn is_configured(&self) -> bool {
        self.base.is_some()
    }

    /// Sort a `Host` header value. No database access.
    pub fn classify(&self, host_header: Option<&str>) -> HostKind {
        let (Some(base), Some(host)) = (&self.base, host_header) else {
            return HostKind::Apex;
        };
        let host = normalize_host(host);
        if host == base.host {
            return HostKind::Apex;
        }
        let Some(label) = host
            .strip_suffix(base.host.as_str())
            .and_then(|rest| rest.strip_suffix('.'))
        else {
            // Not under the base host at all: loopback, another name.
            return HostKind::Apex;
        };
        if label.contains('.') {
            return HostKind::Unknown;
        }
        if tenancy::is_reserved_username(label) {
            return HostKind::Apex;
        }
        match tenancy::subdomain_label(label) {
            Some(label) => HostKind::User(label.to_string()),
            None => HostKind::Unknown,
        }
    }

    /// `erewhon.astra.gallery` (with the public URL's port, if any).
    pub fn user_host(&self, label: &str) -> Option<String> {
        let base = self.base.as_ref()?;
        Some(format!(
            "{label}.{}{}",
            base.host,
            base.port.as_deref().unwrap_or("")
        ))
    }

    /// `https://erewhon.astra.gallery`.
    pub fn user_origin(&self, label: &str) -> Option<String> {
        let base = self.base.as_ref()?;
        Some(format!("{}://{}", base.scheme, self.user_host(label)?))
    }

    /// `https://astra.gallery`.
    pub fn apex_origin(&self) -> Option<String> {
        let base = self.base.as_ref()?;
        Some(format!(
            "{}://{}{}",
            base.scheme,
            base.host,
            base.port.as_deref().unwrap_or("")
        ))
    }
}

fn parse_base(public_url: &str) -> Option<Base> {
    let (scheme, rest) = public_url.trim().split_once("://")?;
    if scheme.is_empty() {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    if authority.starts_with('[') {
        return None; // IPv6 literal
    }
    let (host, port) = split_port(authority);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.parse::<IpAddr>().is_ok() {
        return None;
    }
    Some(Base {
        scheme: scheme.to_ascii_lowercase(),
        host,
        port: port.map(|p| format!(":{p}")),
    })
}

/// `host:port` → (`host`, `Some(port)`); anything else is all host.
fn split_port(authority: &str) -> (&str, Option<&str>) {
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (host, Some(port))
        }
        _ => (authority, None),
    }
}

/// Lowercase, without port or trailing dot.
fn normalize_host(host: &str) -> String {
    let (host, _) = split_port(host.trim());
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// The hostname label a user is served on: the custom label when one is
/// set, otherwise the username if it can be a label. A user has at most
/// one, so a custom label replaces the username-based host. A user without
/// a username has none.
pub fn effective_label(username: Option<&str>, custom: Option<&str>) -> Option<String> {
    // The pages live under `/@username`: no username, nothing to serve.
    let username = username?;
    match custom.filter(|c| !c.is_empty()) {
        Some(custom) => Some(custom.to_string()),
        None => tenancy::subdomain_label(username).map(str::to_string),
    }
}

/// Blocking: `(user_id, username)` of the user served on `label`, if that
/// user has opted in. `None` for an unknown label, a user who has not
/// opted in, and a user whose username is not the label they are served on
/// (they hold a custom one).
pub fn enabled_subdomain_user(
    conn: &mut SqliteConnection,
    label: &str,
) -> Result<Option<(String, String)>, String> {
    let rows: Vec<(String, Option<String>, Option<String>)> = users::table
        .filter(users::subdomain_enabled.eq(true))
        .filter(
            users::subdomain_label.eq(label).or(users::subdomain_label
                .is_null()
                .and(users::username.eq(label))),
        )
        .select((users::id, users::username, users::subdomain_label))
        .load(conn)
        .map_err(|e| e.to_string())?;
    // A custom label outranks a username match; the two cannot coexist once
    // labels are only set through `tenancy::set_subdomain_label`, but the
    // answer must be deterministic either way.
    let hit = rows
        .iter()
        .find(|(_, _, custom)| custom.is_some())
        .or_else(|| rows.first());
    Ok(hit.and_then(|(id, username, custom)| {
        let username = username.clone()?;
        (effective_label(Some(&username), custom.as_deref()).as_deref() == Some(label))
            .then(|| (id.clone(), username))
    }))
}

/// Blocking: the label `user_id` is served on, when they have opted in.
/// This is the address to hand out for that user's galleries.
pub fn advertised_subdomain(
    conn: &mut SqliteConnection,
    user_id: &str,
) -> Result<Option<String>, String> {
    let row: Option<(Option<String>, bool, Option<String>)> = users::table
        .find(user_id)
        .select((
            users::username,
            users::subdomain_enabled,
            users::subdomain_label,
        ))
        .first(conn)
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(row.and_then(|(username, enabled, custom)| {
        enabled
            .then(|| effective_label(username.as_deref(), custom.as_deref()))
            .flatten()
    }))
}

// ---------------------------------------------------------------------------
// Link spelling: path-style on the apex, host-style on a user host
// ---------------------------------------------------------------------------

/// How a page spells links into one user's galleries. The same handlers
/// serve `/@user/slug` on the apex and `/slug` on that user's host; the
/// links they emit have to match the host the page was served on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlStyle {
    /// `/@user/slug`: the apex.
    Path,
    /// `/slug`: the user's own host.
    Host,
}

impl UrlStyle {
    /// Host-style exactly when [`rewrite`] marked the request as made to a
    /// user host.
    pub fn from_ext(ext: Option<&UserHost>) -> Self {
        match ext {
            Some(_) => Self::Host,
            None => Self::Path,
        }
    }
}

/// Site-relative URL of a user's profile: `/@user` or `/`.
pub fn profile_path(style: &UrlStyle, username: &str) -> String {
    match style {
        UrlStyle::Path => format!("/@{username}"),
        UrlStyle::Host => "/".to_string(),
    }
}

/// Site-relative URL of a gallery, no trailing slash: `/@user/slug` or
/// `/slug`. Host-style is only right for a slug that
/// [`slug_is_host_addressable`]; [`HostConfig::gallery_href`] checks.
pub fn gallery_path(style: &UrlStyle, username: &str, slug: &str) -> String {
    match style {
        UrlStyle::Path => format!("/@{username}/{slug}"),
        UrlStyle::Host => format!("/{slug}"),
    }
}

/// Whether `/slug` on a user host reaches the gallery `slug`. False for
/// the first segments a user host keeps for itself (see
/// [`USER_HOST_RESERVED_SEGMENTS`]) and for anything [`rewrite`] would read
/// as a path-style URL.
pub fn slug_is_host_addressable(slug: &str) -> bool {
    !slug.is_empty() && !slug.starts_with('@') && !USER_HOST_RESERVED_SEGMENTS.contains(&slug)
}

impl HostConfig {
    /// The `href` for a gallery on a page served in `style`: site-relative,
    /// except that a gallery a user host cannot address is linked at its
    /// path URL on the apex.
    pub fn gallery_href(&self, style: &UrlStyle, username: &str, slug: &str) -> String {
        if *style == UrlStyle::Host && !slug_is_host_addressable(slug) {
            return format!(
                "{}{}",
                self.apex_origin().unwrap_or_default(),
                gallery_path(&UrlStyle::Path, username, slug)
            );
        }
        gallery_path(style, username, slug)
    }

    /// Prefix for a link to an apex-only route (`/at`, `/app`): empty on
    /// the apex, the apex origin on a user host.
    pub fn apex_prefix(&self, style: &UrlStyle) -> String {
        match style {
            UrlStyle::Path => String::new(),
            UrlStyle::Host => self.apex_origin().unwrap_or_default(),
        }
    }

    /// `https://<label>.<base>/<slug>`: a gallery's URL on its owner's
    /// host. `None` when the slug cannot be addressed there or there is no
    /// base host.
    pub fn subdomain_gallery_url(&self, label: &str, slug: &str) -> Option<String> {
        if !slug_is_host_addressable(slug) {
            return None;
        }
        Some(format!("{}/{slug}", self.user_origin(label)?))
    }
}

// ---------------------------------------------------------------------------
// Operator command: custom label (`astra_daemon --set-subdomain`)
// ---------------------------------------------------------------------------

/// Where a user's galleries are served after a label change: what
/// `--set-subdomain` / `--clear-subdomain` print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelReport {
    pub username: String,
    /// The label the user is served on once enabled. `None` when they hold
    /// no custom label and their username cannot be a hostname label.
    pub label: Option<String>,
    /// True when `label` is a custom label rather than the username.
    pub custom: bool,
    /// Whether the user has switched their subdomain on.
    pub enabled: bool,
    /// `https://<label>.<base>`; `None` without a label or a public URL.
    pub address: Option<String>,
    /// The database that was changed.
    pub database: std::path::PathBuf,
}

/// Set (`Some`) or clear (`None`) the custom subdomain label of `username`
/// in the database at `database`, then report where they are served.
/// The rules are [`tenancy::set_subdomain_label`]'s.
///
/// The database must already exist: a fresh one is seeded with the desktop
/// app's local user, so creating it here could make a mistyped data dir
/// look like a success.
pub fn set_label_at(
    database: &std::path::Path,
    cfg: &HostConfig,
    username: &str,
    label: Option<&str>,
) -> Result<LabelReport, String> {
    if !database.is_file() {
        return Err(format!(
            "no database at {} (pass --data-dir or set ASTRA_DATA_DIR)",
            database.display()
        ));
    }
    let db =
        crate::db::init_database(&database.to_path_buf()).map_err(|e| format!("DB init: {e}"))?;
    let mut conn = db.get().map_err(|e| e.to_string())?;
    tenancy::set_subdomain_label(&mut conn, username, label)?;

    let (enabled, custom): (bool, Option<String>) = users::table
        .filter(users::username.eq(username))
        .select((users::subdomain_enabled, users::subdomain_label))
        .first(&mut conn)
        .map_err(|e| e.to_string())?;
    let label = effective_label(Some(username), custom.as_deref());
    Ok(LabelReport {
        username: username.to_string(),
        address: label.as_deref().and_then(|l| cfg.user_origin(l)),
        label,
        custom: custom.is_some(),
        enabled,
        database: database.to_path_buf(),
    })
}

/// [`set_label_at`] for the daemon binary: the data dir resolves the way
/// the server's does and the base host comes from `ASTRA_PUBLIC_URL`.
/// Safe to run while the daemon is serving (the label is read per request).
pub fn set_label_standalone(
    data_dir: Option<std::path::PathBuf>,
    username: &str,
    label: Option<&str>,
) -> Result<LabelReport, String> {
    let config = super::DaemonConfig::resolve(data_dir, None)?;
    set_label_at(
        &config.data_dir.join("astra.db"),
        &HostConfig::from_env(),
        username,
        label,
    )
}

// ---------------------------------------------------------------------------
// PUT /api/me/subdomain
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct SubdomainBody {
    pub enabled: bool,
}

enum SetSubdomainError {
    /// Enabling is not possible; the message says why.
    Unavailable(&'static str),
    Db(String),
}

/// Blocking: flip `users.subdomain_enabled`. Never touches the custom
/// label, so switching off and on again keeps it.
fn set_enabled(
    conn: &mut SqliteConnection,
    cfg: &HostConfig,
    user_id: &str,
    enabled: bool,
) -> Result<(), SetSubdomainError> {
    let db = |e: diesel::result::Error| SetSubdomainError::Db(e.to_string());
    if enabled {
        if !cfg.is_configured() {
            return Err(SetSubdomainError::Unavailable(
                "this service has no public URL configured",
            ));
        }
        let (username, custom): (Option<String>, Option<String>) = users::table
            .find(user_id)
            .select((users::username, users::subdomain_label))
            .first(conn)
            .map_err(db)?;
        let Some(label) = effective_label(username.as_deref(), custom.as_deref()) else {
            return Err(SetSubdomainError::Unavailable(if username.is_none() {
                "this account has no username"
            } else {
                "this username cannot be used as a web address"
            }));
        };
        // Someone else's custom label already answers on this name.
        let taken: i64 = users::table
            .filter(users::id.ne(user_id))
            .filter(users::subdomain_label.eq(&label))
            .count()
            .get_result(conn)
            .map_err(db)?;
        if taken > 0 {
            return Err(SetSubdomainError::Unavailable(
                "this web address is already in use",
            ));
        }
    }
    diesel::update(users::table.find(user_id))
        .set((
            users::subdomain_enabled.eq(enabled),
            users::updated_at.eq(chrono::Utc::now().naive_utc()),
        ))
        .execute(conn)
        .map_err(db)?;
    Ok(())
}

/// `PUT /api/me/subdomain {"enabled": bool}` → the updated `/api/me`
/// payload. 409 when enabling is not possible (no username, a username
/// that cannot be a hostname label, no public URL). Disabling always
/// succeeds.
pub async fn set_subdomain(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Json(body): Json<SubdomainBody>,
) -> Response {
    let db = state.db.clone();
    let cfg = state.host();
    let result = tokio::task::spawn_blocking(move || {
        let mut conn = db.get().map_err(|e| SetSubdomainError::Db(e.to_string()))?;
        set_enabled(&mut conn, &cfg, &user.user_id, body.enabled)?;
        drop(conn);
        super::fetch_me(&db, &cfg, &user).map_err(SetSubdomainError::Db)
    })
    .await;
    match result {
        Ok(Ok(me)) => Json(me).into_response(),
        Ok(Err(SetSubdomainError::Unavailable(message))) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "subdomain unavailable",
                "message": message,
            })),
        )
            .into_response(),
        Ok(Err(SetSubdomainError::Db(e))) => super::api::internal("set_subdomain", e),
        Err(e) => super::api::internal("set_subdomain task", e.to_string()),
    }
}

// ---------------------------------------------------------------------------
// The rewrite middleware
// ---------------------------------------------------------------------------

/// Same body as the gallery handlers' 404, so a host that is not served
/// looks exactly like a gallery that does not exist.
fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

fn redirect(status: StatusCode, location: String) -> Response {
    match header::HeaderValue::from_str(&location) {
        Ok(value) => (status, [(header::LOCATION, value)]).into_response(),
        Err(_) => not_found(),
    }
}

/// What to do with a request that arrived on an enabled user host.
#[derive(Debug, PartialEq, Eq)]
enum UserHostAction {
    /// Serve as is: a path that means the same on every host.
    PassThrough,
    /// Serve this path (query not included) from the router instead.
    Rewrite(String),
    /// 308 to this site-relative path on the same host.
    RedirectSelf(String),
    /// 307 to the same path on the apex.
    RedirectApex,
    NotFound,
}

/// The routing table of a user host. Pure: `path` is the request path,
/// `username` the account the host belongs to.
fn user_host_action(method: &Method, path: &str, username: &str) -> UserHostAction {
    let safe = method == Method::GET || method == Method::HEAD;
    let Some(rest) = path.strip_prefix('/') else {
        return UserHostAction::NotFound;
    };
    if rest.is_empty() {
        return UserHostAction::Rewrite(format!("/@{username}"));
    }
    let first = rest.split('/').next().unwrap_or("");
    match first {
        // The same bytes on every host: signed records reference blobs by
        // relative path, and well-known documents are per-host by nature.
        "healthz" | "blob" | ".well-known" => UserHostAction::PassThrough,
        // The one public API read the gallery pages make themselves.
        "api" if safe && path.starts_with("/api/social/counts/") => UserHostAction::PassThrough,
        // Everything else under these lives on the apex only.
        "api" | "app" | "auth" | "xrpc" | "at" => {
            if safe {
                UserHostAction::RedirectApex
            } else {
                UserHostAction::NotFound
            }
        }
        _ => match first.strip_prefix('@') {
            // The owner's path-style URL on their own host: drop the
            // prefix. One leading slash only, so the target can never be a
            // protocol-relative URL.
            Some(handle) if handle == username => {
                if safe {
                    let tail = rest[first.len()..].trim_start_matches('/');
                    UserHostAction::RedirectSelf(format!("/{tail}"))
                } else {
                    UserHostAction::NotFound
                }
            }
            // Someone else's gallery: that is the apex's to serve.
            Some(_) => {
                if safe {
                    UserHostAction::RedirectApex
                } else {
                    UserHostAction::NotFound
                }
            }
            None => UserHostAction::Rewrite(format!("/@{username}/{rest}")),
        },
    }
}

/// `path` plus the request's query string, as a URI for the router.
fn with_path(uri: &Uri, path: &str) -> Option<Uri> {
    let path_and_query = match uri.query() {
        Some(query) => format!("{path}?{query}"),
        None => path.to_string(),
    };
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(path_and_query.parse().ok()?);
    Uri::from_parts(parts).ok()
}

/// The host a request was made to: the `Host` header, else the request
/// target's authority (HTTP/2).
fn request_host(req: &Request) -> Option<String> {
    req.headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.as_str().to_string()))
}

/// Host-aware front door. Apex requests pass through untouched. A user
/// host that nobody has enabled answers 404 to everything. On an enabled
/// user host the request loses its credentials and is routed by
/// [`user_host_action`].
///
/// This must wrap the router from the outside: `Router::layer` middleware
/// on the routes themselves runs after matching, too late to change the
/// path.
pub async fn rewrite(
    State(state): State<Arc<DaemonState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let cfg = state.host();
    let label = match cfg.classify(request_host(&req).as_deref()) {
        HostKind::Apex => return next.run(req).await,
        HostKind::Unknown => return not_found(),
        HostKind::User(label) => label,
    };

    let db = state.db.clone();
    let lookup = label.clone();
    let hit = tokio::task::spawn_blocking(move || {
        let mut conn = db.get().map_err(|e| e.to_string())?;
        enabled_subdomain_user(&mut conn, &lookup)
    })
    .await;
    let username = match hit {
        Ok(Ok(Some((_, username)))) => username,
        Ok(Ok(None)) => return not_found(),
        Ok(Err(e)) => return super::api::internal("user host lookup", e),
        Err(e) => return super::api::internal("user host lookup task", e.to_string()),
    };

    // Public only: no viewer identity reaches a handler from a user host.
    req.headers_mut().remove(header::COOKIE);
    req.headers_mut().remove(header::AUTHORIZATION);

    match user_host_action(req.method(), req.uri().path(), &username) {
        UserHostAction::PassThrough => {}
        UserHostAction::Rewrite(path) => match with_path(req.uri(), &path) {
            Some(uri) => *req.uri_mut() = uri,
            None => return not_found(),
        },
        UserHostAction::RedirectSelf(path) => {
            let location = match req.uri().query() {
                Some(query) => format!("{path}?{query}"),
                None => path,
            };
            return redirect(StatusCode::PERMANENT_REDIRECT, location);
        }
        UserHostAction::RedirectApex => {
            let Some(apex) = cfg.apex_origin() else {
                return not_found();
            };
            let target = req
                .uri()
                .path_and_query()
                .map(|pq| pq.as_str())
                .unwrap_or("/");
            return redirect(StatusCode::TEMPORARY_REDIRECT, format!("{apex}{target}"));
        }
        UserHostAction::NotFound => return not_found(),
    }

    req.extensions_mut().insert(UserHost { label, username });
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{insert_user, test_pool};

    fn cfg() -> HostConfig {
        HostConfig::new(Some("https://astra.gallery/"))
    }

    fn user(label: &str) -> HostKind {
        HostKind::User(label.to_string())
    }

    #[test]
    fn config_parses_the_public_url() {
        let c = cfg();
        assert!(c.is_configured());
        assert_eq!(c.apex_origin().as_deref(), Some("https://astra.gallery"));
        assert_eq!(
            c.user_origin("erewhon").as_deref(),
            Some("https://erewhon.astra.gallery")
        );
        assert_eq!(
            c.user_host("erewhon").as_deref(),
            Some("erewhon.astra.gallery")
        );

        // Port and path: the port survives into generated origins.
        let dev = HostConfig::new(Some("http://Astra.Localhost:27872/x?y"));
        assert_eq!(
            dev.user_origin("al").as_deref(),
            Some("http://al.astra.localhost:27872")
        );
        assert_eq!(
            dev.apex_origin().as_deref(),
            Some("http://astra.localhost:27872")
        );

        // Inert: unset, the bind-address default, IPv6, no scheme, empty.
        for inert in [
            None,
            Some("http://127.0.0.1:27872"),
            Some("http://[::1]:27872"),
            Some("astra.gallery"),
            Some(""),
            Some("https://"),
        ] {
            let c = HostConfig::new(inert);
            assert!(!c.is_configured(), "{inert:?}");
            assert_eq!(c.user_origin("erewhon"), None);
            assert_eq!(c.apex_origin(), None);
            assert_eq!(
                c.classify(Some("erewhon.astra.gallery")),
                HostKind::Apex,
                "{inert:?}"
            );
        }
    }

    #[test]
    fn classify_sorts_hosts() {
        let c = cfg();
        // The apex in its spellings, and a missing header.
        for apex in [
            "astra.gallery",
            "ASTRA.GALLERY",
            "astra.gallery:443",
            "astra.gallery.",
        ] {
            assert_eq!(c.classify(Some(apex)), HostKind::Apex, "{apex}");
        }
        assert_eq!(c.classify(None), HostKind::Apex);
        // Not under the base host at all: health checks, local dev, and a
        // name that merely ends with the same letters.
        for other in [
            "127.0.0.1:27872",
            "localhost",
            "example.com",
            "notastra.gallery",
        ] {
            assert_eq!(c.classify(Some(other)), HostKind::Apex, "{other}");
        }
        // Reserved labels are aliases of the apex.
        assert_eq!(c.classify(Some("staging.astra.gallery")), HostKind::Apex);
        assert_eq!(c.classify(Some("www.astra.gallery")), HostKind::Apex);
        // A user label, normalized.
        assert_eq!(c.classify(Some("erewhon.astra.gallery")), user("erewhon"));
        assert_eq!(
            c.classify(Some("Erewhon.Astra.Gallery:443")),
            user("erewhon")
        );
        assert_eq!(c.classify(Some("erewhon.astra.gallery.")), user("erewhon"));
        assert_eq!(
            c.classify(Some("star-gazer-9.astra.gallery")),
            user("star-gazer-9")
        );
        // Under the base host but never a user's.
        for unknown in [
            "a.b.astra.gallery",
            "star_gazer.astra.gallery",
            "x.astra.gallery",
            "trailing-.astra.gallery",
            ".astra.gallery",
        ] {
            assert_eq!(c.classify(Some(unknown)), HostKind::Unknown, "{unknown}");
        }
    }

    #[test]
    fn user_host_routing_table() {
        use UserHostAction::*;
        let get = |path: &str| user_host_action(&Method::GET, path, "aliceh");
        let post = |path: &str| user_host_action(&Method::POST, path, "aliceh");
        let rewrite = |p: &str| Rewrite(p.to_string());

        assert_eq!(get("/"), rewrite("/@aliceh"));
        assert_eq!(get("/andromeda"), rewrite("/@aliceh/andromeda"));
        assert_eq!(get("/andromeda/"), rewrite("/@aliceh/andromeda/"));
        assert_eq!(
            get("/andromeda/images/a.jpg"),
            rewrite("/@aliceh/andromeda/images/a.jpg")
        );
        assert_eq!(
            user_host_action(&Method::HEAD, "/andromeda", "aliceh"),
            rewrite("/@aliceh/andromeda")
        );

        for pass in [
            "/healthz",
            "/blob/abc",
            "/blob/abc/preview",
            "/.well-known/atproto-did",
            "/api/social/counts/user/u1",
        ] {
            assert_eq!(get(pass), PassThrough, "{pass}");
        }

        for apex in [
            "/api/me",
            "/api/social/follow",
            "/api",
            "/app",
            "/app/assets/x.js",
            "/auth/magic/tok",
            "/xrpc/com.atproto.repo.getRecord",
            "/at/did:plc:x/c/r",
            "/@bob",
            "/@bob/gallery",
        ] {
            assert_eq!(get(apex), RedirectApex, "{apex}");
            assert_eq!(post(apex), NotFound, "{apex}");
        }
        // The public counts read is GET only.
        assert_eq!(post("/api/social/counts/user/u1"), NotFound);

        // Own path-style URL: prefix dropped, never protocol-relative.
        assert_eq!(get("/@aliceh"), RedirectSelf("/".to_string()));
        assert_eq!(get("/@aliceh/"), RedirectSelf("/".to_string()));
        assert_eq!(
            get("/@aliceh/andromeda/"),
            RedirectSelf("/andromeda/".to_string())
        );
        assert_eq!(
            get("/@aliceh//evil.example"),
            RedirectSelf("/evil.example".to_string())
        );
        assert_eq!(post("/@aliceh/andromeda"), NotFound);

        // Lookalikes of the reserved segments are ordinary slugs, and can
        // only ever land inside the user's own namespace.
        assert_eq!(get("/apis"), rewrite("/@aliceh/apis"));
        assert_eq!(get("//api/me"), rewrite("/@aliceh//api/me"));
        assert_eq!(get("/%61pi/me"), rewrite("/@aliceh/%61pi/me"));
        // Writes into the gallery namespace are rewritten too; the routes
        // there are GET-only and answer 405.
        assert_eq!(post("/andromeda"), rewrite("/@aliceh/andromeda"));
        assert_eq!(get("no-slash"), NotFound);
    }

    #[test]
    fn link_helpers_follow_the_style() {
        let user_host = UserHost {
            label: "deepsky".to_string(),
            username: "aliceh".to_string(),
        };
        assert_eq!(UrlStyle::from_ext(None), UrlStyle::Path);
        assert_eq!(UrlStyle::from_ext(Some(&user_host)), UrlStyle::Host);

        assert_eq!(profile_path(&UrlStyle::Path, "aliceh"), "/@aliceh");
        assert_eq!(profile_path(&UrlStyle::Host, "aliceh"), "/");
        assert_eq!(
            gallery_path(&UrlStyle::Path, "aliceh", "andromeda"),
            "/@aliceh/andromeda"
        );
        assert_eq!(
            gallery_path(&UrlStyle::Host, "aliceh", "andromeda"),
            "/andromeda"
        );

        let c = cfg();
        assert_eq!(
            c.gallery_href(&UrlStyle::Path, "aliceh", "andromeda"),
            "/@aliceh/andromeda"
        );
        assert_eq!(
            c.gallery_href(&UrlStyle::Host, "aliceh", "andromeda"),
            "/andromeda"
        );
        // A reserved slug: relative on the apex, absolute apex URL on a
        // user host.
        assert_eq!(
            c.gallery_href(&UrlStyle::Path, "aliceh", "blob"),
            "/@aliceh/blob"
        );
        assert_eq!(
            c.gallery_href(&UrlStyle::Host, "aliceh", "blob"),
            "https://astra.gallery/@aliceh/blob"
        );

        assert_eq!(c.apex_prefix(&UrlStyle::Path), "");
        assert_eq!(c.apex_prefix(&UrlStyle::Host), "https://astra.gallery");

        assert_eq!(
            c.subdomain_gallery_url("deepsky", "andromeda").as_deref(),
            Some("https://deepsky.astra.gallery/andromeda")
        );
        assert_eq!(c.subdomain_gallery_url("deepsky", "blob"), None);
        assert_eq!(
            HostConfig::new(None).subdomain_gallery_url("deepsky", "andromeda"),
            None
        );
    }

    /// `slug_is_host_addressable` and the routing table agree: a slug is
    /// addressable exactly when `/slug` is rewritten to the gallery.
    #[test]
    fn addressable_slugs_are_the_ones_the_host_rewrites() {
        let routed = |slug: &str| {
            user_host_action(&Method::GET, &format!("/{slug}"), "aliceh")
                == UserHostAction::Rewrite(format!("/@aliceh/{slug}"))
        };
        for slug in USER_HOST_RESERVED_SEGMENTS {
            assert!(!slug_is_host_addressable(slug), "{slug}");
            assert!(!routed(slug), "{slug}");
        }
        for slug in ["@bob", "@aliceh"] {
            assert!(!slug_is_host_addressable(slug), "{slug}");
            assert!(!routed(slug), "{slug}");
        }
        assert!(!slug_is_host_addressable(""));
        for slug in ["andromeda", "apis", "blobs", "at-night", "a", "m31"] {
            assert!(slug_is_host_addressable(slug), "{slug}");
            assert!(routed(slug), "{slug}");
        }
    }

    /// The web app keeps its own copy of the reserved segments
    /// (`src/lib/gallery-url.ts`) to build share links; it must list every
    /// one of ours.
    #[test]
    fn web_app_knows_every_reserved_segment() {
        let ts = include_str!("../../../src/lib/gallery-url.ts");
        let list = ts
            .split("const USER_HOST_RESERVED_SEGMENTS = [")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .expect("the list literal");
        for segment in USER_HOST_RESERVED_SEGMENTS {
            assert!(list.contains(&format!("\"{segment}\"")), "{segment}");
        }
        assert_eq!(
            list.matches('"').count(),
            2 * USER_HOST_RESERVED_SEGMENTS.len(),
            "no extra entries"
        );
    }

    #[test]
    fn rewritten_uri_keeps_the_query() {
        let uri: Uri = "/andromeda?x=1&y=2".parse().unwrap();
        assert_eq!(
            with_path(&uri, "/@aliceh/andromeda").unwrap().to_string(),
            "/@aliceh/andromeda?x=1&y=2"
        );
        let bare: Uri = "/".parse().unwrap();
        assert_eq!(
            with_path(&bare, "/@aliceh").unwrap().to_string(),
            "/@aliceh"
        );
    }

    fn set_user(
        conn: &mut SqliteConnection,
        id: &str,
        username: Option<&str>,
        enabled: bool,
        custom: Option<&str>,
    ) {
        diesel::update(users::table.find(id))
            .set((
                users::username.eq(username),
                users::subdomain_enabled.eq(enabled),
                users::subdomain_label.eq(custom),
            ))
            .execute(conn)
            .unwrap();
    }

    #[test]
    fn effective_label_prefers_the_custom_one() {
        assert_eq!(
            effective_label(Some("aliceh"), None).as_deref(),
            Some("aliceh")
        );
        assert_eq!(
            effective_label(Some("aliceh"), Some("deepsky")).as_deref(),
            Some("deepsky")
        );
        // A username that cannot be a label still gets a custom one.
        assert_eq!(effective_label(Some("star_gazer"), None), None);
        assert_eq!(
            effective_label(Some("star_gazer"), Some("deepsky")).as_deref(),
            Some("deepsky")
        );
        assert_eq!(effective_label(None, None), None);
        assert_eq!(effective_label(None, Some("deepsky")), None);
        assert_eq!(effective_label(Some("staging"), None), None);
    }

    #[test]
    fn lookup_by_label_honours_opt_in_and_custom_labels() {
        let pool = test_pool();
        insert_user(&pool, "u-a");
        insert_user(&pool, "u-b");
        let mut conn = pool.get().unwrap();
        let hit =
            |conn: &mut SqliteConnection, label: &str| enabled_subdomain_user(conn, label).unwrap();
        let alice = Some(("u-a".to_string(), "aliceh".to_string()));

        // Known user, not opted in.
        set_user(&mut conn, "u-a", Some("aliceh"), false, None);
        assert_eq!(hit(&mut conn, "aliceh"), None);
        assert_eq!(advertised_subdomain(&mut conn, "u-a").unwrap(), None);

        // Opted in: served on the username.
        set_user(&mut conn, "u-a", Some("aliceh"), true, None);
        assert_eq!(hit(&mut conn, "aliceh"), alice);
        assert_eq!(hit(&mut conn, "nobody"), None);
        assert_eq!(
            advertised_subdomain(&mut conn, "u-a").unwrap().as_deref(),
            Some("aliceh")
        );

        // Custom label: served there, and only there.
        set_user(&mut conn, "u-a", Some("aliceh"), true, Some("deepsky"));
        assert_eq!(hit(&mut conn, "deepsky"), alice);
        assert_eq!(hit(&mut conn, "aliceh"), None);
        assert_eq!(
            advertised_subdomain(&mut conn, "u-a").unwrap().as_deref(),
            Some("deepsky")
        );

        // Custom label, not opted in.
        set_user(&mut conn, "u-a", Some("aliceh"), false, Some("deepsky"));
        assert_eq!(hit(&mut conn, "deepsky"), None);
        assert_eq!(advertised_subdomain(&mut conn, "u-a").unwrap(), None);

        // A username that is not a valid label: nothing without a custom
        // label, served with one.
        set_user(&mut conn, "u-b", Some("star_gazer"), true, None);
        assert_eq!(hit(&mut conn, "star_gazer"), None);
        assert_eq!(advertised_subdomain(&mut conn, "u-b").unwrap(), None);
        set_user(&mut conn, "u-b", Some("star_gazer"), true, Some("stars"));
        assert_eq!(
            hit(&mut conn, "stars"),
            Some(("u-b".to_string(), "star_gazer".to_string()))
        );

        // No username at all: the pages live under /@username, so there
        // is nothing to serve even with a custom label.
        set_user(&mut conn, "u-b", None, true, Some("stars"));
        assert_eq!(hit(&mut conn, "stars"), None);

        // Unknown user id.
        assert_eq!(advertised_subdomain(&mut conn, "u-zzz").unwrap(), None);
    }

    #[test]
    fn a_custom_label_outranks_a_matching_username() {
        let pool = test_pool();
        insert_user(&pool, "u-a");
        insert_user(&pool, "u-b");
        let mut conn = pool.get().unwrap();
        set_user(&mut conn, "u-a", Some("aliceh"), true, Some("bobby"));
        set_user(&mut conn, "u-b", Some("bobby"), true, None);
        assert_eq!(
            enabled_subdomain_user(&mut conn, "bobby").unwrap(),
            Some(("u-a".to_string(), "aliceh".to_string()))
        );
    }

    /// A database file on disk, as the operator command sees it, holding
    /// `u-a` = `aliceh` and `u-b` = `bobh` (plus the seeded local user).
    fn db_on_disk(dir: &std::path::Path) -> std::path::PathBuf {
        let path = dir.join("astra.db");
        let pool = crate::db::init_database(&path).unwrap();
        insert_user(&pool, "u-a");
        insert_user(&pool, "u-b");
        let mut conn = pool.get().unwrap();
        set_user(&mut conn, "u-a", Some("aliceh"), false, None);
        set_user(&mut conn, "u-b", Some("bobh"), false, None);
        path
    }

    #[test]
    fn operator_sets_and_clears_a_custom_label() {
        let tmp = tempfile::tempdir().unwrap();
        let path = db_on_disk(tmp.path());
        let alice = Some(("u-a".to_string(), "aliceh".to_string()));

        // Set while the user has not opted in: stored, reported, not served.
        let report = set_label_at(&path, &cfg(), "aliceh", Some("deepsky")).unwrap();
        assert_eq!(
            report,
            LabelReport {
                username: "aliceh".to_string(),
                label: Some("deepsky".to_string()),
                custom: true,
                enabled: false,
                address: Some("https://deepsky.astra.gallery".to_string()),
                database: path.clone(),
            }
        );
        let pool = crate::db::init_database(&path).unwrap();
        let mut conn = pool.get().unwrap();
        assert_eq!(enabled_subdomain_user(&mut conn, "deepsky").unwrap(), None);

        // Once the user opts in they are served on the label, not the name.
        diesel::update(users::table.find("u-a"))
            .set(users::subdomain_enabled.eq(true))
            .execute(&mut conn)
            .unwrap();
        assert_eq!(enabled_subdomain_user(&mut conn, "deepsky").unwrap(), alice);
        assert_eq!(enabled_subdomain_user(&mut conn, "aliceh").unwrap(), None);

        // Clearing falls back to the username and keeps the opt-in.
        let report = set_label_at(&path, &cfg(), "aliceh", None).unwrap();
        assert_eq!(report.label.as_deref(), Some("aliceh"));
        assert!(!report.custom);
        assert!(report.enabled);
        assert_eq!(
            report.address.as_deref(),
            Some("https://aliceh.astra.gallery")
        );
        assert_eq!(enabled_subdomain_user(&mut conn, "aliceh").unwrap(), alice);
        assert_eq!(enabled_subdomain_user(&mut conn, "deepsky").unwrap(), None);

        // No public URL: the label is still set, the address is unknown.
        let report =
            set_label_at(&path, &HostConfig::new(None), "aliceh", Some("deepsky")).unwrap();
        assert_eq!(report.label.as_deref(), Some("deepsky"));
        assert_eq!(report.address, None);
    }

    #[test]
    fn operator_command_fails_without_changing_anything() {
        let tmp = tempfile::tempdir().unwrap();
        let path = db_on_disk(tmp.path());

        for (user, label, why) in [
            ("aliceh", "bobh", "another user's username"),
            ("aliceh", "staging", "reserved"),
            ("aliceh", "deep_sky", "invalid character"),
            ("nobody", "deepsky", "no user with username"),
        ] {
            let err = set_label_at(&path, &cfg(), user, Some(label)).unwrap_err();
            assert!(err.contains(why), "{user} {label}: {err}");
        }
        let pool = crate::db::init_database(&path).unwrap();
        let labels: Vec<Option<String>> = users::table
            .select(users::subdomain_label)
            .load(&mut pool.get().unwrap())
            .unwrap();
        assert!(labels.iter().all(Option::is_none), "{labels:?}");

        // A wrong data dir is an error, not a freshly created database.
        let missing = tmp.path().join("nope").join("astra.db");
        let err = set_label_at(&missing, &cfg(), "erewhon", Some("deepsky")).unwrap_err();
        assert!(err.contains("no database at"), "{err}");
        assert!(!missing.exists());
        assert!(!missing.parent().unwrap().exists());
    }
}

/// The middleware in front of the real router, driven with a `Host` header
/// against the gallery fixture (alice, `@aliceh`, public gallery
/// `andromeda-nights`) with public URL `https://astra.test`.
#[cfg(test)]
mod router_tests {
    use super::*;
    use crate::daemon::auth::mint_token;
    use crate::daemon::gallery::tests::{fixture, state_with_public_url, Fixture};
    use axum::body::{to_bytes, Body};
    use axum::http::HeaderMap;
    use tower::ServiceExt;

    const ALICE_HOST: &str = "aliceh.astra.test";

    struct Sent {
        status: StatusCode,
        headers: HeaderMap,
        body: Vec<u8>,
    }

    impl Sent {
        fn location(&self) -> &str {
            self.headers
                .get(header::LOCATION)
                .expect("Location")
                .to_str()
                .unwrap()
        }

        fn json(&self) -> serde_json::Value {
            serde_json::from_slice(&self.body).unwrap()
        }

        /// A live manifest without its per-request `updatedAt` stamp, so
        /// two fetches of the same gallery compare equal.
        fn manifest(&self) -> serde_json::Value {
            let mut manifest = self.json();
            assert!(manifest
                .as_object_mut()
                .unwrap()
                .remove("updatedAt")
                .is_some());
            manifest
        }
    }

    async fn send(
        router: &axum::Router,
        method: Method,
        host: Option<&str>,
        uri: &str,
        extra: &[(header::HeaderName, &str)],
        body: Option<&str>,
    ) -> Sent {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(host) = host {
            req = req.header(header::HOST, host);
        }
        for (name, value) in extra {
            req = req.header(name, *value);
        }
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        let resp = router
            .clone()
            .oneshot(
                req.body(body.map(|b| Body::from(b.to_string())).unwrap_or_default())
                    .unwrap(),
            )
            .await
            .unwrap();
        Sent {
            status: resp.status(),
            headers: resp.headers().clone(),
            body: to_bytes(resp.into_body(), 16 << 20).await.unwrap().to_vec(),
        }
    }

    async fn get(router: &axum::Router, host: Option<&str>, uri: &str) -> Sent {
        send(router, Method::GET, host, uri, &[], None).await
    }

    fn set_subdomain(f: &Fixture, enabled: bool, custom: Option<&str>) {
        diesel::update(users::table.find("alice"))
            .set((
                users::subdomain_enabled.eq(enabled),
                users::subdomain_label.eq(custom),
            ))
            .execute(&mut f.state.db.get().unwrap())
            .unwrap();
    }

    /// The fixture and a router whose state has a public URL.
    async fn hosted() -> (Fixture, axum::Router) {
        let f = fixture().await;
        let router = crate::daemon::router(state_with_public_url(&f, "https://astra.test/"));
        (f, router)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn apex_hosts_are_untouched() {
        let (f, router) = hosted().await;
        // Even with alice opted in, nothing changes on the apex.
        set_subdomain(&f, true, None);
        for host in [
            None,
            Some("astra.test"),
            Some("ASTRA.TEST:443"),
            Some("staging.astra.test"),
            Some("127.0.0.1:27872"),
            Some("example.com"),
        ] {
            let page = get(&router, host, "/@aliceh/andromeda-nights").await;
            assert_eq!(page.status, StatusCode::OK, "{host:?}");
            assert_eq!(
                get(&router, host, "/healthz").await.status,
                StatusCode::OK,
                "{host:?}"
            );
            // No credentials: the API's own 401, not a redirect or a 404.
            assert_eq!(
                get(&router, host, "/api/me").await.status,
                StatusCode::UNAUTHORIZED,
                "{host:?}"
            );
            // A host-style path means nothing here.
            assert_eq!(
                get(&router, host, "/andromeda-nights").await.status,
                StatusCode::NOT_FOUND,
                "{host:?}"
            );
        }
    }

    /// Without a public URL the feature is inert: a subdomain-looking Host
    /// is just another name for the same site.
    #[tokio::test(flavor = "multi_thread")]
    async fn inert_without_a_public_url() {
        let f = fixture().await;
        set_subdomain(&f, true, None);
        let router = crate::daemon::router(f.state.clone());
        let host = Some(ALICE_HOST);
        assert_eq!(
            get(&router, host, "/@aliceh/andromeda-nights").await.status,
            StatusCode::OK
        );
        assert_eq!(
            get(&router, host, "/andromeda-nights").await.status,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn user_host_serves_the_gallery_surface() {
        let (f, router) = hosted().await;
        set_subdomain(&f, true, None);
        let host = Some(ALICE_HOST);

        // Pages: same handler as the path-style URL on the apex.
        for path in ["/", "/andromeda-nights", "/andromeda-nights/"] {
            let on_host = get(&router, host, path).await;
            let apex_path = format!("/@aliceh{}", path.trim_end_matches('/'));
            let on_apex = get(&router, None, &apex_path).await;
            assert_eq!(on_host.status, StatusCode::OK, "{path}");
            assert_eq!(on_apex.status, StatusCode::OK, "{apex_path}");
            assert_eq!(
                on_host.headers.get(header::CONTENT_TYPE),
                on_apex.headers.get(header::CONTENT_TYPE),
                "{path}"
            );
        }
        assert!(String::from_utf8(get(&router, host, "/").await.body)
            .unwrap()
            .contains("andromeda-nights"));

        // The manifest is the same document as at the path-style URL.
        let on_host = get(&router, host, "/andromeda-nights/manifest.json").await;
        let on_apex = get(&router, None, "/@aliceh/andromeda-nights/manifest.json").await;
        assert_eq!(on_host.status, StatusCode::OK);
        assert_eq!(on_host.manifest(), on_apex.manifest());
        assert_eq!(on_host.manifest()["imageCount"], 1);

        // Assets: byte-identical to the path-style URL.
        for path in [
            format!("/andromeda-nights/images/{}.png", f.image.id),
            format!("/andromeda-nights/thumbs/{}.jpg", f.image.id),
        ] {
            let on_host = get(&router, host, &path).await;
            let on_apex = get(&router, None, &format!("/@aliceh{path}")).await;
            assert_eq!(on_host.status, StatusCode::OK, "{path}");
            assert!(!on_host.body.is_empty(), "{path}");
            assert_eq!(on_host.body, on_apex.body, "{path}");
        }

        // Routes that answer the same on both, whatever that answer is
        // (the fixture's publish is unsigned, so there is no bundle).
        for path in [
            "/andromeda-nights/bundle.json",
            "/drafts",
            "/secret",
            "/no-such-gallery",
        ] {
            let on_host = get(&router, host, path).await;
            let on_apex = get(&router, None, &format!("/@aliceh{path}")).await;
            assert_eq!(on_host.status, on_apex.status, "{path}");
        }
        assert_eq!(
            get(&router, host, "/no-such-gallery").await.status,
            StatusCode::NOT_FOUND
        );

        // The query string survives the rewrite.
        assert_eq!(
            get(&router, host, "/andromeda-nights?utm=x").await.status,
            StatusCode::OK
        );

        // Host-independent paths pass through.
        assert_eq!(get(&router, host, "/healthz").await.status, StatusCode::OK);
        for path in [
            format!("/blob/{}", f.blob_id),
            "/blob/not-a-blob".to_string(),
            "/api/social/counts/user/alice".to_string(),
            "/.well-known/kenning/binding/did:plc:nobody".to_string(),
        ] {
            let on_host = get(&router, host, &path).await;
            let on_apex = get(&router, None, &path).await;
            assert_eq!(on_host.status, on_apex.status, "{path}");
            assert_eq!(on_host.body, on_apex.body, "{path}");
        }
        assert_eq!(
            get(&router, host, "/api/social/counts/user/alice")
                .await
                .status,
            StatusCode::OK
        );

        // Case and port in the Host header do not matter.
        assert_eq!(
            get(&router, Some("AliceH.Astra.Test:443"), "/andromeda-nights")
                .await
                .status,
            StatusCode::OK
        );
    }

    /// The public directory links an opted-in owner's galleries on their
    /// host, and everyone else's by path.
    #[tokio::test(flavor = "multi_thread")]
    async fn recent_galleries_advertise_the_owners_host() {
        let (f, router) = hosted().await;
        let urls = |sent: Sent| -> Vec<String> {
            sent.json()
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g["url"].as_str().unwrap().to_string())
                .collect()
        };

        let before = get(&router, None, "/api/galleries/recent").await;
        assert_eq!(before.status, StatusCode::OK);
        assert_eq!(urls(before), ["/@aliceh/andromeda-nights"]);

        set_subdomain(&f, true, Some("deepsky"));
        let after = get(&router, None, "/api/galleries/recent").await;
        assert_eq!(after.json()[0]["username"], "aliceh");
        assert!(after.json()[0]["thumbUrl"]
            .as_str()
            .unwrap()
            .starts_with("/@aliceh/andromeda-nights/thumbs/"));
        assert_eq!(urls(after), ["https://deepsky.astra.test/andromeda-nights"]);
        // And that URL is the gallery.
        assert_eq!(
            get(&router, Some("deepsky.astra.test"), "/andromeda-nights")
                .await
                .status,
            StatusCode::OK
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hosts_nobody_enabled_answer_404_to_everything() {
        let (f, router) = hosted().await;
        let every_path = [
            "/".to_string(),
            "/andromeda-nights".to_string(),
            "/@aliceh/andromeda-nights".to_string(),
            "/healthz".to_string(),
            format!("/blob/{}", f.blob_id),
            "/api/me".to_string(),
            "/api/social/counts/user/alice".to_string(),
            "/app".to_string(),
        ];
        // alice exists but has not opted in; nobody is called `nobody`;
        // the last three can never be a user's.
        for host in [
            ALICE_HOST,
            "nobody.astra.test",
            "a.b.astra.test",
            "alice_h.astra.test",
            "x.astra.test",
        ] {
            for path in &every_path {
                let got = get(&router, Some(host), path).await;
                assert_eq!(got.status, StatusCode::NOT_FOUND, "{host}{path}");
                assert_eq!(got.body, b"not found", "{host}{path}");
            }
        }
        // Opting in is what changes it.
        set_subdomain(&f, true, None);
        assert_eq!(
            get(&router, Some(ALICE_HOST), "/").await.status,
            StatusCode::OK
        );
        assert_eq!(
            get(&router, Some("nobody.astra.test"), "/").await.status,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn user_host_sends_the_private_surface_to_the_apex() {
        let (f, router) = hosted().await;
        set_subdomain(&f, true, None);
        let host = Some(ALICE_HOST);

        for (path, location) in [
            ("/api/me", "https://astra.test/api/me"),
            ("/app", "https://astra.test/app"),
            (
                "/app/assets/x.js?v=1",
                "https://astra.test/app/assets/x.js?v=1",
            ),
            (
                "/auth/callback?code=c",
                "https://astra.test/auth/callback?code=c",
            ),
            (
                "/xrpc/com.atproto.repo.describeRepo?repo=aliceh",
                "https://astra.test/xrpc/com.atproto.repo.describeRepo?repo=aliceh",
            ),
            ("/at/aliceh/c/r", "https://astra.test/at/aliceh/c/r"),
            ("/@bobh/gallery", "https://astra.test/@bobh/gallery"),
        ] {
            let got = get(&router, host, path).await;
            assert_eq!(got.status, StatusCode::TEMPORARY_REDIRECT, "{path}");
            assert_eq!(got.location(), location, "{path}");
        }

        // Writes are not redirected: they do not exist here.
        for path in [
            "/api/social/follow",
            "/api/session",
            "/auth/magic/request",
            "/auth/logout",
            "/api/social/counts/user/alice",
            "/@aliceh/andromeda-nights",
        ] {
            let got = send(&router, Method::POST, host, path, &[], Some("{}")).await;
            assert_eq!(got.status, StatusCode::NOT_FOUND, "{path}");
        }

        // The owner's path-style URL on their own host loses its prefix.
        for (path, location) in [
            ("/@aliceh", "/"),
            ("/@aliceh/andromeda-nights", "/andromeda-nights"),
            ("/@aliceh/andromeda-nights/?x=1", "/andromeda-nights/?x=1"),
            ("/@aliceh//evil.example/", "/evil.example/"),
        ] {
            let got = get(&router, host, path).await;
            assert_eq!(got.status, StatusCode::PERMANENT_REDIRECT, "{path}");
            assert_eq!(got.location(), location, "{path}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn custom_label_replaces_the_username_host() {
        let (f, router) = hosted().await;
        set_subdomain(&f, true, Some("deepsky"));
        let custom = Some("deepsky.astra.test");

        assert_eq!(get(&router, custom, "/").await.status, StatusCode::OK);
        let on_host = get(&router, custom, "/andromeda-nights/manifest.json").await;
        let on_apex = get(&router, None, "/@aliceh/andromeda-nights/manifest.json").await;
        assert_eq!(on_host.status, StatusCode::OK);
        assert_eq!(on_host.manifest(), on_apex.manifest());

        // The path-style prefix is the username, not the label.
        let got = get(&router, custom, "/@aliceh/andromeda-nights").await;
        assert_eq!(got.status, StatusCode::PERMANENT_REDIRECT);
        assert_eq!(got.location(), "/andromeda-nights");
        let got = get(&router, custom, "/@deepsky/andromeda-nights").await;
        assert_eq!(got.status, StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            got.location(),
            "https://astra.test/@deepsky/andromeda-nights"
        );

        // The username host is no longer served.
        let got = get(&router, Some(ALICE_HOST), "/andromeda-nights").await;
        assert_eq!(got.status, StatusCode::NOT_FOUND);
        // And the apex path URL is unaffected.
        assert_eq!(
            get(&router, None, "/@aliceh/andromeda-nights").await.status,
            StatusCode::OK
        );
    }

    /// What the handlers behind the middleware actually receive.
    #[tokio::test(flavor = "multi_thread")]
    async fn credentials_are_stripped_and_the_user_host_is_recorded() {
        let f = fixture().await;
        set_subdomain(&f, true, Some("deepsky"));
        let state = state_with_public_url(&f, "https://astra.test/");
        let echo = axum::Router::new()
            .fallback(|req: Request| async move {
                Json(serde_json::json!({
                    "uri": req.uri().to_string(),
                    "cookie": req.headers().contains_key(header::COOKIE),
                    "authorization": req.headers().contains_key(header::AUTHORIZATION),
                    "label": req.extensions().get::<UserHost>().map(|u| u.label.clone()),
                    "username": req.extensions().get::<UserHost>().map(|u| u.username.clone()),
                }))
            })
            .layer(axum::middleware::from_fn_with_state(state, rewrite));
        let creds = [
            (header::COOKIE, "astra_session=abc"),
            (header::AUTHORIZATION, "Bearer astra_abc"),
        ];

        let apex = send(
            &echo,
            Method::GET,
            Some("astra.test"),
            "/x?y=1",
            &creds,
            None,
        )
        .await;
        assert_eq!(
            apex.json(),
            serde_json::json!({
                "uri": "/x?y=1", "cookie": true, "authorization": true,
                "label": null, "username": null,
            })
        );

        let host = Some("deepsky.astra.test");
        let page = send(&echo, Method::GET, host, "/x?y=1", &creds, None).await;
        assert_eq!(
            page.json(),
            serde_json::json!({
                "uri": "/@aliceh/x?y=1", "cookie": false, "authorization": false,
                "label": "deepsky", "username": "aliceh",
            })
        );

        // Pass-through paths lose their credentials too.
        let blob = send(&echo, Method::GET, host, "/blob/abc", &creds, None).await;
        assert_eq!(
            blob.json(),
            serde_json::json!({
                "uri": "/blob/abc", "cookie": false, "authorization": false,
                "label": "deepsky", "username": "aliceh",
            })
        );
    }

    async fn me(router: &axum::Router, token: &str) -> serde_json::Value {
        let bearer = format!("Bearer {token}");
        let got = send(
            router,
            Method::GET,
            None,
            "/api/me",
            &[(header::AUTHORIZATION, &bearer)],
            None,
        )
        .await;
        assert_eq!(got.status, StatusCode::OK);
        got.json()
    }

    async fn put_enabled(router: &axum::Router, token: &str, enabled: bool) -> Sent {
        let bearer = format!("Bearer {token}");
        send(
            router,
            Method::PUT,
            None,
            "/api/me/subdomain",
            &[(header::AUTHORIZATION, &bearer)],
            Some(&format!(r#"{{"enabled":{enabled}}}"#)),
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn opt_in_api_round_trip() {
        let (f, router) = hosted().await;
        let token = mint_token(&f.state.db, "alice", "t").unwrap().token;

        // Off by default; the host the user would get is already shown.
        let before = me(&router, &token).await;
        assert_eq!(before["subdomainEnabled"], false);
        assert_eq!(before["subdomainHost"], ALICE_HOST);
        assert_eq!(
            get(&router, Some(ALICE_HOST), "/").await.status,
            StatusCode::NOT_FOUND
        );

        let on = put_enabled(&router, &token, true).await;
        assert_eq!(on.status, StatusCode::OK);
        assert_eq!(on.json()["subdomainEnabled"], true);
        assert_eq!(on.json()["subdomainHost"], ALICE_HOST);
        assert_eq!(on.json()["username"], "aliceh");
        assert_eq!(me(&router, &token).await["subdomainEnabled"], true);
        assert_eq!(
            get(&router, Some(ALICE_HOST), "/").await.status,
            StatusCode::OK
        );

        let off = put_enabled(&router, &token, false).await;
        assert_eq!(off.status, StatusCode::OK);
        assert_eq!(off.json()["subdomainEnabled"], false);
        assert_eq!(
            get(&router, Some(ALICE_HOST), "/").await.status,
            StatusCode::NOT_FOUND
        );

        // The route is behind auth like the rest of /api.
        let anon = send(
            &router,
            Method::PUT,
            None,
            "/api/me/subdomain",
            &[],
            Some(r#"{"enabled":true}"#),
        )
        .await;
        assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn opt_in_keeps_a_custom_label() {
        let (f, router) = hosted().await;
        let token = mint_token(&f.state.db, "alice", "t").unwrap().token;
        set_subdomain(&f, false, Some("deepsky"));

        assert_eq!(
            me(&router, &token).await["subdomainHost"],
            "deepsky.astra.test"
        );
        assert_eq!(
            put_enabled(&router, &token, true).await.status,
            StatusCode::OK
        );
        assert_eq!(
            put_enabled(&router, &token, false).await.status,
            StatusCode::OK
        );
        let on = put_enabled(&router, &token, true).await;
        assert_eq!(on.json()["subdomainHost"], "deepsky.astra.test");
        assert_eq!(on.json()["subdomainEnabled"], true);
        let label: Option<String> = users::table
            .find("alice")
            .select(users::subdomain_label)
            .first(&mut f.state.db.get().unwrap())
            .unwrap();
        assert_eq!(label.as_deref(), Some("deepsky"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn opt_in_refused_when_there_is_no_address_to_serve() {
        let (f, router) = hosted().await;
        let token = mint_token(&f.state.db, "alice", "t").unwrap().token;
        let set_username = |name: Option<&str>| {
            diesel::update(users::table.find("alice"))
                .set(users::username.eq(name))
                .execute(&mut f.state.db.get().unwrap())
                .unwrap();
        };
        let refused = |sent: &Sent, why: &str| {
            assert_eq!(sent.status, StatusCode::CONFLICT);
            assert_eq!(sent.json()["error"], "subdomain unavailable");
            assert!(
                sent.json()["message"].as_str().unwrap().contains(why),
                "{}",
                sent.json()
            );
        };

        // A username that is not a hostname label.
        set_username(Some("alice_h"));
        assert!(me(&router, &token).await["subdomainHost"].is_null());
        refused(&put_enabled(&router, &token, true).await, "cannot be used");
        // Disabling is always fine.
        assert_eq!(
            put_enabled(&router, &token, false).await.status,
            StatusCode::OK
        );

        // A reserved one.
        set_username(Some("staging"));
        refused(&put_enabled(&router, &token, true).await, "cannot be used");

        // No username.
        set_username(None);
        refused(&put_enabled(&router, &token, true).await, "no username");

        // A custom label makes an unusable username servable.
        set_username(Some("alice_h"));
        set_subdomain(&f, false, Some("deepsky"));
        assert_eq!(
            put_enabled(&router, &token, true).await.status,
            StatusCode::OK
        );
        assert_eq!(
            get(&router, Some("deepsky.astra.test"), "/andromeda-nights")
                .await
                .status,
            StatusCode::OK
        );

        // Another user's custom label already answers on this username.
        set_subdomain(&f, false, None);
        set_username(Some("aliceh"));
        crate::db::test_support::insert_user(&f.state.db, "bob");
        diesel::update(users::table.find("bob"))
            .set((
                users::username.eq(Some("bobh")),
                users::subdomain_label.eq(Some("aliceh")),
            ))
            .execute(&mut f.state.db.get().unwrap())
            .unwrap();
        refused(&put_enabled(&router, &token, true).await, "already in use");

        // No public URL configured: nothing to enable.
        let inert = crate::daemon::router(f.state.clone());
        assert!(me(&inert, &token).await["subdomainHost"].is_null());
        refused(&put_enabled(&inert, &token, true).await, "no public URL");
    }
}
