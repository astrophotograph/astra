//! Server-side publish model: a user's collection is public, unlisted or
//! shared with a kith circle at `@username/slug`, recorded in
//! `published_collections` daemon state — replacing the Cloudflare worker's
//! `shares/{id}` + `user-shares/` KV records.
//!
//! Core fns only (no Tauri wrappers yet — the desktop publish flow moves to
//! daemon push in a later leaf). The daemon exposes these under
//! `/api/collections/{id}/publish`; `resolve_public_collection` is what the
//! public gallery page calls.
//!
//! # Visibility and access
//!
//! `published_collections.visibility` holds a [`kenning::Visibility`]
//! string: `public`, `unlisted` or `circle:<name>`. The first two are
//! served to anyone (listing differs); a `circle:` collection is served
//! only to its owner and to members of that kith circle, decided per
//! request by `daemon::acl` from the [`Access`] value the helpers here
//! compute from the database. Nothing in this module talks to kith; it
//! only says *which* circles would grant access.

use diesel::prelude::*;
use serde::Serialize;

use super::collections::fetch_owned_collection;
use crate::daemon::host::{self, HostConfig, UrlStyle};
use crate::db::models::{Collection, Image, PublishedCollection};
use crate::db::repository;
use crate::db::schema::{collection_images, collections, images, published_collections, users};
use crate::db::DbPool;

/// Who may see a published collection. This is kenning's host visibility
/// vocabulary (`public` | `unlisted` | `circle:<name>`), serialized as that
/// string; it is what `published_collections.visibility` stores and what
/// the publish API accepts (`"visibility": "circle:family"`).
pub type PublishVisibility = kenning::private::Visibility;

/// `published_collections.visibility` spellings of the two public values,
/// for SQL filters.
pub const PUBLIC: &str = "public";
pub const UNLISTED: &str = "unlisted";

/// One kith circle that would grant access to some content: the owner's
/// DID and the circle name (`circle:<name>` edge from owner to viewer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CircleGrant {
    pub owner_did: String,
    pub circle: String,
}

/// What it takes to see a piece of published content, as computed from the
/// database (no kith lookup yet — `daemon::acl::allowed` does that).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// Referenced by at least one public or unlisted publish: anyone.
    Public,
    /// Referenced only by circle publishes: a member of any listed circle,
    /// or the owner. Empty → nobody (an owner without a DID cannot have
    /// circle galleries, see [`publish_collection_core`], so this is only
    /// defensive).
    Circles(Vec<CircleGrant>),
}

impl Access {
    pub fn is_public(&self) -> bool {
        matches!(self, Self::Public)
    }
}

/// The access rule of one publish record.
pub fn access_for_published(
    conn: &mut SqliteConnection,
    published: &PublishedCollection,
) -> Result<Access, String> {
    let visibility: PublishVisibility = published
        .visibility
        .parse()
        .map_err(|e| format!("publish {} visibility: {e}", published.id))?;
    match visibility.circle_name() {
        None => Ok(Access::Public),
        Some(circle) => {
            let grants = crate::share::records::user_did(conn, &published.user_id)?
                .map(|owner_did| CircleGrant {
                    owner_did,
                    circle: circle.to_string(),
                })
                .into_iter()
                .collect();
            Ok(Access::Circles(grants))
        }
    }
}

/// The access rule of an image: public if any public/unlisted published
/// collection of its owner contains it, else the union of the circles of
/// the circle collections that do. `Circles(vec![])` when it is in no
/// published collection at all.
pub fn access_for_image(conn: &mut SqliteConnection, image: &Image) -> Result<Access, String> {
    let member_of = collection_images::table
        .filter(collection_images::image_id.eq(&image.id))
        .select(collection_images::collection_id);
    let publishes: Vec<PublishedCollection> = published_collections::table
        .filter(published_collections::user_id.eq(&image.user_id))
        .filter(published_collections::collection_id.eq_any(member_of))
        .order(published_collections::published_at.asc())
        .load(conn)
        .map_err(|e| e.to_string())?;
    let mut grants = Vec::new();
    for published in &publishes {
        match access_for_published(conn, published)? {
            Access::Public => return Ok(Access::Public),
            Access::Circles(more) => grants.extend(more),
        }
    }
    grants.dedup();
    Ok(Access::Circles(grants))
}

/// Whether a public or unlisted published collection of the image's owner
/// contains the image — the record-level twin of the blob rule: such an
/// image's signed record is public even when a circle collection also
/// carries it.
pub fn image_in_public_collection(
    conn: &mut SqliteConnection,
    image: &Image,
) -> Result<bool, String> {
    let member_of = collection_images::table
        .filter(collection_images::image_id.eq(&image.id))
        .select(collection_images::collection_id);
    let n: i64 = published_collections::table
        .filter(published_collections::user_id.eq(&image.user_id))
        .filter(published_collections::visibility.eq_any([PUBLIC, UNLISTED]))
        .filter(published_collections::collection_id.eq_any(member_of))
        .count()
        .get_result(conn)
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

/// Slug rules identical to the legacy worker publish path (`share.rs`), so
/// pre-pivot gallery URLs keep their slugs: lowercase, non-alphanumeric →
/// `-`, runs collapsed, ends trimmed.
pub fn slugify(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Error prefix of [`publish_collection_core`] when a `circle:` visibility
/// is requested by a user without a linked DID (a 400, not a 500).
pub const CIRCLE_NEEDS_DID: &str = "circle visibility requires a linked DID";

/// Publish a collection (idempotent upsert). First publish picks a
/// collision-safe slug from the collection name (or `slug_override`);
/// re-publishing keeps the existing slug stable and refreshes title,
/// visibility, and `updated_at`. `circle:<name>` requires the owner to have
/// a DID ([`CIRCLE_NEEDS_DID`]).
pub fn publish_collection_core(
    db: &DbPool,
    user_id: &str,
    collection_id: &str,
    visibility: PublishVisibility,
    slug_override: Option<&str>,
) -> Result<PublishedCollection, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;

    let collection = fetch_owned_collection(&mut conn, user_id, collection_id)?
        .ok_or_else(|| format!("Collection not found: {collection_id}"))?;

    // A circle gallery is private records + a public stub under the
    // owner's DID, and its ACL compares DIDs; without one there is nothing
    // to gate on. Callers map this prefix to 400.
    if visibility.is_private() && crate::share::records::user_did(&mut conn, user_id)?.is_none() {
        return Err(format!(
            "{CIRCLE_NEEDS_DID}: link one with PUT /api/me/did before publishing '{}' as {visibility}",
            collection.name
        ));
    }
    let visibility = visibility.to_string();

    let existing: Option<PublishedCollection> = published_collections::table
        .filter(published_collections::collection_id.eq(collection_id))
        .first(&mut conn)
        .optional()
        .map_err(|e| e.to_string())?;

    if let Some(existing) = existing {
        diesel::update(published_collections::table.find(&existing.id))
            .set((
                published_collections::title.eq(&collection.name),
                published_collections::visibility.eq(&visibility),
                published_collections::updated_at.eq(chrono::Utc::now().naive_utc()),
            ))
            .execute(&mut conn)
            .map_err(|e| e.to_string())?;
        return published_collections::table
            .find(&existing.id)
            .first(&mut conn)
            .map_err(|e| e.to_string());
    }

    let base = {
        let s = slugify(slug_override.unwrap_or(&collection.name));
        if s.is_empty() {
            "collection".to_string()
        } else {
            s
        }
    };
    let mut slug = base.clone();
    let mut n = 1;
    loop {
        let taken: i64 = published_collections::table
            .filter(published_collections::user_id.eq(user_id))
            .filter(published_collections::slug.eq(&slug))
            .count()
            .get_result(&mut conn)
            .map_err(|e| e.to_string())?;
        if taken == 0 {
            break;
        }
        n += 1;
        slug = format!("{base}-{n}");
    }

    let id = uuid::Uuid::new_v4().to_string();
    diesel::insert_into(published_collections::table)
        .values((
            published_collections::id.eq(&id),
            published_collections::collection_id.eq(collection_id),
            published_collections::user_id.eq(user_id),
            published_collections::slug.eq(&slug),
            published_collections::title.eq(&collection.name),
            published_collections::visibility.eq(&visibility),
        ))
        .execute(&mut conn)
        .map_err(|e| e.to_string())?;

    published_collections::table
        .find(&id)
        .first(&mut conn)
        .map_err(|e| e.to_string())
}

/// Remove the publish record. Returns false when the collection isn't the
/// caller's or isn't published.
pub fn unpublish_collection_core(
    db: &DbPool,
    user_id: &str,
    collection_id: &str,
) -> Result<bool, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;

    if fetch_owned_collection(&mut conn, user_id, collection_id)?.is_none() {
        return Ok(false);
    }

    // Signed records go with the publish record (same transaction), so a
    // gallery never lingers as records after its URL is gone.
    conn.transaction::<bool, diesel::result::Error, _>(|conn| {
        crate::share::records::delete_records_for_collection(conn, collection_id)?;
        diesel::delete(
            published_collections::table
                .filter(published_collections::collection_id.eq(collection_id))
                .filter(published_collections::user_id.eq(user_id)),
        )
        .execute(conn)
        .map(|n| n > 0)
    })
    .map_err(|e| e.to_string())
}

pub fn get_publish_status_core(
    db: &DbPool,
    user_id: &str,
    collection_id: &str,
) -> Result<Option<PublishedCollection>, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;

    if fetch_owned_collection(&mut conn, user_id, collection_id)?.is_none() {
        return Ok(None);
    }

    published_collections::table
        .filter(published_collections::collection_id.eq(collection_id))
        .first(&mut conn)
        .optional()
        .map_err(|e| e.to_string())
}

/// Every gallery that *could* appear on a profile page, newest first:
/// public ones plus `circle:` ones. Unlisted never lists. The caller runs
/// the ACL on each circle row (`daemon::acl`) before showing it; anonymous
/// viewers end up with exactly the public ones.
pub fn list_listable_for_user_core(
    db: &DbPool,
    username: &str,
) -> Result<Vec<(PublishedCollection, Access)>, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;

    let Some(user_id) = user_id_for_username(&mut conn, username)? else {
        return Ok(Vec::new());
    };

    let rows: Vec<PublishedCollection> = published_collections::table
        .filter(published_collections::user_id.eq(&user_id))
        .filter(published_collections::visibility.ne(UNLISTED))
        .order(published_collections::published_at.desc())
        .load(&mut conn)
        .map_err(|e| e.to_string())?;
    rows.into_iter()
        .map(|row| {
            let access = access_for_published(&mut conn, &row)?;
            Ok((row, access))
        })
        .collect()
}

/// A recent public gallery for the landing-page discovery strip.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentGallery {
    pub username: String,
    pub slug: String,
    pub title: String,
    /// RFC 3339 timestamp of first publish.
    pub published_at: String,
    pub image_count: i64,
    /// Public path to the cover thumbnail, or None for an empty collection.
    pub thumb_url: Option<String>,
    /// Where to link the gallery: the absolute URL on the owner's own host
    /// (`https://<label>.<base>/<slug>`) when they have switched their
    /// subdomain on, otherwise the site-relative `/@<username>/<slug>`.
    pub url: String,
}

/// The most recently published PUBLIC galleries across all users, newest
/// first. Unlisted galleries never appear (their URL is the only capability),
/// and a gallery whose owner has no username is skipped — its `@handle` link
/// would 404. `limit` caps the strip.
///
/// `hosts` decides each entry's `url`: with an inert config (no public
/// URL) every gallery is linked by its path.
pub fn list_recent_public_core(
    db: &DbPool,
    limit: i64,
    offset: i64,
    hosts: &HostConfig,
) -> Result<Vec<RecentGallery>, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;

    let records: Vec<PublishedCollection> = published_collections::table
        .filter(published_collections::visibility.eq(PUBLIC))
        .order(published_collections::published_at.desc())
        .limit(limit)
        .offset(offset)
        .load(&mut conn)
        .map_err(|e| e.to_string())?;

    let mut out = Vec::with_capacity(records.len());
    for record in records {
        let username: Option<String> = users::table
            .find(&record.user_id)
            .select(users::username)
            .first::<Option<String>>(&mut conn)
            .optional()
            .map_err(|e| e.to_string())?
            .flatten();
        let Some(username) = username else { continue };

        let cover = repository::get_collection_cover_image_id(&mut conn, &record.collection_id)
            .map_err(|e| e.to_string())?;
        let image_count =
            repository::count_visible_images_in_collection(&mut conn, &record.collection_id)
                .map_err(|e| e.to_string())?;

        let thumb_url = cover
            .as_ref()
            .map(|id| format!("/@{}/{}/thumbs/{}.jpg", username, record.slug, id));

        // Everything listed here is public, so the owner's host can serve
        // it; a slug that host keeps for itself stays on the path URL.
        let url = host::advertised_subdomain(&mut conn, &record.user_id)?
            .and_then(|label| hosts.subdomain_gallery_url(&label, &record.slug))
            .unwrap_or_else(|| host::gallery_path(&UrlStyle::Path, &username, &record.slug));

        out.push(RecentGallery {
            url,
            username,
            slug: record.slug,
            title: record.title,
            published_at: record.published_at.and_utc().to_rfc3339(),
            image_count,
            thumb_url,
        });
    }

    Ok(out)
}

/// Resolve `@username/slug` to the publish record and its collection.
/// Unlisted galleries resolve too — the URL is the capability. Circle
/// galleries resolve as well: the caller MUST run the ACL
/// ([`access_for_published`] + `daemon::acl::allowed`) before serving
/// anything, and 404 on denial.
pub fn resolve_public_collection(
    db: &DbPool,
    username: &str,
    slug: &str,
) -> Result<Option<(PublishedCollection, Collection)>, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;

    let Some(user_id) = user_id_for_username(&mut conn, username)? else {
        return Ok(None);
    };

    let record: Option<PublishedCollection> = published_collections::table
        .filter(published_collections::user_id.eq(&user_id))
        .filter(published_collections::slug.eq(slug))
        .first(&mut conn)
        .optional()
        .map_err(|e| e.to_string())?;

    let Some(record) = record else {
        return Ok(None);
    };

    let collection: Option<Collection> = collections::table
        .find(&record.collection_id)
        .first(&mut conn)
        .optional()
        .map_err(|e| e.to_string())?;

    Ok(collection.map(|c| (record, c)))
}

/// Resolve a content-addressed blob id to an image row whose bytes may be
/// served, plus the [`Access`] rule for them: the image must be a member of
/// at least one collection that has a `published_collections` row owned by
/// the image's owner. Public or unlisted → `Access::Public` (the URL is the
/// capability either way; unlisted blobs serve to anyone with the CID).
/// Circle-only → `Access::Circles` for the gate in `daemon::acl` to decide
/// per viewer. This is the gate for the bare `/blob/{blob_id}` route:
/// bytes become fetchable by hash exactly when a collection containing
/// them is published, and stop being so when the last such publish record
/// is deleted.
///
/// Several image rows can share one blob (the same file imported twice);
/// any one of them being published proves the bytes are public, and the
/// bytes are identical by construction. Rows are visited oldest-first so
/// the served row (and thus the ETag) is stable across requests; a public
/// row wins over a circle-only one. `None` → the caller 404s, whether the
/// id is unknown or merely unpublished.
pub fn published_image_for_blob(
    conn: &mut SqliteConnection,
    blob_id: &str,
) -> Result<Option<(Image, Access)>, String> {
    let candidates: Vec<Image> = images::table
        .filter(images::blob_id.eq(blob_id))
        .order((images::created_at.asc(), images::id.asc()))
        .load(conn)
        .map_err(|e| e.to_string())?;

    let mut circle_only: Option<(Image, Access)> = None;
    for image in candidates {
        match access_for_image(conn, &image)? {
            Access::Public => return Ok(Some((image, Access::Public))),
            Access::Circles(grants) if grants.is_empty() => {}
            access => {
                if circle_only.is_none() {
                    circle_only = Some((image, access));
                }
            }
        }
    }
    Ok(circle_only)
}

pub(crate) fn user_id_for_username(
    conn: &mut SqliteConnection,
    username: &str,
) -> Result<Option<String>, String> {
    users::table
        .filter(users::username.eq(username))
        .select(users::id)
        .first(conn)
        .optional()
        .map_err(|e| e.to_string())
}

/// One-shot backfill of the desktop's legacy metadata-embedded publish state
/// (`collections.metadata.share`, written by the Cloudflare-worker flow)
/// into `published_collections` rows. Idempotent: collections that already
/// have a publish record are skipped. Returns how many rows were created.
pub fn migrate_legacy_publish_metadata(db: &DbPool) -> Result<usize, String> {
    let mut conn = db.get().map_err(|e| e.to_string())?;

    let candidates: Vec<Collection> = collections::table
        .filter(collections::metadata.like("%\"share\"%"))
        .load(&mut conn)
        .map_err(|e| e.to_string())?;

    let mut created = 0;
    for collection in candidates {
        let Some(share) = collection
            .metadata
            .as_ref()
            .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
            .and_then(|v| v.get("share").cloned())
        else {
            continue;
        };

        let already: i64 = published_collections::table
            .filter(published_collections::collection_id.eq(&collection.id))
            .count()
            .get_result(&mut conn)
            .map_err(|e| e.to_string())?;
        if already > 0 {
            continue;
        }

        // Slug: last path segment of the legacy public URL, else re-slugify.
        let slug = share
            .get("publicUrl")
            .and_then(|u| u.as_str())
            .and_then(|u| u.trim_end_matches('/').rsplit('/').next())
            .map(str::to_string)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slugify(&collection.name));

        let published_at = share
            .get("publishedAt")
            .and_then(|t| t.as_str())
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.naive_utc())
            .unwrap_or_else(|| chrono::Utc::now().naive_utc());

        diesel::insert_into(published_collections::table)
            .values((
                published_collections::id.eq(uuid::Uuid::new_v4().to_string()),
                published_collections::collection_id.eq(&collection.id),
                published_collections::user_id.eq(&collection.user_id),
                published_collections::slug.eq(&slug),
                published_collections::title.eq(&collection.name),
                published_collections::visibility.eq(PUBLIC),
                published_collections::published_at.eq(published_at),
            ))
            .execute(&mut conn)
            .map_err(|e| format!("backfill publish for '{}': {e}", collection.name))?;
        log::info!(
            "migrated legacy publish record: '{}' (user {}) → slug '{slug}'",
            collection.name,
            collection.user_id
        );
        created += 1;
    }

    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::collections::{create_collection_core, CreateCollectionInput};
    use crate::db::test_support::{insert_user, test_pool};

    fn user_with_handle(db: &DbPool, id: &str, handle: &str) {
        insert_user(db, id);
        diesel::update(users::table.find(id))
            .set(users::username.eq(Some(handle)))
            .execute(&mut db.get().unwrap())
            .unwrap();
    }

    fn make_collection(db: &DbPool, user: &str, name: &str) -> Collection {
        create_collection_core(
            db,
            user,
            CreateCollectionInput {
                name: name.to_string(),
                description: None,
                visibility: None,
                template: None,
                tags: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn publish_resolve_unpublish_round_trip() {
        let db = test_pool();
        user_with_handle(&db, "alice", "aliceh");
        let c = make_collection(&db, "alice", "My Nebulae!");

        let record =
            publish_collection_core(&db, "alice", &c.id, PublishVisibility::Public, None).unwrap();
        assert_eq!(record.slug, "my-nebulae");
        assert_eq!(record.title, "My Nebulae!");

        let (resolved, collection) = resolve_public_collection(&db, "aliceh", "my-nebulae")
            .unwrap()
            .unwrap();
        assert_eq!(resolved.id, record.id);
        assert_eq!(collection.id, c.id);

        // Status visible to the owner; republish keeps the slug stable.
        assert!(get_publish_status_core(&db, "alice", &c.id)
            .unwrap()
            .is_some());
        let again = publish_collection_core(&db, "alice", &c.id, PublishVisibility::Unlisted, None)
            .unwrap();
        assert_eq!(again.id, record.id);
        assert_eq!(again.slug, "my-nebulae");
        assert_eq!(again.visibility, "unlisted");

        assert!(unpublish_collection_core(&db, "alice", &c.id).unwrap());
        assert!(resolve_public_collection(&db, "aliceh", "my-nebulae")
            .unwrap()
            .is_none());
        assert!(!unpublish_collection_core(&db, "alice", &c.id).unwrap());

        // Cross-user: bob can't publish or unpublish alice's collection.
        insert_user(&db, "bob");
        assert!(
            publish_collection_core(&db, "bob", &c.id, PublishVisibility::Public, None).is_err()
        );
        assert!(!unpublish_collection_core(&db, "bob", &c.id).unwrap());
    }

    #[test]
    fn slugs_are_collision_safe_per_user() {
        let db = test_pool();
        user_with_handle(&db, "alice", "aliceh");
        user_with_handle(&db, "bob", "bobh");

        let c1 = make_collection(&db, "alice", "Orion");
        let c2 = make_collection(&db, "alice", "Orion");
        let c3 = make_collection(&db, "bob", "Orion");

        let s1 =
            publish_collection_core(&db, "alice", &c1.id, PublishVisibility::Public, None).unwrap();
        let s2 =
            publish_collection_core(&db, "alice", &c2.id, PublishVisibility::Public, None).unwrap();
        // Same slug is fine for a different user.
        let s3 =
            publish_collection_core(&db, "bob", &c3.id, PublishVisibility::Public, None).unwrap();
        assert_eq!(s1.slug, "orion");
        assert_eq!(s2.slug, "orion-2");
        assert_eq!(s3.slug, "orion");
    }

    #[test]
    fn unlisted_resolves_but_is_not_listed() {
        let db = test_pool();
        user_with_handle(&db, "alice", "aliceh");
        let pub_c = make_collection(&db, "alice", "Showcase");
        let unl_c = make_collection(&db, "alice", "Drafts");

        publish_collection_core(&db, "alice", &pub_c.id, PublishVisibility::Public, None).unwrap();
        publish_collection_core(&db, "alice", &unl_c.id, PublishVisibility::Unlisted, None)
            .unwrap();

        let listed = list_listable_for_user_core(&db, "aliceh").unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0.slug, "showcase");
        assert_eq!(listed[0].1, Access::Public);

        // The unlisted URL still works — the link is the capability.
        assert!(resolve_public_collection(&db, "aliceh", "drafts")
            .unwrap()
            .is_some());
        // Unknown profile resolves to nothing.
        assert!(list_listable_for_user_core(&db, "ghost")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn recent_public_lists_across_users_newest_first() {
        use crate::commands::images::{
            add_image_to_collection_core, create_image_core, CreateImageInput,
        };

        let db = test_pool();
        user_with_handle(&db, "alice", "aliceh");
        user_with_handle(&db, "bob", "bobh");

        // A cover image only on alice's public gallery.
        let alice_pub = make_collection(&db, "alice", "Andromeda");
        let img = create_image_core(
            &db,
            "alice",
            CreateImageInput {
                collection_id: None,
                filename: "m31.png".to_string(),
                url: None,
                summary: None,
                description: None,
                content_type: Some("image/png".to_string()),
                tags: None,
                visibility: None,
                location: None,
                annotations: None,
                metadata: None,
                thumbnail: None,
            },
        )
        .unwrap();
        add_image_to_collection_core(&db, "alice", &img.id, &alice_pub.id).unwrap();

        let bob_pub = make_collection(&db, "bob", "Orion");
        let alice_unlisted = make_collection(&db, "alice", "Drafts");

        let a =
            publish_collection_core(&db, "alice", &alice_pub.id, PublishVisibility::Public, None)
                .unwrap();
        let b = publish_collection_core(&db, "bob", &bob_pub.id, PublishVisibility::Public, None)
            .unwrap();
        publish_collection_core(
            &db,
            "alice",
            &alice_unlisted.id,
            PublishVisibility::Unlisted,
            None,
        )
        .unwrap();

        // Publishes share a `published_at` instant, so pin distinct times to
        // test the `desc` ordering deterministically: bob newer than alice.
        let older = chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let newer = chrono::NaiveDate::from_ymd_opt(2026, 2, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let mut conn = db.get().unwrap();
        diesel::update(published_collections::table.find(&a.id))
            .set(published_collections::published_at.eq(older))
            .execute(&mut conn)
            .unwrap();
        diesel::update(published_collections::table.find(&b.id))
            .set(published_collections::published_at.eq(newer))
            .execute(&mut conn)
            .unwrap();
        drop(conn);

        let inert = HostConfig::default();
        let recent = list_recent_public_core(&db, 10, 0, &inert).unwrap();
        // Both public galleries, unlisted excluded, newest (bob) first.
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].username, "bobh");
        assert_eq!(recent[0].slug, "orion");
        assert_eq!(recent[0].image_count, 0);
        assert!(recent[0].thumb_url.is_none());

        assert_eq!(recent[1].username, "aliceh");
        assert_eq!(recent[1].slug, "andromeda");
        assert_eq!(recent[1].image_count, 1);
        assert_eq!(
            recent[1].thumb_url.as_deref(),
            Some(format!("/@aliceh/andromeda/thumbs/{}.jpg", img.id).as_str())
        );

        // The limit caps the strip; offset pages past newer entries.
        assert_eq!(list_recent_public_core(&db, 1, 0, &inert).unwrap().len(), 1);
        let page2 = list_recent_public_core(&db, 10, 1, &inert).unwrap();
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[0].username, "aliceh");

        // Links: by path for everyone until an owner switches their
        // subdomain on, then that owner's galleries are linked on their
        // host. Thumbnails stay where they were.
        let urls = |hosts: &HostConfig| -> Vec<String> {
            list_recent_public_core(&db, 10, 0, hosts)
                .unwrap()
                .into_iter()
                .map(|g| g.url)
                .collect()
        };
        let set_subdomain = |user: &str, enabled: bool, label: Option<&str>| {
            diesel::update(users::table.find(user))
                .set((
                    users::subdomain_enabled.eq(enabled),
                    users::subdomain_label.eq(label),
                ))
                .execute(&mut db.get().unwrap())
                .unwrap();
        };
        let hosts = HostConfig::new(Some("https://astra.test/"));
        assert_eq!(urls(&inert), ["/@bobh/orion", "/@aliceh/andromeda"]);
        assert_eq!(urls(&hosts), ["/@bobh/orion", "/@aliceh/andromeda"]);

        set_subdomain("alice", true, None);
        assert_eq!(
            urls(&hosts),
            ["/@bobh/orion", "https://aliceh.astra.test/andromeda"]
        );
        // No base host to hang a subdomain off: paths, whatever the opt-in.
        assert_eq!(urls(&inert), ["/@bobh/orion", "/@aliceh/andromeda"]);

        // A custom label names the host; the path form keeps the username.
        set_subdomain("alice", true, Some("deepsky"));
        assert_eq!(
            urls(&hosts),
            ["/@bobh/orion", "https://deepsky.astra.test/andromeda"]
        );
        set_subdomain("alice", false, Some("deepsky"));
        assert_eq!(urls(&hosts), ["/@bobh/orion", "/@aliceh/andromeda"]);

        // A slug the user host keeps for itself is linked by its path even
        // when the owner is enabled.
        set_subdomain("bob", true, None);
        diesel::update(published_collections::table.find(&b.id))
            .set(published_collections::slug.eq("blob"))
            .execute(&mut db.get().unwrap())
            .unwrap();
        assert_eq!(urls(&hosts), ["/@bobh/blob", "/@aliceh/andromeda"]);
        diesel::update(published_collections::table.find(&b.id))
            .set(published_collections::slug.eq("orion"))
            .execute(&mut db.get().unwrap())
            .unwrap();
        assert_eq!(
            urls(&hosts),
            ["https://bobh.astra.test/orion", "/@aliceh/andromeda"]
        );

        let recent = list_recent_public_core(&db, 10, 0, &hosts).unwrap();
        assert!(
            recent.iter().all(|g| g.slug != "drafts"),
            "unlisted stays out"
        );
        assert_eq!(
            recent[1].thumb_url.as_deref(),
            Some(format!("/@aliceh/andromeda/thumbs/{}.jpg", img.id).as_str())
        );
    }

    #[test]
    fn legacy_metadata_migration_is_idempotent_and_keeps_slugs() {
        let db = test_pool();
        // local-user exists with username erewhon (tenancy backfill).
        let c = make_collection(&db, "local-user", "Messier Marathon Spring 2026");
        let metadata = serde_json::json!({
            "share": {
                "publicUrl": "https://astra.gallery/@erewhon/messier-marathon-spring-2026",
                "publishedAt": "2026-03-15T03:26:39.178978271+00:00",
                "shareId": "540205758e2c",
                "uploadedImageIds": []
            }
        });
        diesel::update(collections::table.find(&c.id))
            .set(collections::metadata.eq(Some(metadata.to_string())))
            .execute(&mut db.get().unwrap())
            .unwrap();

        assert_eq!(migrate_legacy_publish_metadata(&db).unwrap(), 1);
        let (record, _) = resolve_public_collection(&db, "erewhon", "messier-marathon-spring-2026")
            .unwrap()
            .unwrap();
        assert_eq!(record.visibility, "public");
        assert_eq!(
            record.published_at.format("%Y-%m-%d").to_string(),
            "2026-03-15"
        );

        // Second run creates nothing.
        assert_eq!(migrate_legacy_publish_metadata(&db).unwrap(), 0);
    }
}
