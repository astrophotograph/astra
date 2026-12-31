//! Identity linking: `PUT /api/me/did` records the caller's AT Protocol
//! DID on their `users` row. Signed publishing (`share::records`) writes
//! records under `at://<did>/...`, so a user without a DID keeps publishing
//! the legacy way. Minting the DID (and registering the daemon's app key in
//! its document) happens out of band with `kenning mint`.
//!
//! Also here: `GET /.well-known/atproto-did`, which answers on a user
//! subdomain with that user's linked DID, so the hostname can be verified
//! as their handle.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use diesel::prelude::*;
use serde::Deserialize;

use super::auth::AuthedUser;
use super::host::UserHost;
use super::DaemonState;
use crate::db::schema::users;

#[derive(Debug, Deserialize)]
pub struct DidBody {
    pub did: String,
}

pub(crate) enum SetDidError {
    /// Another user already holds this DID.
    Taken,
    Db(String),
}

/// Set `users.did` for `user_id`, refusing a DID another user holds.
/// Shared by `PUT /api/me/did` and the DID claim at session login
/// (`did_binding`).
pub(crate) fn link_did(
    conn: &mut diesel::SqliteConnection,
    user_id: &str,
    did: &str,
) -> Result<(), SetDidError> {
    let holder: Option<String> = users::table
        .filter(users::did.eq(did))
        .select(users::id)
        .first(conn)
        .optional()
        .map_err(|e| SetDidError::Db(e.to_string()))?;
    if holder.as_deref().is_some_and(|h| h != user_id) {
        return Err(SetDidError::Taken);
    }
    match diesel::update(users::table.find(user_id))
        .set((
            users::did.eq(Some(did)),
            users::updated_at.eq(chrono::Utc::now().naive_utc()),
        ))
        .execute(conn)
    {
        Ok(_) => Ok(()),
        // The partial unique index closes the check-then-set race.
        Err(diesel::result::Error::DatabaseError(
            diesel::result::DatabaseErrorKind::UniqueViolation,
            _,
        )) => Err(SetDidError::Taken),
        Err(e) => Err(SetDidError::Db(e.to_string())),
    }
}

/// `PUT /api/me/did {"did": "did:plc:..."}` → `200 {"userId", "did"}`.
/// 400 for anything `kenning::Did::parse` rejects, 409 when the DID is
/// already another user's. Re-setting one's own DID is idempotent.
pub async fn set_did(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Json(body): Json<DidBody>,
) -> Response {
    let did = match kenning::Did::parse(body.did.trim()) {
        Ok(d) => d,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "invalid did",
                    "message": e.to_string(),
                })),
            )
                .into_response();
        }
    };

    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let did_str = did.as_str().to_string();
    let result = tokio::task::spawn_blocking(move || -> Result<(), SetDidError> {
        let mut conn = db.get().map_err(|e| SetDidError::Db(e.to_string()))?;
        link_did(&mut conn, &user_id, &did_str)
    })
    .await;

    match result {
        Ok(Ok(())) => Json(serde_json::json!({
            "userId": user.user_id,
            "did": did.as_str(),
        }))
        .into_response(),
        Ok(Err(SetDidError::Taken)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "did already linked to another user",
            })),
        )
            .into_response(),
        Ok(Err(SetDidError::Db(e))) => super::api::internal("set_did", e),
        Err(e) => super::api::internal("set_did task", e.to_string()),
    }
}

/// `GET /.well-known/atproto-did`: on a user subdomain, the DID linked to
/// the account served there, as `text/plain` with nothing after it (the
/// atproto convention; not every resolver trims). This is the half of
/// handle verification the host can supply: `<label>.<base>` resolves to
/// the DID. The handle only verifies once the user's DID document claims
/// it too (`handles.rs`).
///
/// 404 everywhere else: on the apex and other non-user hosts (they are
/// nobody's handle), and on a user host whose account has no DID. The
/// rewrite layer resolves the host on every request, so disabling the
/// subdomain or unlinking the DID takes effect on the next one.
///
/// The account is looked up by `username`, never by the hostname label: a
/// custom label is not a username, and could be someone else's.
pub async fn atproto_did(
    State(state): State<Arc<DaemonState>>,
    user_host: Option<Extension<UserHost>>,
) -> Response {
    let Some(Extension(UserHost { username, .. })) = user_host else {
        return no_atproto_did();
    };
    let db = state.db.clone();
    let lookup = tokio::task::spawn_blocking(move || -> Result<Option<String>, String> {
        let mut conn = db.get().map_err(|e| e.to_string())?;
        users::table
            .filter(users::username.eq(&username))
            .select(users::did)
            .first::<Option<String>>(&mut conn)
            .optional()
            .map(Option::flatten)
            .map_err(|e| e.to_string())
    })
    .await;
    let did = match lookup {
        Ok(Ok(Some(did))) => did,
        Ok(Ok(None)) => return no_atproto_did(),
        Ok(Err(e)) => return super::api::internal("atproto_did", e),
        Err(e) => return super::api::internal("atproto_did task", e.to_string()),
    };
    // Stored DIDs were parsed when linked; never hand out one that would
    // not parse now.
    let did = match kenning::Did::parse(&did) {
        Ok(did) => did,
        Err(e) => {
            log::error!("atproto_did: stored DID does not parse: {e}");
            return no_atproto_did();
        }
    };
    (
        [
            (header::CONTENT_TYPE, "text/plain"),
            // Short, so linking or unlinking a DID shows up quickly.
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        did.as_str().to_string(),
    )
        .into_response()
}

fn no_atproto_did() -> Response {
    (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")]).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::auth::mint_token;
    use crate::db::test_support::{insert_user, test_pool};
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn put_did(
        router: &axum::Router,
        token: &str,
        body: &str,
    ) -> (StatusCode, serde_json::Value) {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/me/did")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn set_did_valid_invalid_duplicate() {
        let tmp = tempfile::tempdir().unwrap();
        let db = test_pool();
        insert_user(&db, "alice");
        insert_user(&db, "bob");
        let alice = mint_token(&db, "alice", "t").unwrap().token;
        let bob = mint_token(&db, "bob", "t").unwrap().token;
        let hfs = hoardfs_volume::HoardFs::init(&tmp.path().join("hoardfs"))
            .await
            .unwrap();
        let state = Arc::new(DaemonState {
            db: db.clone(),
            hoardfs: Arc::new(std::sync::Mutex::new(hfs)),
            oidc: None,
            limits: Default::default(),
            session_key: [7u8; 32],
            processing: Default::default(),
            tetra3_db: None,
            tetra3_cache: Default::default(),
            uploads_dir: std::env::temp_dir().join("astra-test-uploads"),
            handles: Default::default(),
            signer: None,
            mailer: Arc::new(crate::mail::LogMailer::default()),
            magic: Default::default(),
            refine: Default::default(),
            versions: Default::default(),
        });
        let router = crate::daemon::router(state);

        // Valid: stored and echoed.
        let did = "did:plc:z72i7hdynmk6r22z27h6tvur";
        let (status, json) = put_did(&router, &alice, &format!(r#"{{"did":"{did}"}}"#)).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        assert_eq!(json["did"], did);
        assert_eq!(json["userId"], "alice");
        let stored: Option<String> = users::table
            .find("alice")
            .select(users::did)
            .first(&mut db.get().unwrap())
            .unwrap();
        assert_eq!(stored.as_deref(), Some(did));

        // Idempotent for the same user.
        let (status, _) = put_did(&router, &alice, &format!(r#"{{"did":"{did}"}}"#)).await;
        assert_eq!(status, StatusCode::OK);

        // Invalid DIDs → 400, row untouched.
        for bad in ["not-a-did", "did:plc:", "did:key:zQ3sh", "", "did:PLC:abc"] {
            let (status, _) = put_did(&router, &bob, &format!(r#"{{"did":"{bad}"}}"#)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}");
        }

        // Duplicate → 409.
        let (status, json) = put_did(&router, &bob, &format!(r#"{{"did":"{did}"}}"#)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{json}");
        let bob_did: Option<String> = users::table
            .find("bob")
            .select(users::did)
            .first(&mut db.get().unwrap())
            .unwrap();
        assert!(bob_did.is_none());

        // Unauthenticated → 401 (behind the auth layer).
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/me/did")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"did":"{did}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
}
