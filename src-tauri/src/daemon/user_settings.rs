//! Per-user equipment sets and observer locations.
//!
//! These used to live only in browser localStorage, so they were tied to a
//! single browser and never synced. The daemon stores each item as an opaque
//! JSON object owned by the frontend (`EquipmentSet` / `ObserverLocation` in
//! `src/lib/astronomy-utils.tsx`), scoped to the authenticated user:
//!
//!   GET    /api/equipment          → [{ id, ...data }] in creation order
//!   PUT    /api/equipment/{id}     → upsert; body is the item (`id` ignored)
//!   DELETE /api/equipment/{id}     → 204, or 404 if the caller has no such item
//!
//! and the same under `/api/locations`. Ids are client-generated (UUIDs), so
//! PUT is an upsert, and the localStorage import keeps existing ids, which
//! `location.equipmentIds` refers to. Rows are keyed by (user_id, id): another
//! user's ids are invisible, and a PUT with one creates the caller's own row.
//! Which location is active stays a per-device choice in the browser.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use diesel::prelude::*;
use diesel::sql_types::Text;
use serde_json::{Map, Value};

use super::api::{internal, not_found};
use super::auth::AuthedUser;
use super::DaemonState;
use crate::db::DbPool;

/// Upper bound on one stored item. Horizon profiles are the largest part of
/// a location (a few hundred az/alt points); this leaves generous headroom.
pub const MAX_ITEM_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Equipment,
    Location,
}

impl Kind {
    /// Fixed table names. Never derived from request input.
    fn table(self) -> &'static str {
        match self {
            Kind::Equipment => "equipment_sets",
            Kind::Location => "observer_locations",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettingsError {
    Invalid(String),
    Internal(String),
}

#[derive(QueryableByName)]
struct Row {
    #[diesel(sql_type = Text)]
    id: String,
    #[diesel(sql_type = Text)]
    data: String,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Check the body and return the object to store, without its `id`.
fn validate_item(body: Value) -> Result<Map<String, Value>, SettingsError> {
    let Value::Object(mut obj) = body else {
        return Err(SettingsError::Invalid("body must be a JSON object".into()));
    };
    obj.remove("id");
    match obj.get("name") {
        Some(Value::String(name)) if !name.trim().is_empty() => {}
        _ => {
            return Err(SettingsError::Invalid(
                "`name` must be a non-empty string".into(),
            ))
        }
    }
    Ok(obj)
}

fn with_id(id: String, data: &str) -> Result<Value, String> {
    let mut obj: Map<String, Value> = serde_json::from_str(data).map_err(|e| e.to_string())?;
    obj.insert("id".into(), Value::String(id));
    Ok(Value::Object(obj))
}

pub fn list_core(db: &DbPool, user_id: &str, kind: Kind) -> Result<Vec<Value>, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;
    let rows: Vec<Row> = diesel::sql_query(format!(
        "SELECT id, data FROM {} WHERE user_id = ? ORDER BY created_at, id",
        kind.table()
    ))
    .bind::<Text, _>(user_id)
    .load(&mut conn)
    .map_err(|e| e.to_string())?;
    rows.into_iter().map(|r| with_id(r.id, &r.data)).collect()
}

pub fn upsert_core(
    db: &DbPool,
    user_id: &str,
    kind: Kind,
    id: &str,
    body: Value,
) -> Result<Value, SettingsError> {
    if !valid_id(id) {
        return Err(SettingsError::Invalid(
            "id must be 1-64 characters of [A-Za-z0-9_-]".into(),
        ));
    }
    let obj = validate_item(body)?;
    let data = Value::Object(obj).to_string();
    if data.len() > MAX_ITEM_BYTES {
        return Err(SettingsError::Invalid(format!(
            "item exceeds {MAX_ITEM_BYTES} bytes"
        )));
    }
    let now = chrono::Utc::now()
        .naive_utc()
        .format("%Y-%m-%d %H:%M:%S%.6f")
        .to_string();
    let mut conn = db
        .get()
        .map_err(|e| SettingsError::Internal(e.to_string()))?;
    diesel::sql_query(format!(
        "INSERT INTO {} (user_id, id, data, created_at, updated_at) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (user_id, id) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
        kind.table()
    ))
    .bind::<Text, _>(user_id)
    .bind::<Text, _>(id)
    .bind::<Text, _>(&data)
    .bind::<Text, _>(&now)
    .bind::<Text, _>(&now)
    .execute(&mut conn)
    .map_err(|e| SettingsError::Internal(e.to_string()))?;
    with_id(id.to_string(), &data).map_err(SettingsError::Internal)
}

/// Delete the caller's item. `Ok(false)` when they have no such item.
pub fn delete_core(db: &DbPool, user_id: &str, kind: Kind, id: &str) -> Result<bool, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;
    let n = diesel::sql_query(format!(
        "DELETE FROM {} WHERE user_id = ? AND id = ?",
        kind.table()
    ))
    .bind::<Text, _>(user_id)
    .bind::<Text, _>(id)
    .execute(&mut conn)
    .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

async fn list(state: Arc<DaemonState>, user: AuthedUser, kind: Kind) -> Response {
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || list_core(&db, &user.user_id, kind)).await {
        Ok(Ok(items)) => Json(items).into_response(),
        Ok(Err(e)) => internal("list user settings", e),
        Err(e) => internal("list user settings task", e.to_string()),
    }
}

async fn upsert(
    state: Arc<DaemonState>,
    user: AuthedUser,
    kind: Kind,
    id: String,
    body: Value,
) -> Response {
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || upsert_core(&db, &user.user_id, kind, &id, body))
        .await
    {
        Ok(Ok(item)) => Json(item).into_response(),
        Ok(Err(SettingsError::Invalid(msg))) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response(),
        Ok(Err(SettingsError::Internal(e))) => internal("upsert user settings", e),
        Err(e) => internal("upsert user settings task", e.to_string()),
    }
}

async fn delete(state: Arc<DaemonState>, user: AuthedUser, kind: Kind, id: String) -> Response {
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || delete_core(&db, &user.user_id, kind, &id)).await {
        Ok(Ok(true)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Ok(false)) => not_found(),
        Ok(Err(e)) => internal("delete user settings", e),
        Err(e) => internal("delete user settings task", e.to_string()),
    }
}

pub async fn list_equipment(State(s): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    list(s, user, Kind::Equipment).await
}

pub async fn put_equipment(
    State(s): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    upsert(s, user, Kind::Equipment, id, body).await
}

pub async fn delete_equipment(
    State(s): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    delete(s, user, Kind::Equipment, id).await
}

pub async fn list_locations(State(s): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    list(s, user, Kind::Location).await
}

pub async fn put_location(
    State(s): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    upsert(s, user, Kind::Location, id, body).await
}

pub async fn delete_location(
    State(s): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    delete(s, user, Kind::Location, id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::auth::mint_token;
    use crate::db::test_support::{insert_user, test_pool};
    use axum::body::to_bytes;
    use axum::http::header;
    use serde_json::json;
    use std::sync::Mutex;
    use tower::ServiceExt;

    async fn state_with_users() -> (Arc<DaemonState>, tempfile::TempDir, String, String) {
        let tmp = tempfile::tempdir().unwrap();
        let db = test_pool();
        insert_user(&db, "alice");
        insert_user(&db, "bob");
        let hfs = hoardfs_volume::HoardFs::init(&tmp.path().join("hoardfs"))
            .await
            .unwrap();
        let alice = mint_token(&db, "alice", "t").unwrap().token;
        let bob = mint_token(&db, "bob", "t").unwrap().token;
        let state = Arc::new(DaemonState {
            db,
            hoardfs: Arc::new(Mutex::new(hfs)),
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
        (state, tmp, alice, bob)
    }

    async fn send(
        router: &axum::Router,
        token: Option<&str>,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = axum::http::Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        let body = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                axum::body::Body::from(v.to_string())
            }
            None => axum::body::Body::empty(),
        };
        let resp = router
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    fn seestar() -> Value {
        json!({
            "name": "Seestar S50",
            "telescope": { "name": "Seestar S50", "aperture": 50, "focalLength": 250 },
            "camera": { "name": "IMX462", "pixelSize": 2.9 },
            "filters": [{ "name": "Duo-band", "type": "Narrowband" }]
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn equipment_roundtrip_update_and_delete() {
        let (state, _tmp, alice, _bob) = state_with_users().await;
        let router = crate::daemon::router(state);

        let (s, list) = send(&router, Some(&alice), "GET", "/api/equipment", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(list, json!([]));

        let (s, item) = send(
            &router,
            Some(&alice),
            "PUT",
            "/api/equipment/eq-1",
            Some(seestar()),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(item["id"], "eq-1");
        assert_eq!(item["filters"][0]["name"], "Duo-band");

        let mut second = seestar();
        second["name"] = json!("Redcat 51");
        // A body id never overrides the path id.
        second["id"] = json!("something-else");
        send(
            &router,
            Some(&alice),
            "PUT",
            "/api/equipment/eq-2",
            Some(second),
        )
        .await;

        let mut renamed = seestar();
        renamed["name"] = json!("Seestar (home)");
        let (s, _) = send(
            &router,
            Some(&alice),
            "PUT",
            "/api/equipment/eq-1",
            Some(renamed),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        let (_, list) = send(&router, Some(&alice), "GET", "/api/equipment", None).await;
        let names: Vec<_> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].clone())
            .collect();
        // Creation order is kept across updates.
        assert_eq!(names, vec![json!("Seestar (home)"), json!("Redcat 51")]);
        assert_eq!(list[1]["id"], "eq-2");

        let (s, _) = send(&router, Some(&alice), "DELETE", "/api/equipment/eq-1", None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, _) = send(&router, Some(&alice), "DELETE", "/api/equipment/eq-1", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (_, list) = send(&router, Some(&alice), "GET", "/api/equipment", None).await;
        assert_eq!(list.as_array().unwrap().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn locations_keep_horizon_and_equipment_refs() {
        let (state, _tmp, alice, _bob) = state_with_users().await;
        let router = crate::daemon::router(state);
        let loc = json!({
            "name": "Backyard",
            "latitude": 30.27,
            "longitude": -97.74,
            "equipmentIds": ["eq-1"],
            "horizon": { "points": [{ "azimuth": 0, "altitude": 15 }, { "azimuth": 180, "altitude": 22.5 }] }
        });
        let (s, _) = send(
            &router,
            Some(&alice),
            "PUT",
            "/api/locations/loc-1",
            Some(loc.clone()),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, list) = send(&router, Some(&alice), "GET", "/api/locations", None).await;
        let mut expected = loc;
        expected["id"] = json!("loc-1");
        assert_eq!(list, json!([expected]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rejects_invalid_items() {
        let (state, _tmp, alice, _bob) = state_with_users().await;
        let router = crate::daemon::router(state);
        let big = "x".repeat(MAX_ITEM_BYTES + 1);
        let cases: Vec<(&str, Value)> = vec![
            ("/api/equipment/eq-1", json!(["not", "an", "object"])),
            ("/api/equipment/eq-1", json!({ "telescope": {} })),
            ("/api/equipment/eq-1", json!({ "name": "  " })),
            ("/api/equipment/bad%20id", seestar()),
            (
                "/api/locations/loc-1",
                json!({ "name": "Big", "notes": big }),
            ),
        ];
        for (uri, body) in cases {
            let (s, _) = send(&router, Some(&alice), "PUT", uri, Some(body)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "PUT {uri}");
        }
        let (_, list) = send(&router, Some(&alice), "GET", "/api/equipment", None).await;
        assert_eq!(list, json!([]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn requires_authentication() {
        let (state, _tmp, _alice, _bob) = state_with_users().await;
        let router = crate::daemon::router(state);
        for (method, uri, body) in [
            ("GET", "/api/equipment", None),
            ("PUT", "/api/equipment/eq-1", Some(seestar())),
            ("DELETE", "/api/locations/loc-1", None),
        ] {
            let (s, _) = send(&router, None, method, uri, body).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_user_isolation() {
        let (state, _tmp, alice, bob) = state_with_users().await;
        let router = crate::daemon::router(state);
        send(
            &router,
            Some(&alice),
            "PUT",
            "/api/equipment/eq-1",
            Some(seestar()),
        )
        .await;
        let loc = json!({ "name": "Dark site", "latitude": 31.0, "longitude": -103.0 });
        send(
            &router,
            Some(&alice),
            "PUT",
            "/api/locations/loc-1",
            Some(loc),
        )
        .await;

        // Bob sees none of alice's items.
        for uri in ["/api/equipment", "/api/locations"] {
            let (s, list) = send(&router, Some(&bob), "GET", uri, None).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(list, json!([]), "GET {uri} as bob");
        }
        // Deleting alice's ids is a 404 for bob and removes nothing.
        for uri in ["/api/equipment/eq-1", "/api/locations/loc-1"] {
            let (s, _) = send(&router, Some(&bob), "DELETE", uri, None).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "DELETE {uri} as bob");
        }
        // Writing to the same id creates bob's own row; alice's is untouched.
        let hijack = json!({ "name": "hijacked" });
        let (s, _) = send(
            &router,
            Some(&bob),
            "PUT",
            "/api/equipment/eq-1",
            Some(hijack),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, alices) = send(&router, Some(&alice), "GET", "/api/equipment", None).await;
        assert_eq!(alices[0]["name"], "Seestar S50");
        let (_, alice_locs) = send(&router, Some(&alice), "GET", "/api/locations", None).await;
        assert_eq!(alice_locs[0]["name"], "Dark site");
        let (_, bobs) = send(&router, Some(&bob), "GET", "/api/equipment", None).await;
        assert_eq!(bobs.as_array().unwrap().len(), 1);
        assert_eq!(bobs[0]["name"], "hijacked");
    }
}
