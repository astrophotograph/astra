//! Link a DID from the IdP token at session login, and serve the signed
//! DID ↔ OIDC binding (kenning `docs/identity-binding.md`).
//!
//! At `POST /api/session`, after the user is resolved, the token's DID claim
//! (plain `did` or Zitadel metadata, see [`kenning::binding::DidClaim`]) is
//! applied:
//!
//! - account has no DID, token has one → link it exactly as
//!   `PUT /api/me/did` does (parse + not another user's DID);
//! - account's DID equals the claim → nothing to link;
//! - they differ → never relink. Warn, and `GET /api/me` reports
//!   `didClaimMismatch: true` until the user relinks via `PUT /api/me/did`
//!   or the IdP's value changes;
//! - no claim → current behaviour.
//!
//! Whenever the account's DID matches the claim (just linked or already
//! equal) and a signer is configured, the daemon makes sure an
//! `sh.kenning.binding.oidc` record for (DID, issuer, subject) exists, signed
//! with its app key and served at `GET /.well-known/kenning/binding/{did}`.
//! Collections are not republished here: the normal publish path signs once a
//! DID is present.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use diesel::prelude::*;
use kenning::binding::{sign_oidc_binding, DidClaimError};

use super::identity::{link_did, SetDidError};
use super::oidc::VerifiedClaims;
use super::DaemonState;
use crate::db::schema::{identity_bindings, oidc_identities, users};
use crate::db::DbPool;
use crate::share::records::Signer;

/// What a login's DID claim did to the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DidLinkOutcome {
    /// The token carries no DID.
    NoClaim,
    /// The token carries a DID claim that cannot be used.
    InvalidClaim(String),
    /// The account had no DID; the claimed one is now linked.
    Linked(String),
    /// The account already has the claimed DID.
    Unchanged(String),
    /// The account has a different DID; nothing changed.
    Mismatch { account: String, claimed: String },
    /// The claimed DID belongs to another user; nothing changed.
    Taken(String),
}

/// Apply the DID claim of a just-verified session login for `user_id`.
/// Blocking (diesel). Errors are internal; callers log them and let the
/// login proceed.
pub fn apply_did_claim(
    db: &DbPool,
    signer: Option<&Signer>,
    issuer: &str,
    user_id: &str,
    claims: &VerifiedClaims,
) -> Result<DidLinkOutcome, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;

    let claimed = match &claims.did_claim {
        Ok(claim) => Some(claim.did.as_str().to_string()),
        Err(_) => None,
    };
    let now = chrono::Utc::now().naive_utc();
    diesel::insert_into(oidc_identities::table)
        .values((
            oidc_identities::user_id.eq(user_id),
            oidc_identities::issuer.eq(issuer),
            oidc_identities::subject.eq(&claims.sub),
            oidc_identities::claimed_did.eq(&claimed),
            oidc_identities::updated_at.eq(now),
        ))
        .on_conflict(oidc_identities::user_id)
        .do_update()
        .set((
            oidc_identities::issuer.eq(issuer),
            oidc_identities::subject.eq(&claims.sub),
            oidc_identities::claimed_did.eq(&claimed),
            oidc_identities::updated_at.eq(now),
        ))
        .execute(&mut conn)
        .map_err(|e| e.to_string())?;

    let claimed = match &claims.did_claim {
        Ok(claim) => claim.did.as_str().to_string(),
        Err(DidClaimError::Missing) => return Ok(DidLinkOutcome::NoClaim),
        Err(e) => {
            log::warn!("login for {user_id}: unusable DID claim: {e}");
            return Ok(DidLinkOutcome::InvalidClaim(e.to_string()));
        }
    };

    let account: Option<String> = users::table
        .find(user_id)
        .select(users::did)
        .first(&mut conn)
        .map_err(|e| e.to_string())?;

    let outcome = match account {
        None => match link_did(&mut conn, user_id, &claimed) {
            Ok(()) => {
                log::info!("login for {user_id}: linked DID {claimed} from the IdP claim");
                DidLinkOutcome::Linked(claimed.clone())
            }
            Err(SetDidError::Taken) => {
                log::warn!(
                    "login for {user_id}: IdP claims DID {claimed}, which another user holds; not linked"
                );
                return Ok(DidLinkOutcome::Taken(claimed));
            }
            Err(SetDidError::Db(e)) => return Err(e),
        },
        Some(account) if account == claimed => DidLinkOutcome::Unchanged(claimed.clone()),
        Some(account) => {
            log::warn!(
                "login for {user_id}: IdP claims DID {claimed} but the account is linked to {account}; not relinking"
            );
            return Ok(DidLinkOutcome::Mismatch { account, claimed });
        }
    };

    if let Some(signer) = signer {
        ensure_binding(&mut conn, signer, user_id, &claimed, issuer, &claims.sub)?;
    } else {
        log::debug!("no signer configured; skipping the OIDC binding record for {claimed}");
    }
    Ok(outcome)
}

/// Sign and store the binding unless one for exactly this identity exists.
fn ensure_binding(
    conn: &mut SqliteConnection,
    signer: &Signer,
    user_id: &str,
    did: &str,
    issuer: &str,
    subject: &str,
) -> Result<(), String> {
    let existing: Option<(String, String, String)> = identity_bindings::table
        .find(did)
        .select((
            identity_bindings::user_id,
            identity_bindings::issuer,
            identity_bindings::subject,
        ))
        .first(conn)
        .optional()
        .map_err(|e| e.to_string())?;
    if existing
        .as_ref()
        .is_some_and(|(u, i, s)| u == user_id && i == issuer && s == subject)
    {
        return Ok(());
    }

    let parsed = kenning::Did::parse(did).map_err(|e| e.to_string())?;
    let signed = sign_oidc_binding(&signer.key, &signer.method_id, &parsed, issuer, subject)
        .map_err(|e| format!("signing OIDC binding: {e}"))?;
    signer
        .lexicons
        .validate_record(&signed.record)
        .map_err(|errs| {
            format!(
                "OIDC binding fails its lexicon: {}",
                errs.iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        })?;
    let json = serde_json::to_string(&signed).map_err(|e| e.to_string())?;
    let now = chrono::Utc::now().naive_utc();
    diesel::insert_into(identity_bindings::table)
        .values((
            identity_bindings::did.eq(did),
            identity_bindings::user_id.eq(user_id),
            identity_bindings::issuer.eq(issuer),
            identity_bindings::subject.eq(subject),
            identity_bindings::signed_json.eq(&json),
            identity_bindings::created_at.eq(now),
        ))
        .on_conflict(identity_bindings::did)
        .do_update()
        .set((
            identity_bindings::user_id.eq(user_id),
            identity_bindings::issuer.eq(issuer),
            identity_bindings::subject.eq(subject),
            identity_bindings::signed_json.eq(&json),
            identity_bindings::created_at.eq(now),
        ))
        .execute(conn)
        .map_err(|e| e.to_string())?;
    log::info!("signed OIDC binding for {did} ({issuer} / {subject})");
    Ok(())
}

/// True when the user's last session login claimed a DID other than the
/// one linked to the account.
pub fn did_claim_mismatch(conn: &mut SqliteConnection, user_id: &str) -> Result<bool, String> {
    let claimed: Option<Option<String>> = oidc_identities::table
        .find(user_id)
        .select(oidc_identities::claimed_did)
        .first(conn)
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(Some(claimed)) = claimed else {
        return Ok(false);
    };
    let account: Option<String> = users::table
        .find(user_id)
        .select(users::did)
        .first(conn)
        .map_err(|e| e.to_string())?;
    Ok(account.is_some_and(|account| account != claimed))
}

/// `GET /.well-known/kenning/binding/{did}`: the signed OIDC binding for a
/// DID, public, cacheable for an hour. 404 when there is none.
pub async fn well_known_binding(
    State(state): State<Arc<DaemonState>>,
    Path(did): Path<String>,
) -> Response {
    if kenning::Did::parse(&did).is_err() {
        return super::api::not_found();
    }
    let db = state.db.clone();
    let row = tokio::task::spawn_blocking(move || -> Result<Option<String>, String> {
        let mut conn = db.get().map_err(|e| e.to_string())?;
        identity_bindings::table
            .find(&did)
            .select(identity_bindings::signed_json)
            .first(&mut conn)
            .optional()
            .map_err(|e| e.to_string())
    })
    .await;
    match row {
        Ok(Ok(Some(json))) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            json,
        )
            .into_response(),
        Ok(Ok(None)) => super::api::not_found(),
        Ok(Err(e)) => super::api::internal("well_known_binding", e),
        Err(e) => super::api::internal("well_known_binding task", e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::oidc::test_jwt::{sign, valid_claims, verifier, ISSUER};
    use crate::db::test_support::{insert_user, test_pool};
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use base64::Engine;
    use kenning::binding::OidcBinding;
    use kenning::keys::{KeyAlgo, SigningKey};
    use kenning::lexicon::LexiconRegistry;
    use kenning::SignedRecord;
    use std::sync::Mutex;
    use tower::ServiceExt;

    const ALICE_DID: &str = "did:plc:ewvi7nxzyoun6zhxrhs64oiz";
    const OTHER_DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";
    const SUB: &str = "312345678901234567";

    async fn state() -> (Arc<DaemonState>, tempfile::TempDir, SigningKey) {
        let tmp = tempfile::tempdir().unwrap();
        let db = test_pool();
        insert_user(&db, "alice");
        insert_user(&db, "bob");
        diesel::update(users::table.find("alice"))
            .set((
                users::external_subject.eq(Some(SUB)),
                users::status.eq("active"),
            ))
            .execute(&mut db.get().unwrap())
            .unwrap();
        let hfs = hoardfs_volume::HoardFs::init(&tmp.path().join("hoardfs"))
            .await
            .unwrap();
        let key = SigningKey::generate(KeyAlgo::P256);
        let signer = Signer::new(
            SigningKey::from_bytes(KeyAlgo::P256, &key.to_bytes()).unwrap(),
            "astra",
            LexiconRegistry::new(),
        );
        let state = Arc::new(DaemonState {
            db,
            hoardfs: Arc::new(Mutex::new(hfs)),
            oidc: Some(Arc::new(verifier())),
            limits: Default::default(),
            session_key: [7u8; 32],
            processing: Default::default(),
            tetra3_db: None,
            tetra3_cache: Default::default(),
            uploads_dir: std::env::temp_dir().join("astra-test-uploads"),
            handles: Default::default(),
            signer: Some(Arc::new(signer)),
            mailer: Arc::new(crate::mail::LogMailer::default()),
            magic: Default::default(),
            refine: Default::default(),
            versions: Default::default(),
        });
        (state, tmp, key)
    }

    fn set_account_did(state: &DaemonState, user: &str, did: Option<&str>) {
        diesel::update(users::table.find(user))
            .set(users::did.eq(did))
            .execute(&mut state.db.get().unwrap())
            .unwrap();
    }

    fn account_did(state: &DaemonState, user: &str) -> Option<String> {
        users::table
            .find(user)
            .select(users::did)
            .first(&mut state.db.get().unwrap())
            .unwrap()
    }

    /// Log in through `POST /api/session`; returns (status, body, cookie).
    async fn login(
        router: &axum::Router,
        did: Option<&str>,
        metadata_did: Option<&str>,
    ) -> (StatusCode, serde_json::Value, String) {
        let mut claims = valid_claims(SUB, Some("alice@example.org"), None);
        claims.did = did.map(str::to_string);
        claims.metadata = metadata_did
            .map(|d| serde_json::json!({ "did": base64::prelude::BASE64_STANDARD.encode(d) }));
        let token = sign(&claims, "test-key");
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/session")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({ "idToken": token }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string())
            .unwrap_or_default();
        let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (
            status,
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
            cookie,
        )
    }

    async fn get(
        router: &axum::Router,
        uri: &str,
        cookie: &str,
    ) -> (StatusCode, String, Option<String>) {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let cache = resp
            .headers()
            .get(header::CACHE_CONTROL)
            .map(|v| v.to_str().unwrap().to_string());
        let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap(), cache)
    }

    async fn mismatch_flag(router: &axum::Router, cookie: &str) -> bool {
        let (status, body, _) = get(router, "/api/me", cookie).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["didClaimMismatch"]
            .as_bool()
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_did_on_account_links_the_claim_and_signs_a_binding() {
        let (state, _tmp, key) = state().await;
        let router = crate::daemon::router(state.clone());

        let (status, _, cookie) = login(&router, None, Some(ALICE_DID)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(account_did(&state, "alice").as_deref(), Some(ALICE_DID));
        assert!(!mismatch_flag(&router, &cookie).await);

        let (status, body, cache) = get(
            &router,
            &format!("/.well-known/kenning/binding/{ALICE_DID}"),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("public, max-age=3600"));
        let record: SignedRecord<OidcBinding> = serde_json::from_str(&body).unwrap();
        kenning::verify_with_key(&record, &key.verifying_key()).unwrap();
        assert_eq!(record.record.body.did, ALICE_DID);
        assert_eq!(record.record.body.issuer, ISSUER);
        assert_eq!(record.record.body.subject, SUB);
        assert_eq!(record.method_id, "astra");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn equal_did_is_a_no_op_and_backfills_the_binding() {
        let (state, _tmp, _key) = state().await;
        set_account_did(&state, "alice", Some(ALICE_DID));
        let router = crate::daemon::router(state.clone());

        let (status, _, cookie) = login(&router, Some(ALICE_DID), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(account_did(&state, "alice").as_deref(), Some(ALICE_DID));
        assert!(!mismatch_flag(&router, &cookie).await);
        let (status, _, _) = get(
            &router,
            &format!("/.well-known/kenning/binding/{ALICE_DID}"),
            "",
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // A second login leaves the stored binding as it was.
        let before: String = identity_bindings::table
            .find(ALICE_DID)
            .select(identity_bindings::signed_json)
            .first(&mut state.db.get().unwrap())
            .unwrap();
        login(&router, Some(ALICE_DID), None).await;
        let after: String = identity_bindings::table
            .find(ALICE_DID)
            .select(identity_bindings::signed_json)
            .first(&mut state.db.get().unwrap())
            .unwrap();
        assert_eq!(before, after);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn different_did_never_relinks_and_reports_a_mismatch() {
        let (state, _tmp, _key) = state().await;
        set_account_did(&state, "alice", Some(ALICE_DID));
        let router = crate::daemon::router(state.clone());

        let (status, _, cookie) = login(&router, Some(OTHER_DID), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(account_did(&state, "alice").as_deref(), Some(ALICE_DID));
        assert!(mismatch_flag(&router, &cookie).await);
        for did in [ALICE_DID, OTHER_DID] {
            let (status, _, _) =
                get(&router, &format!("/.well-known/kenning/binding/{did}"), "").await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{did}");
        }

        // Once the IdP agrees again, the flag clears.
        let (_, _, cookie) = login(&router, Some(ALICE_DID), None).await;
        assert!(!mismatch_flag(&router, &cookie).await);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_claim_changes_nothing() {
        let (state, _tmp, _key) = state().await;
        let router = crate::daemon::router(state.clone());

        let (status, _, cookie) = login(&router, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(account_did(&state, "alice"), None);
        assert!(!mismatch_flag(&router, &cookie).await);
        let bindings: i64 = identity_bindings::table
            .count()
            .get_result(&mut state.db.get().unwrap())
            .unwrap();
        assert_eq!(bindings, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn claimed_did_held_by_another_user_is_not_linked() {
        let (state, _tmp, _key) = state().await;
        set_account_did(&state, "bob", Some(ALICE_DID));
        let router = crate::daemon::router(state.clone());

        let (status, _, _) = login(&router, Some(ALICE_DID), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(account_did(&state, "alice"), None);
        assert_eq!(account_did(&state, "bob").as_deref(), Some(ALICE_DID));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unusable_claims_do_not_block_login() {
        let (state, _tmp, _key) = state().await;
        let router = crate::daemon::router(state.clone());
        // Plain claim and metadata disagree; a did:web is not accepted.
        for (did, meta) in [
            (Some(ALICE_DID), Some(OTHER_DID)),
            (Some("did:web:example.org"), None),
        ] {
            let (status, _, _) = login(&router, did, meta).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(account_did(&state, "alice"), None);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn well_known_rejects_garbage_dids() {
        let (state, _tmp, _key) = state().await;
        let router = crate::daemon::router(state);
        let (status, _, _) = get(&router, "/.well-known/kenning/binding/not-a-did", "").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
