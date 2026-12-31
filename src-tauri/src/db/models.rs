//! Database models for Astra
//!
//! These structs map to the database tables defined in schema.rs

use chrono::NaiveDateTime;
use diesel::prelude::*;
use serde::{Deserialize, Serialize};

use super::schema::*;

// ============================================================================
// User
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = users)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct User {
    pub id: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub image: Option<String>,
    pub username: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub summary: Option<String>,
    pub bio: Option<String>,
    pub description: Option<String>,
    pub metadata: Option<String>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    /// External identity subject (Zitadel `sub`); NULL for desktop-only users.
    pub external_subject: Option<String>,
    /// `owner` or `member` — see `db::tenancy::UserRole`.
    pub role: String,
    /// `active`, `invited`, or `disabled` — see `db::tenancy::UserStatus`.
    pub status: String,
    /// AT Protocol DID (`did:plc:…` / `did:web:…`) records are published
    /// under; NULL until the user links one via `PUT /api/me/did`.
    pub did: Option<String>,
    /// The user's opt-in to being served at `<label>.<base host>`
    /// (`daemon::host`). Off by default.
    pub subdomain_enabled: bool,
    /// Operator-set hostname label that replaces the username; NULL means
    /// "use the username". See `tenancy::set_subdomain_label`.
    pub subdomain_label: Option<String>,
}

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = published_collections)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct PublishedCollection {
    pub id: String,
    pub collection_id: String,
    pub user_id: String,
    pub slug: String,
    /// Collection name snapshot at publish time.
    pub title: String,
    /// `public`, `unlisted` or `circle:<name>` — `kenning::Visibility`
    /// (see `commands::publish::PublishVisibility`).
    pub visibility: String,
    pub published_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub view_count: i32,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = users)]
pub struct NewUser {
    pub id: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub image: Option<String>,
    pub username: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
}

#[derive(Debug, Clone, AsChangeset, Serialize, Deserialize)]
#[diesel(table_name = users)]
pub struct UpdateUser {
    pub email: Option<String>,
    pub name: Option<String>,
    pub image: Option<String>,
    pub username: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub summary: Option<String>,
    pub bio: Option<String>,
    pub description: Option<String>,
    pub metadata: Option<String>,
}

/// A stored kenning `SignedRecord` (see `share::records`), served verbatim.
#[derive(Debug, Clone, Queryable, Selectable, Insertable, Serialize, Deserialize)]
#[diesel(table_name = published_records)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct PublishedRecord {
    /// `at://<did>/<collection>/<rkey>`.
    pub uri: String,
    pub collection_id: String,
    pub user_id: String,
    /// The record NSID (`gallery.astra.collection` / `gallery.astra.image`).
    pub collection: String,
    pub rkey: String,
    pub cid: String,
    /// The exact JSON bytes of the `SignedRecord`.
    pub signed_json: String,
    pub updated_at: NaiveDateTime,
    /// A record of a `circle:` collection: served only after the kith ACL
    /// (`daemon::acl`), never listed, never relayed. The public stub for it
    /// is a separate row with `private = false`.
    pub private: bool,
    /// Position in the change feed (`record_seq`): fresh on every insert
    /// and every re-sign, so `listRecords?since=` can order changes.
    pub seq: i64,
}

/// A removed record, kept so a mirror following the change feed learns of
/// the removal (see `share::records::changes_since`).
#[derive(Debug, Clone, Queryable, Selectable, Insertable, Serialize, Deserialize)]
#[diesel(table_name = record_tombstones)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct RecordTombstone {
    pub seq: i64,
    /// `at://<did>/<collection>/<rkey>` of the record that went away.
    pub uri: String,
    pub user_id: String,
    pub collection: String,
    pub rkey: String,
    /// Whether the removed record was private; then only the viewers in
    /// `grants` are told.
    pub private: bool,
    /// JSON `[[ownerDid, circle], ...]`: who could read the record when it
    /// was removed.
    pub grants: String,
    pub deleted_at: NaiveDateTime,
}

/// Digest of one HoardFS variant rendition, as a `BlobRef` needs it.
#[derive(Debug, Clone, Queryable, Selectable, Insertable, Serialize, Deserialize)]
#[diesel(table_name = blob_digests)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct BlobDigest {
    pub blob_id: String,
    /// `preview` or `thumbnail`.
    pub quality: String,
    /// CIDv1, raw codec, sha2-256 — what the blob `ref.$link` carries.
    pub cid: String,
    pub sha256: String,
    pub size: i64,
    pub mime: String,
    /// HoardFS blob id (blake3) of the bytes this digest was taken from:
    /// the variant blob, or the original when the file has no rendition
    /// at this quality. The freshness check behind `GET /blob/{cid}` and
    /// republish. None on rows written before the column existed.
    pub variant_blob_id: Option<String>,
}

// ============================================================================
// Collection
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = collections)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct Collection {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub description: Option<String>,
    pub visibility: String,
    pub template: Option<String>,
    pub favorite: bool,
    pub tags: Option<String>,
    pub metadata: Option<String>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub archived: bool,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = collections)]
pub struct NewCollection {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub description: Option<String>,
    pub visibility: String,
    pub template: Option<String>,
    pub favorite: bool,
    pub tags: Option<String>,
    pub metadata: Option<String>,
    pub archived: bool,
}

#[derive(Debug, Clone, AsChangeset, Serialize, Deserialize, Default)]
#[diesel(table_name = collections)]
pub struct UpdateCollection {
    pub name: Option<String>,
    pub description: Option<String>,
    pub visibility: Option<String>,
    pub template: Option<String>,
    pub favorite: Option<bool>,
    pub tags: Option<String>,
    pub metadata: Option<String>,
    pub archived: Option<bool>,
}

// ============================================================================
// Image
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = images)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct Image {
    pub id: String,
    pub user_id: String,
    pub collection_id: Option<String>,
    pub filename: String,
    pub url: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub content_type: Option<String>,
    pub favorite: bool,
    pub tags: Option<String>,
    pub visibility: Option<String>,
    pub location: Option<String>,
    pub annotations: Option<String>,
    pub metadata: Option<String>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub thumbnail: Option<String>,
    pub fits_url: Option<String>,
    pub blob_id: Option<String>,
    /// `gallery.astra.image` record key (TID), minted at first signed
    /// publish and reused thereafter; NULL until then.
    pub rkey: Option<String>,
    /// Owner's "keep this out of my library listing" flag. Listing only:
    /// a hidden image stays in its collections and publishes normally.
    pub hidden: bool,
    /// The part of its frame the owner says is the picture: JSON
    /// `{"x","y","w","h"}` in frame pixels (`crate::crop::CropRect`), or
    /// NULL for all of it.
    pub crop_rect: Option<String>,
    /// The version of its picture the image shows (`crate::versions`);
    /// NULL while it has none.
    pub default_version_id: Option<String>,
    /// The owner made that version the default by hand: a refined pass
    /// nobody asked for leaves it alone.
    pub default_pinned: bool,
}

// ============================================================================
// ImageVersion (one kept picture of an image, crate::versions)
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Insertable, Serialize, Deserialize)]
#[diesel(table_name = image_versions)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct ImageVersion {
    pub id: String,
    pub image_id: String,
    pub user_id: String,
    /// 1, 2, 3… within the image.
    pub seq: i32,
    /// `fast`, `processed`, `refined` or `external`.
    pub kind: String,
    pub name: Option<String>,
    pub description: Option<String>,
    /// JSON: the recipe that ran (or the refined pass's record).
    pub recipe: Option<String>,
    /// JSON: provenance that is not a recipe.
    pub params: Option<String>,
    /// The crop the version was made with, as `Image::crop_rect`.
    pub crop_rect: Option<String>,
    /// The version this one was tweaked from.
    pub parent_id: Option<String>,
    /// The blob of the original the version was made from.
    pub source_blob: String,
    pub width: i32,
    pub height: i32,
    pub has_full: bool,
    /// Refined only: the variant of the pass's whole-frame result.
    pub master_key: Option<String>,
    pub created_at: NaiveDateTime,
    /// Refined only: the variant of the linear file the pass stretched
    /// (`versions::linear`). Versions tweaked from one another share it.
    pub linear_key: Option<String>,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = images)]
pub struct NewImage {
    pub id: String,
    pub user_id: String,
    pub collection_id: Option<String>,
    pub filename: String,
    pub url: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub content_type: Option<String>,
    pub favorite: bool,
    pub tags: Option<String>,
    pub visibility: Option<String>,
    pub location: Option<String>,
    pub annotations: Option<String>,
    pub metadata: Option<String>,
    pub thumbnail: Option<String>,
    pub fits_url: Option<String>,
    pub blob_id: Option<String>,
}

// Note: For Insertable, field order doesn't strictly matter as Diesel uses field names,
// but we keep thumbnail at end for consistency with the table schema.

#[derive(Debug, Clone, AsChangeset, Serialize, Deserialize, Default)]
#[diesel(table_name = images)]
pub struct UpdateImage {
    pub collection_id: Option<String>,
    pub filename: Option<String>,
    pub url: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub content_type: Option<String>,
    pub favorite: Option<bool>,
    pub tags: Option<String>,
    pub visibility: Option<String>,
    pub location: Option<String>,
    pub annotations: Option<String>,
    pub metadata: Option<String>,
    pub thumbnail: Option<String>,
    pub fits_url: Option<String>,
    pub blob_id: Option<String>,
    pub hidden: Option<bool>,
}

// ============================================================================
// CollectionImage (Join Table)
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = collection_images)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct CollectionImage {
    pub id: String,
    pub collection_id: String,
    pub image_id: String,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = collection_images)]
pub struct NewCollectionImage {
    pub id: String,
    pub collection_id: String,
    pub image_id: String,
}

// ============================================================================
// ImageComponent (composite image -> the images it is made of)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = image_components)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct ImageComponent {
    pub id: String,
    pub composite_id: String,
    pub component_id: String,
    /// Channel id in the composite's view: H, O, S, L, R, G, B.
    pub channel: String,
    /// Plane of the component that feeds the channel: L (mono), R, G or B.
    pub source_plane: String,
    pub position: i32,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = image_components)]
pub struct NewImageComponent {
    pub id: String,
    pub composite_id: String,
    pub component_id: String,
    pub channel: String,
    pub source_plane: String,
    pub position: i32,
}

// ============================================================================
// AstronomyTodo
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = astronomy_todos)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct AstronomyTodo {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub ra: String,
    pub dec: String,
    pub magnitude: String,
    pub size: String,
    pub object_type: Option<String>,
    pub added_at: String,
    pub completed: bool,
    pub completed_at: Option<String>,
    pub goal_time: Option<String>,
    pub notes: Option<String>,
    pub flagged: bool,
    pub last_updated: Option<String>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub tags: Option<String>,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = astronomy_todos)]
pub struct NewAstronomyTodo {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub ra: String,
    pub dec: String,
    pub magnitude: String,
    pub size: String,
    pub object_type: Option<String>,
    pub added_at: String,
    pub completed: bool,
    pub completed_at: Option<String>,
    pub goal_time: Option<String>,
    pub notes: Option<String>,
    pub flagged: bool,
    pub last_updated: Option<String>,
    pub tags: Option<String>,
}

#[derive(Debug, Clone, AsChangeset, Serialize, Deserialize, Default)]
#[diesel(table_name = astronomy_todos)]
pub struct UpdateAstronomyTodo {
    pub name: Option<String>,
    pub ra: Option<String>,
    pub dec: Option<String>,
    pub magnitude: Option<String>,
    pub size: Option<String>,
    pub object_type: Option<String>,
    pub completed: Option<bool>,
    pub completed_at: Option<String>,
    pub goal_time: Option<String>,
    pub notes: Option<String>,
    pub flagged: Option<bool>,
    pub last_updated: Option<String>,
    pub tags: Option<String>,
}

// ============================================================================
// ObservationSchedule
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = observation_schedules)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct ObservationSchedule {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub description: Option<String>,
    pub scheduled_date: Option<String>,
    pub location: Option<String>,
    pub items: String,
    pub is_active: bool,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub equipment_id: Option<String>,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = observation_schedules)]
pub struct NewObservationSchedule {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub description: Option<String>,
    pub scheduled_date: Option<String>,
    pub location: Option<String>,
    pub items: String,
    pub is_active: bool,
    pub equipment_id: Option<String>,
}

#[derive(Debug, Clone, AsChangeset, Serialize, Deserialize, Default)]
#[diesel(table_name = observation_schedules)]
pub struct UpdateObservationSchedule {
    pub name: Option<String>,
    pub description: Option<String>,
    pub scheduled_date: Option<String>,
    pub location: Option<String>,
    pub items: Option<String>,
    pub is_active: Option<bool>,
    pub equipment_id: Option<String>,
}

/// Schedule item stored as JSON in the items field
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleItem {
    pub id: String,
    pub todo_id: String,
    pub object_name: String,
    pub start_time: String,
    pub end_time: String,
    pub priority: i32,
    pub notes: Option<String>,
    pub completed: bool,
}

// ============================================================================
// AstroObject (catalog cache)
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = astro_objects)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct AstroObject {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub object_type: Option<String>,
    pub seq: Option<i32>,
    pub aliases: Option<String>,
    pub notes: Option<String>,
    pub metadata: Option<String>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = astro_objects)]
pub struct NewAstroObject {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub object_type: Option<String>,
    pub seq: Option<i32>,
    pub aliases: Option<String>,
    pub notes: Option<String>,
    pub metadata: Option<String>,
}

// ============================================================================
// SimbadCache
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = simbad_cache)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct SimbadCache {
    pub id: String,
    pub object_name: String,
    pub data: String,
    pub cached_at: NaiveDateTime,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = simbad_cache)]
pub struct NewSimbadCache {
    pub id: String,
    pub object_name: String,
    pub data: String,
}

// ============================================================================
// ScanRoot - User-curated roots for the unimported-files scan
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = scan_roots)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct ScanRoot {
    pub id: String,
    pub user_id: String,
    pub path: String,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Insertable)]
#[diesel(table_name = scan_roots)]
pub struct NewScanRoot {
    pub id: String,
    pub user_id: String,
    pub path: String,
}

// ============================================================================
// ScannedDirectory - Cache for tracking scanned directories
// ============================================================================

#[derive(Debug, Clone, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = scanned_directories)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct ScannedDirectory {
    pub id: String,
    pub user_id: String,
    pub path: String,
    /// Filesystem modification time as Unix timestamp
    pub fs_modified_at: i64,
    /// When we last scanned this directory (ISO 8601 string)
    pub last_scanned_at: String,
    /// Number of images found in this directory
    pub image_count: i32,
}

#[derive(Debug, Clone, Insertable, Serialize, Deserialize)]
#[diesel(table_name = scanned_directories)]
pub struct NewScannedDirectory {
    pub id: String,
    pub user_id: String,
    pub path: String,
    pub fs_modified_at: i64,
    pub last_scanned_at: String,
    pub image_count: i32,
}

#[derive(Debug, Clone, AsChangeset, Serialize, Deserialize)]
#[diesel(table_name = scanned_directories)]
pub struct UpdateScannedDirectory {
    pub fs_modified_at: Option<i64>,
    pub last_scanned_at: Option<String>,
    pub image_count: Option<i32>,
}
