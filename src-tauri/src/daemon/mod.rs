//! Astra daemon — a long-running HTTP service over the same backend stack the
//! desktop app uses (SQLite via Diesel, HoardFS content-addressed storage).
//!
//! Foundation for the hosted astra.gallery service: later waves add auth,
//! tenancy, read APIs, and collection ingest on top of this skeleton. As
//! command cores are extracted (see the "Core-fn extraction" task), handlers
//! call the same core functions the Tauri commands wrap.
//!
//! # Concurrent access & the one-writer convention
//!
//! Both the desktop app and the daemon may open the same `astra.db`. Every
//! pool connection runs in WAL mode with a 5s busy timeout (see
//! [`crate::db`]), so SQLite supports many readers plus one writer across
//! processes; concurrent writers queue on the busy timeout rather than
//! corrupting. The convention on top of that: **at most one long-lived writer
//! per logical dataset** — a running desktop app owns writes to the local
//! user's data, the daemon owns writes to hosted-tenant data. The skeleton
//! daemon only reads (plus schema migrations at boot). On shutdown it
//! checkpoints the WAL so no `-wal` sidecar is left holding unmerged frames.
//!
//! # Authorization convention
//!
//! Every route under `/api` sits behind [`auth::require_auth`], which
//! authenticates the bearer token and inserts an [`auth::AuthedUser`]
//! request extension — default-deny: a route nested there cannot skip
//! authentication. Handlers declare `user: AuthedUser` and pass
//! `user.user_id` to core fns explicitly; there is no "current user"
//! global. The public surface is `/healthz` and the public gallery pages —
//! nothing else. Those pages may still *optionally* identify the viewer
//! ([`auth::MaybeViewer`]) to decide whether a `circle:` gallery is shown
//! ([`acl`]); denial there is a 404, never a 401/403.

pub mod acl;
pub mod api;
pub mod api_write;
pub mod auth;
pub mod blob;
pub mod circles;
pub mod composite;
pub mod crop;
pub mod did_binding;
pub mod gallery;
pub mod handles;
pub mod host;
pub mod identity;
pub mod ingest;
pub mod kith_store;
pub mod magic_link;
pub mod oidc;
pub mod process;
pub mod records;
pub mod refine;
pub mod rendition;
pub mod session;
pub mod session_log;
pub mod signed_edges;
pub mod social_events;
pub mod social_routes;
pub mod social_widgets;
pub mod solve;
pub mod tokens;
pub mod upload;
pub mod user_settings;
pub mod versions;
pub mod webapp;

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use diesel::connection::SimpleConnection;
use serde::Serialize;

use crate::db::{self, DbPool};

/// Default bind address ("ASTRA" on a phone keypad → 27872).
pub const DEFAULT_BIND: &str = "127.0.0.1:27872";

/// Runtime configuration for the daemon.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// App data directory holding `astra.db` and the `hoardfs/` repository.
    pub data_dir: PathBuf,
    /// Address the HTTP server binds to.
    pub bind: SocketAddr,
    /// Directory holding the Vite web build (`ASTRA_WEB_DIST`, default
    /// `{data_dir}/web`). Served under `/app` only when `index.html` exists.
    pub web_dist: PathBuf,
}

impl DaemonConfig {
    /// Resolve config with precedence: explicit value > `ASTRA_DATA_DIR` /
    /// `ASTRA_BIND` environment variable > default (the desktop app's data
    /// dir; [`DEFAULT_BIND`]).
    pub fn resolve(data_dir: Option<PathBuf>, bind: Option<String>) -> Result<Self, String> {
        let data_dir = data_dir
            .or_else(|| std::env::var_os("ASTRA_DATA_DIR").map(PathBuf::from))
            .unwrap_or_else(crate::default_app_data_dir);
        let bind_str = bind
            .or_else(|| std::env::var("ASTRA_BIND").ok())
            .unwrap_or_else(|| DEFAULT_BIND.to_string());
        let bind = bind_str
            .parse()
            .map_err(|e| format!("invalid bind address '{bind_str}': {e}"))?;
        let web_dist = std::env::var_os("ASTRA_WEB_DIST")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("web"));
        Ok(Self {
            data_dir,
            bind,
            web_dist,
        })
    }
}

/// Backend state shared by all request handlers.
pub struct DaemonState {
    pub db: DbPool,
    /// Same locking discipline as the desktop app's `AppState`: the lock must
    /// NOT be held across `.await` points (rusqlite::Connection is not Sync).
    pub hoardfs: Arc<Mutex<hoardfs_volume::HoardFs>>,
    /// OIDC session verification (Zitadel). None → only PATs authenticate.
    /// Configured via `ASTRA_OIDC_ISSUER` + `ASTRA_OIDC_CLIENT_ID`.
    pub oidc: Option<Arc<oidc::OidcVerifier>>,
    /// Push-ingest request limits (env: ASTRA_MAX_PUSH_IMAGES,
    /// ASTRA_MAX_ASSET_MB).
    pub limits: ingest::IngestLimits,
    /// HMAC key for browser session cookies ({data_dir}/session-key).
    pub session_key: [u8; 32],
    /// Per-user in-flight image-processing registry (cap: 1 per user).
    pub processing: process::ProcessingLocks,
    /// tetra3 solver database (.bin, postcard format) for server-side plate
    /// solving. Env `ASTRA_TETRA3_DB`, or `{data_dir}/tetra3/
    /// tetra3_unified_05_5deg.bin` when present. None → solving disabled.
    pub tetra3_db: Option<PathBuf>,
    /// The loaded tetra3 database (see `solve::Tetra3Cache`).
    pub tetra3_cache: solve::Tetra3Cache,
    /// Spool for in-flight chunked asset uploads (`{data_dir}/uploads`).
    pub uploads_dir: PathBuf,
    /// Signing identity + lexicons for signed publishing
    /// (`share::records`). None → signed publishing disabled; galleries
    /// serve the legacy live manifest. Env `ASTRA_SIGNING_KEY_SOURCE`
    /// (`ho:<name>|file:<path>|env:<VAR>`), `ASTRA_SIGNING_METHOD_ID`
    /// (default `astra`), `ASTRA_LEXICONS_DIR`.
    pub signer: Option<Arc<crate::share::records::Signer>>,
    /// DID resolver + per-DID cache of the verified handle shown on the
    /// profile page (`handles.rs`). Default: the network resolver.
    pub handles: handles::HandleCache,
    /// Outbound email for magic-link sign-in (`mail.rs`). `LogMailer`
    /// unless `ASTRA_RESEND_API_KEY` / `ASTRA_MAIL_RESEND_KEY_SOURCE` is
    /// set — tests and unconfigured daemons never send real mail.
    pub mailer: Arc<dyn crate::mail::Mailer>,
    /// Magic-link link base (`ASTRA_PUBLIC_URL`) and request rate limiter
    /// (`magic_link.rs`).
    pub magic: magic_link::MagicLinkState,
    /// The refined second pass over uploads (`crate::refine`). Off unless
    /// `ASTRA_REFINE_URL` is set.
    pub refine: crate::refine::Refine,
    /// Kept versions of each image's picture (`crate::versions`). Off
    /// unless `ASTRA_VERSIONS_USERS` names the user.
    pub versions: crate::versions::Versions,
}

impl DaemonState {
    /// Kith storage adapter over this state's pool. The store is just an
    /// Arc'd pool handle, so constructing per call is free — one definition
    /// point without adding a field to every `DaemonState` literal.
    pub fn kith(&self) -> kith_store::AstraKithStore {
        kith_store::AstraKithStore::new(self.db.clone())
    }

    /// Which hosts are the apex and which are user subdomains
    /// (`host.rs`), derived from the public URL (`ASTRA_PUBLIC_URL`) the
    /// magic links already use. Parsed per call, like [`Self::kith`], so
    /// no `DaemonState` literal needs another field; with the public URL
    /// unset it is inert.
    pub fn host(&self) -> host::HostConfig {
        host::HostConfig::new(Some(&self.magic.public_url))
    }

    /// High-level social graph over [`Self::kith`].
    pub fn social(&self) -> kith::graph::SocialGraph<kith_store::AstraKithStore> {
        kith::graph::SocialGraph::new(self.kith())
    }
}

/// A daemon that has initialized its backend and bound its listener but is
/// not yet serving. Split from [`Daemon::serve`] so tests can bind to port 0
/// and read the ephemeral address before starting the server.
pub struct Daemon {
    state: Arc<DaemonState>,
    listener: tokio::net::TcpListener,
    /// Some only when the configured dist actually holds a bundle.
    web_dist: Option<PathBuf>,
}

impl Daemon {
    /// Initialize the backend (DB + HoardFS, creating either if missing) and
    /// bind the listener.
    pub async fn bind(config: &DaemonConfig) -> Result<Self, String> {
        let state = Arc::new(init_backend(&config.data_dir).await?);
        solve::Tetra3Cache::preload(&state);
        let listener = tokio::net::TcpListener::bind(config.bind)
            .await
            .map_err(|e| format!("bind {}: {e}", config.bind))?;
        let web_dist = if config.web_dist.join("index.html").is_file() {
            log::info!("serving web app from {}", config.web_dist.display());
            Some(config.web_dist.clone())
        } else {
            log::info!(
                "no web bundle at {} — /app disabled",
                config.web_dist.display()
            );
            None
        };
        Ok(Self {
            state,
            listener,
            web_dist,
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, String> {
        self.listener.local_addr().map_err(|e| e.to_string())
    }

    /// Shared backend state — lets callers (tests, the mint CLI path) reach
    /// the same pool the server uses.
    pub fn state(&self) -> Arc<DaemonState> {
        self.state.clone()
    }

    /// Serve until `shutdown` resolves, then checkpoint the WAL and return.
    pub async fn serve(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), String> {
        let addr = self.local_addr()?;
        let app = router_with_web(self.state.clone(), self.web_dist.clone());
        log::info!("astra_daemon listening on http://{addr}");
        // Passes that were waiting or running when the daemon last stopped
        crate::refine::requeue_unfinished(&self.state, &tokio::runtime::Handle::current());
        axum::serve(self.listener, app)
            .with_graceful_shutdown(shutdown)
            .await
            .map_err(|e| format!("server error: {e}"))?;
        checkpoint_wal(&self.state.db);
        log::info!("astra_daemon shut down cleanly");
        Ok(())
    }
}

/// Build the daemon router. Public so integration tests can drive handlers
/// against an arbitrary state. Equivalent to [`router_with_web`] with no
/// web bundle — the shape every pre-webapp test relies on.
pub fn router(state: Arc<DaemonState>) -> Router {
    router_with_web(state, None)
}

/// [`router`] plus the `/app` static surface when a web bundle exists.
pub fn router_with_web(state: Arc<DaemonState>, web_dist: Option<PathBuf>) -> Router {
    let api = Router::new()
        .route("/me", get(me))
        .route("/me/did", axum::routing::put(identity::set_did))
        .route("/me/subdomain", axum::routing::put(host::set_subdomain))
        // Self-service personal access tokens (tokens.rs). Refuses PAT
        // callers: only an interactive sign-in manages tokens.
        .route("/me/tokens", get(tokens::list).post(tokens::create))
        .route("/me/tokens/{id}", axum::routing::delete(tokens::revoke))
        // Single-image upload for the CLI (upload.rs): register by content
        // hash, then PUT the bytes through /push/images/{id}/asset.
        .route("/upload/images", axum::routing::post(upload::create_upload))
        .route("/upload/images/by-hash/{hash}", get(upload::lookup_by_hash))
        // Observation-log filing for images uploaded before uploads filed
        // themselves (session_log.rs).
        .route(
            "/session-log/backfill",
            axum::routing::post(session_log::backfill_route),
        )
        // Composite images: several filter stacks as one colour picture
        // (composite.rs).
        .route(
            "/composites",
            axum::routing::post(composite::create_composite),
        )
        .route(
            "/composites/backfill",
            axum::routing::post(composite::backfill_composites),
        )
        .route(
            "/composites/{id}/render",
            axum::routing::post(composite::render_composite),
        )
        .route(
            "/composites/{id}/align",
            axum::routing::post(composite::align_composite),
        )
        .route("/library/tags", get(api::library_tags))
        .route("/library/cameras", get(api::library_cameras))
        .route("/library/stats", get(api::library_stats))
        .route("/images", get(api::list_images))
        .route(
            "/images/{id}",
            get(api::get_image)
                .patch(api_write::update_image)
                .delete(api_write::delete_image),
        )
        .route("/images/{id}/thumbnail", get(api::image_thumbnail))
        .route("/images/{id}/preview", get(api::image_preview))
        .route("/images/{id}/card", get(api::image_card))
        .route(
            "/images/{id}/process",
            axum::routing::post(process::process_image),
        )
        // Externally processed rendition (rendition.rs): same body cap as
        // an asset — a 16-bit TIFF master can be large.
        .route(
            "/images/{id}/rendition",
            axum::routing::put(rendition::attach_rendition).layer(
                axum::extract::DefaultBodyLimit::max(state.limits.max_asset_bytes),
            ),
        )
        .route(
            "/images/{id}/rendition/revert",
            axum::routing::post(rendition::revert_rendition),
        )
        .route(
            "/images/{id}/plate-solve",
            axum::routing::post(solve::plate_solve_image),
        )
        .route("/images/{id}/crop", axum::routing::post(crop::set_crop))
        .route(
            "/images/{id}/refine",
            axum::routing::post(refine::refine_image),
        )
        .route(
            "/images/{id}/look",
            axum::routing::post(refine::choose_look),
        )
        .route("/images/{id}/versions", get(versions::list_versions))
        .route(
            "/images/{id}/versions/{vid}",
            get(versions::get_version)
                .patch(versions::rename_version)
                .delete(versions::delete_version),
        )
        .route(
            "/images/{id}/versions/{vid}/default",
            axum::routing::post(versions::make_default),
        )
        .route(
            "/images/{id}/versions/{vid}/{size}",
            get(versions::version_picture),
        )
        .route("/solvers", get(solve::solver_capabilities))
        .route("/images/{id}/stretch-data", get(process::stretch_data))
        .route("/processing/defaults", get(process::processing_defaults))
        .route("/processing/classify", get(process::classify_target))
        .route(
            "/collections",
            get(api::list_collections).post(api_write::create_collection),
        )
        .route(
            "/collections/{id}",
            get(api::get_collection)
                .patch(api_write::update_collection)
                .delete(api_write::delete_collection),
        )
        .route(
            "/collections/{id}/images/{image_id}",
            axum::routing::put(api_write::add_collection_image)
                .delete(api_write::remove_collection_image),
        )
        .route("/equipment", get(user_settings::list_equipment))
        .route(
            "/equipment/{id}",
            axum::routing::put(user_settings::put_equipment)
                .delete(user_settings::delete_equipment),
        )
        .route("/locations", get(user_settings::list_locations))
        .route(
            "/locations/{id}",
            axum::routing::put(user_settings::put_location).delete(user_settings::delete_location),
        )
        .route("/todos", get(api::list_todos).post(api_write::create_todo))
        // Static segments outrank captures, so /sync and /active never
        // shadow the {id} routes below them.
        .route("/todos/sync", axum::routing::post(api_write::sync_todos))
        .route(
            "/todos/{id}",
            get(api::get_todo)
                .patch(api_write::update_todo)
                .delete(api_write::delete_todo),
        )
        .route(
            "/schedules",
            get(api::list_schedules).post(api_write::create_schedule),
        )
        .route("/schedules/active", get(api::active_schedules))
        .route(
            "/schedules/{id}",
            get(api::get_schedule)
                .patch(api_write::update_schedule)
                .delete(api_write::delete_schedule),
        )
        .route(
            "/schedules/{id}/items",
            axum::routing::post(api_write::add_schedule_item),
        )
        .route(
            "/schedules/{id}/items/{item_id}",
            axum::routing::delete(api_write::remove_schedule_item),
        )
        .route("/targets", get(api::list_targets))
        .route("/targets/search", get(api::target_search))
        .route("/targets/images", get(api::target_images))
        .route(
            "/collections/{id}/publish",
            get(api::publish_status)
                .post(api::publish_collection)
                .delete(api::unpublish_collection),
        )
        .route(
            "/push/collections",
            axum::routing::post(ingest::push_collection)
                .layer(axum::extract::DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route(
            "/push/images/{id}/asset",
            axum::routing::put(ingest::put_image_asset).layer(
                axum::extract::DefaultBodyLimit::max(state.limits.max_asset_bytes),
            ),
        )
        .route(
            "/push/images/{id}/asset/parts",
            axum::routing::put(ingest::put_image_asset_part).layer(
                axum::extract::DefaultBodyLimit::max(
                    state.limits.max_asset_bytes.min(ingest::MAX_PART_BYTES),
                ),
            ),
        )
        .nest("/social", social_routes::routes())
        // Owner-only: revoke every magic-link session of a user.
        .route(
            "/admin/sessions/{user_id}",
            axum::routing::delete(magic_link::admin_revoke_sessions),
        )
        // Circle management (circles.rs): who is in my `circle:<name>`.
        .nest("/circles", circles::routes())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ))
        // Registered AFTER the auth layer (axum layers wrap only the routes
        // added before them): logging in is how you obtain credentials, and
        // the SPA needs issuer/client id before it has any.
        .route(
            "/session",
            axum::routing::post(session::create_session).delete(session::destroy_session),
        )
        .route("/session/config", get(session_config))
        // Public discovery for the marketing landing — recent public galleries.
        .route("/galleries/recent", get(recent_galleries))
        // Public aggregate follow counts for the gallery pages' follow
        // widget — only counts of already-public edges, never who.
        .route("/social/counts/{kind}/{id}", get(social_routes::counts));

    let routes = Router::new()
        .route("/healthz", get(healthz))
        // Signed DID <-> OIDC binding (did_binding.rs). Public; the static
        // segment outranks the /{user} gallery captures below.
        .route(
            "/.well-known/kenning/binding/{did}",
            get(did_binding::well_known_binding),
        )
        // A user subdomain as an atproto handle (identity.rs): answers only
        // on a user host, which the rewrite layer passes through.
        .route("/.well-known/atproto-did", get(identity::atproto_did))
        .nest("/api", api)
        // Magic-link sign-in for custodial viewers (magic_link.rs): public
        // by nature — the link *is* the credential. Static `/auth/...`
        // segments outrank the `/{user}` captures below.
        .route(
            "/auth/magic/request",
            axum::routing::post(magic_link::request),
        )
        .route("/auth/magic/{token}", get(magic_link::redeem))
        .route("/auth/logout", axum::routing::post(magic_link::logout))
        // Public gallery surface: `{user}` carries the leading `@`; handlers
        // 404 anything else. Gated by publish-record resolution, not auth —
        // plus the kith circle ACL (acl.rs) for `circle:` galleries, which
        // reads the viewer's credential optionally and 404s on denial.
        .route("/{user}", get(gallery::profile_page))
        .route("/{user}/{slug}", get(gallery::gallery_page))
        .route("/{user}/{slug}/", get(gallery::gallery_page))
        .route(
            "/{user}/{slug}/manifest.json",
            get(gallery::gallery_manifest),
        )
        // Signed kenning records (records.rs): the bundle the viewer
        // prefers, per-image records, and the atproto read shape.
        .route("/{user}/{slug}/bundle.json", get(records::gallery_bundle))
        .route(
            "/{user}/{slug}/records/{rkey}",
            get(records::gallery_record),
        )
        .route(
            "/xrpc/com.atproto.repo.getRecord",
            get(records::xrpc_get_record),
        )
        // Enumeration for mirrors: a repo's collections and a page of one
        // collection's records, ACL-filtered like the single-record routes.
        .route(
            "/xrpc/com.atproto.repo.listRecords",
            get(records::xrpc_list_records),
        )
        .route(
            "/xrpc/com.atproto.repo.describeRepo",
            get(records::xrpc_describe_repo),
        )
        // `at://` resolver: the identity-rooted URI a signed gallery
        // advertises (`<link rel="canonical">`) → 302 to the pretty URL.
        // A private-record stub URI redirects to its subject's gallery too.
        .route("/at/{did}/{collection}/{rkey}", get(gallery::at_resolve))
        // Signed social-graph edges for indexers (signed_edges.rs):
        // `/@user/graph/follow/user/{id}`, `/@user/graph/circle%3Afamily/...`.
        // Public for follows; circle edges only to owner or member.
        .route(
            "/{user}/graph/{kind}/{target_kind}/{target_id}",
            get(signed_edges::graph_edge),
        )
        .route("/{user}/{slug}/images/{file}", get(gallery::gallery_image))
        .route("/{user}/{slug}/thumbs/{file}", get(gallery::gallery_thumb))
        // Bare content-addressed blobs, gated by the publish state of the
        // image that owns the hash (see blob.rs). `/blob` is a literal
        // segment, so it outranks the `/{user}` captures above — a mirror
        // can serve the same bytes at the same relative path.
        .route("/blob/{blob_id}", get(blob::blob_default))
        .route("/blob/{blob_id}/{quality}", get(blob::blob_quality))
        // `/`, `/app`, `/app/{*path}`, `/auth/callback` — static segments,
        // so they can never shadow the `/{user}` gallery captures above.
        .merge(webapp::routes(web_dist))
        .with_state(state.clone());

    // Host-aware front door (host.rs). It rewrites the request path for
    // user subdomains, so it has to run before any route is matched: a
    // layer on `routes` itself would run after. An outer router whose only
    // content is a fallback to `routes` gives the layer that position.
    Router::new()
        .fallback_service(routes)
        .layer(axum::middleware::from_fn_with_state(state, host::rewrite))
}

#[derive(serde::Deserialize)]
struct RecentGalleriesParams {
    limit: Option<i64>,
    offset: Option<i64>,
}

/// Public discovery: the most recent public galleries, feeding the landing
/// page's community strip and the `/explore` directory. No auth — it only
/// ever exposes already-public galleries, and never unlisted ones.
/// `limit` (default 12, max 48) and `offset` paginate newest-first.
async fn recent_galleries(
    State(state): State<Arc<DaemonState>>,
    Query(params): Query<RecentGalleriesParams>,
) -> Response {
    let limit = params.limit.unwrap_or(12).clamp(1, 48);
    let offset = params.offset.unwrap_or(0).max(0);
    let db = state.db.clone();
    let hosts = state.host();
    let result = tokio::task::spawn_blocking(move || {
        crate::commands::publish::list_recent_public_core(&db, limit, offset, &hosts)
    })
    .await;
    match result {
        Ok(Ok(items)) => {
            let mut response = Json(items).into_response();
            response.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("public, max-age=60"),
            );
            response
        }
        Ok(Err(e)) => {
            log::error!("recent galleries: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(e) => {
            log::error!("recent galleries task: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Public OIDC parameters for the SPA login flow (issuer + client id are
/// visible in every auth redirect anyway). 404 when OIDC is not configured.
async fn session_config(State(state): State<Arc<DaemonState>>) -> impl IntoResponse {
    match &state.oidc {
        Some(oidc) => {
            let config = oidc.config();
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "issuer": config.issuer,
                    "clientId": config.client_id,
                    "scope": config.scopes(),
                })),
            )
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "OIDC not configured" })),
        ),
    }
}

/// Open (or create) the database at the resolved data dir and mint a PAT —
/// backs `astra_daemon --mint-token`. The caller decides how to display the
/// plaintext; it is never logged here.
pub fn mint_token_standalone(
    data_dir: Option<PathBuf>,
    user_id: &str,
    name: &str,
) -> Result<auth::MintedToken, String> {
    let config = DaemonConfig::resolve(data_dir, None)?;
    std::fs::create_dir_all(&config.data_dir)
        .map_err(|e| format!("create data dir {}: {e}", config.data_dir.display()))?;
    let db = db::init_database(&config.data_dir.join("astra.db"))
        .map_err(|e| format!("DB init: {e}"))?;
    auth::mint_token(&db, user_id, name)
}

/// Resolves on SIGINT (Ctrl-C) or SIGTERM.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl-C handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

/// Open (or create) the DB and HoardFS repo exactly the way the desktop app
/// does — same pattern as `run_standalone_migration` in `lib.rs`, including
/// the image + FITS variant pipeline.
async fn init_backend(data_dir: &Path) -> Result<DaemonState, String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("create data dir {}: {e}", data_dir.display()))?;

    let db_path = data_dir.join("astra.db");
    let db = db::init_database(&db_path).map_err(|e| format!("DB init: {e}"))?;

    // Backfill legacy worker-era publish records (idempotent, non-fatal).
    match crate::commands::publish::migrate_legacy_publish_metadata(&db) {
        Ok(0) => {}
        Ok(n) => log::info!("backfilled {n} legacy publish record(s)"),
        Err(e) => log::warn!("legacy publish backfill failed: {e}"),
    }

    let hoardfs_dir = data_dir.join("hoardfs");
    let mut hfs = match hoardfs_volume::HoardFs::open(&hoardfs_dir).await {
        Ok(hfs) => hfs,
        Err(_) => {
            log::info!(
                "initializing new HoardFS repository at {}",
                hoardfs_dir.display()
            );
            hoardfs_volume::HoardFs::init(&hoardfs_dir)
                .await
                .map_err(|e| format!("HoardFS open/init: {e}"))?
        }
    };
    hfs.set_variant_pipeline(
        hoardfs_variant::VariantPipeline::new()
            .with_image_generator()
            .register(Box::new(crate::fits_variant::FitsVariantGenerator::new())),
    );

    let oidc = match (
        std::env::var("ASTRA_OIDC_ISSUER"),
        std::env::var("ASTRA_OIDC_CLIENT_ID"),
    ) {
        (Ok(issuer), Ok(client_id)) if !issuer.is_empty() && !client_id.is_empty() => {
            log::info!("OIDC sessions enabled (issuer: {issuer})");
            let request_did_scope = !matches!(
                std::env::var("ASTRA_OIDC_DID_SCOPE").as_deref(),
                Ok("0" | "false" | "off" | "no")
            );
            Some(Arc::new(oidc::OidcVerifier::new(oidc::OidcConfig {
                issuer,
                client_id,
                request_did_scope,
            })))
        }
        _ => {
            log::info!("OIDC not configured — only personal access tokens authenticate");
            None
        }
    };

    let mut limits = ingest::IngestLimits::default();
    if let Some(n) = std::env::var("ASTRA_MAX_PUSH_IMAGES")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        limits.max_images_per_push = n;
    }
    if let Some(mb) = std::env::var("ASTRA_MAX_ASSET_MB")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        limits.max_asset_bytes = mb * 1024 * 1024;
    }

    let session_key = session::load_or_create_session_key(data_dir)?;

    let tetra3_db = std::env::var("ASTRA_TETRA3_DB")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let default = data_dir.join("tetra3/tetra3_unified_05_5deg.bin");
            default.exists().then_some(default)
        });
    match &tetra3_db {
        Some(p) if p.exists() => log::info!("tetra3 solver database: {}", p.display()),
        Some(p) => log::warn!(
            "tetra3 solver database configured but missing: {} — solves will fail until it exists",
            p.display()
        ),
        None => log::info!("no tetra3 solver database — server-side plate solving disabled"),
    }

    let uploads_dir = data_dir.join("uploads");
    ingest::sweep_stale_uploads(&uploads_dir);

    // Set but unloadable is a startup error (the `?`): a daemon must not
    // come up believing it signs when it cannot.
    let signer = match crate::share::records::Signer::from_env(data_dir)? {
        Some(s) => {
            // Repos signed before manifests existed get one now; for the
            // rest this is a no-op read per user.
            let n = crate::share::records::refresh_all_manifests(&db, &s);
            log::info!("repo manifests checked for {n} user(s) with a DID");
            Some(Arc::new(s))
        }
        None => {
            log::info!(
                "signed publishing disabled — {} not set; galleries serve the live manifest",
                crate::share::records::SIGNING_KEY_SOURCE_ENV
            );
            None
        }
    };

    // Same rule as the signer: configured but unreadable is a startup
    // error, so a daemon never silently logs mail it was told to send.
    let mailer = crate::mail::from_env()?;

    Ok(DaemonState {
        db,
        hoardfs: Arc::new(Mutex::new(hfs)),
        oidc,
        limits,
        session_key,
        processing: process::ProcessingLocks::from_env(),
        tetra3_db,
        tetra3_cache: Default::default(),
        uploads_dir,
        handles: handles::HandleCache::default(),
        signer,
        mailer,
        magic: magic_link::MagicLinkState::from_env(),
        refine: crate::refine::Refine::from_env()?,
        versions: crate::versions::Versions::from_env(),
    })
}

#[derive(Debug, Serialize)]
struct Health {
    /// "ok" when every component is healthy, otherwise "degraded".
    status: &'static str,
    version: &'static str,
    /// "ok" or the component's error message.
    db: String,
    hoardfs: String,
}

async fn healthz(State(state): State<Arc<DaemonState>>) -> (StatusCode, Json<Health>) {
    let db_pool = state.db.clone();
    let db_status = tokio::task::spawn_blocking(move || {
        let mut conn = db_pool.get().map_err(|e| e.to_string())?;
        conn.batch_execute("SELECT 1;").map_err(|e| e.to_string())
    })
    .await
    .unwrap_or_else(|e| Err(format!("health task panicked: {e}")));

    let hoardfs = state.hoardfs.clone();
    let hoardfs_status = tokio::task::spawn_blocking(move || {
        let hfs = hoardfs
            .lock()
            .map_err(|_| "HoardFS lock poisoned".to_string())?;
        hfs.list_volumes().map(|_| ()).map_err(|e| e.to_string())
    })
    .await
    .unwrap_or_else(|e| Err(format!("health task panicked: {e}")));

    let ok = db_status.is_ok() && hoardfs_status.is_ok();
    let health = Health {
        status: if ok { "ok" } else { "degraded" },
        version: env!("CARGO_PKG_VERSION"),
        db: db_status.err().unwrap_or_else(|| "ok".to_string()),
        hoardfs: hoardfs_status.err().unwrap_or_else(|| "ok".to_string()),
    };
    let code = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(health))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MeResponse {
    user_id: String,
    username: Option<String>,
    display_name: Option<String>,
    role: crate::db::tenancy::UserRole,
    status: String,
    /// The last session login's token claimed a different DID than the
    /// account's. Login never relinks; `PUT /api/me/did` does.
    did_claim_mismatch: bool,
    /// The user's opt-in to a subdomain (`PUT /api/me/subdomain`).
    subdomain_enabled: bool,
    /// The host this user is (or would be) served on:
    /// `erewhon.astra.gallery`. None when the account has no username, the
    /// username cannot be a hostname label and no custom label is set, or
    /// the service has no public URL.
    subdomain_host: Option<String>,
}

/// Blocking: the `/api/me` payload for an authenticated user. Shared by the
/// `me` handler and the session-login response.
pub(crate) fn fetch_me(
    db: &DbPool,
    host: &host::HostConfig,
    user: &auth::AuthedUser,
) -> Result<MeResponse, String> {
    use crate::db::schema::users;
    use diesel::prelude::*;
    let mut conn = db.get().map_err(|e| e.to_string())?;
    let (username, display_name, status, subdomain_enabled, subdomain_label) = users::table
        .find(&user.user_id)
        .select((
            users::username,
            users::name,
            users::status,
            users::subdomain_enabled,
            users::subdomain_label,
        ))
        .first::<(Option<String>, Option<String>, String, bool, Option<String>)>(&mut conn)
        .map_err(|e| e.to_string())?;
    let did_claim_mismatch = did_binding::did_claim_mismatch(&mut conn, &user.user_id)?;
    let subdomain_host = host::effective_label(username.as_deref(), subdomain_label.as_deref())
        .and_then(|label| host.user_host(&label));
    Ok(MeResponse {
        user_id: user.user_id.clone(),
        username,
        display_name,
        role: user.role,
        status,
        did_claim_mismatch,
        subdomain_enabled,
        subdomain_host,
    })
}

/// Identity of the authenticated caller — the first `/api` route and the
/// reference implementation of the handler convention.
async fn me(
    State(state): State<Arc<DaemonState>>,
    user: auth::AuthedUser,
) -> Result<Json<MeResponse>, StatusCode> {
    let db = state.db.clone();
    let host = state.host();
    let response = tokio::task::spawn_blocking(move || fetch_me(&db, &host, &user))
        .await
        .map_err(|e| {
            log::error!("me task panicked: {e}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?
        .map_err(|e| {
            log::error!("me lookup failed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
    Ok(Json(response))
}

/// Merge WAL frames back into the main database file so a stopped daemon
/// leaves no `-wal` sidecar with unmerged writes.
fn checkpoint_wal(db: &DbPool) {
    match db.get() {
        Ok(mut conn) => {
            if let Err(e) = conn.batch_execute("PRAGMA wal_checkpoint(TRUNCATE);") {
                log::warn!("WAL checkpoint failed: {e}");
            }
        }
        Err(e) => log::warn!("WAL checkpoint skipped (no connection): {e}"),
    }
}
