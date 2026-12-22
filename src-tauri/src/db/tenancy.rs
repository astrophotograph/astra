//! Multi-tenant helpers: user provisioning and per-user HoardFS volumes.
//!
//! # Volume mapping
//!
//! The desktop app's local user keeps the original `default` volume — all
//! pre-tenancy blobs already live there. Every other (hosted) user gets a
//! `user-{user_id}` volume, created on demand at provisioning time.
//!
//! # Enumerated columns
//!
//! SQLite cannot add CHECK constraints via ALTER TABLE, so the allowed
//! values of `users.role` and `users.status` are enforced here through
//! [`UserRole`] and [`UserStatus`] — provision users through this module,
//! not with raw inserts.

use diesel::prelude::*;

use crate::db::models::User;
use crate::db::schema::users;

/// The desktop app's constant user id.
pub const LOCAL_USER_ID: &str = "local-user";
/// The pre-tenancy volume; remains the local user's desktop volume.
pub const LOCAL_USER_VOLUME: &str = "default";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserRole {
    Owner,
    Member,
}

impl UserRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "owner" => Ok(Self::Owner),
            "member" => Ok(Self::Member),
            other => Err(format!("unknown user role '{other}'")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserStatus {
    Active,
    Invited,
    Disabled,
}

impl UserStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Invited => "invited",
            Self::Disabled => "disabled",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "active" => Ok(Self::Active),
            "invited" => Ok(Self::Invited),
            "disabled" => Ok(Self::Disabled),
            other => Err(format!("unknown user status '{other}'")),
        }
    }
}

/// Parameters for provisioning a new (hosted) user.
#[derive(Debug, Clone)]
pub struct NewTenant {
    pub id: String,
    /// URL-safe @handle; validated by [`validate_username`].
    pub username: String,
    /// Maps to `users.name` — the profile display name.
    pub display_name: Option<String>,
    pub email: Option<String>,
    /// External identity subject (Zitadel `sub`); None until first OIDC login.
    pub external_subject: Option<String>,
    pub role: UserRole,
    pub status: UserStatus,
}

/// HoardFS volume name for a user.
pub fn volume_name(user_id: &str) -> String {
    if user_id == LOCAL_USER_ID {
        LOCAL_USER_VOLUME.to_string()
    } else {
        format!("user-{user_id}")
    }
}

/// Names no user may take: each is, or may become, a hostname or a first
/// path segment the service uses itself. A reserved hostname label is
/// treated as the apex site (`staging.<base>` is one today), never as a
/// user subdomain.
pub const RESERVED_USERNAMES: &[&str] = &[
    "about",
    "admin",
    "api",
    "app",
    "assets",
    "astra",
    "at",
    "auth",
    "beta",
    "blob",
    "blog",
    "cdn",
    "dev",
    "docs",
    "downloads",
    "explore",
    "ftp",
    "gallery",
    "healthz",
    "help",
    "mail",
    "ns1",
    "ns2",
    "root",
    "smtp",
    "staging",
    "static",
    "status",
    "support",
    "test",
    "www",
    "xrpc",
];

pub fn is_reserved_username(name: &str) -> bool {
    RESERVED_USERNAMES.contains(&name)
}

/// The shape shared by usernames and hostname labels: 2–32 chars of
/// lowercase ASCII alphanumerics or `-`, starting and ending with an
/// alphanumeric.
fn label_shape_error(name: &str) -> Option<String> {
    let n = name.chars().count();
    if !(2..=32).contains(&n) {
        return Some(format!("must be 2-32 characters (got {n})"));
    }
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    if !name.starts_with(alnum) {
        return Some("must start with a lowercase letter or digit".to_string());
    }
    if let Some(bad) = name.chars().find(|c| !alnum(*c) && *c != '-') {
        return Some(format!("contains invalid character '{bad}'"));
    }
    if !name.ends_with(alnum) {
        return Some("must end with a lowercase letter or digit".to_string());
    }
    None
}

/// `username` as a hostname label, if it can be one: valid shape (see
/// [`validate_username`]) and not reserved. Never transforms the name.
/// Usernames created before the rules were tightened may contain `_` or
/// end in `-`; those simply have no label.
pub fn subdomain_label(username: &str) -> Option<&str> {
    (label_shape_error(username).is_none() && !is_reserved_username(username)).then_some(username)
}

/// The @handle rules for NEW usernames: 2–32 chars of lowercase ASCII
/// alphanumerics or `-`, starting and ending with an alphanumeric, and not
/// a reserved name. That keeps handles URL- and volume-safe and makes every
/// new one usable as a hostname label. Existing rows are never re-checked.
pub fn validate_username(username: &str) -> Result<(), String> {
    if let Some(why) = label_shape_error(username) {
        return Err(format!("username '{username}' {why}"));
    }
    if is_reserved_username(username) {
        return Err(format!("username '{username}' is reserved"));
    }
    Ok(())
}

/// The id of a user who holds `label` as a custom subdomain label, not
/// counting `except_user_id`.
fn custom_label_holder(
    conn: &mut SqliteConnection,
    label: &str,
    except_user_id: Option<&str>,
) -> QueryResult<Option<String>> {
    let mut query = users::table
        .filter(users::subdomain_label.eq(label))
        .select(users::id)
        .into_boxed();
    if let Some(except) = except_user_id {
        query = query.filter(users::id.ne(except));
    }
    query.first(conn).optional()
}

/// Whether a new account may take `username`: nobody has it as a username
/// and nobody holds it as a custom subdomain label (see
/// [`set_subdomain_label`]). Shape and reserved names are
/// [`validate_username`]'s job, not this function's.
pub fn username_is_free(conn: &mut SqliteConnection, username: &str) -> Result<bool, String> {
    let taken: i64 = users::table
        .filter(
            users::username
                .eq(username)
                .or(users::subdomain_label.eq(username)),
        )
        .count()
        .get_result(conn)
        .map_err(|e| format!("look up username '{username}': {e}"))?;
    Ok(taken == 0)
}

/// Operator-only: set (`Some`) or clear (`None`) the custom hostname label
/// of the user called `username`, so their galleries are served at
/// `<label>.<base>` instead of `<username>.<base>`. Does not touch
/// `subdomain_enabled`.
///
/// There is deliberately no web API for this. The label must be a valid,
/// unreserved hostname label, and must not be another user's username or
/// another user's label: either would let one account answer on a name
/// that reads as someone else. A label equal to the user's own username is
/// the default and is stored as NULL.
pub fn set_subdomain_label(
    conn: &mut SqliteConnection,
    username: &str,
    label: Option<&str>,
) -> Result<(), String> {
    // The checks and the write share one write transaction, so a signup
    // cannot take the name in between. A refusal is the inner `Err`: it
    // has written nothing, so committing the empty transaction is fine.
    conn.immediate_transaction::<Result<(), String>, diesel::result::Error, _>(|conn| {
        let user_id: Option<String> = users::table
            .filter(users::username.eq(username))
            .select(users::id)
            .first(conn)
            .optional()?;
        let Some(user_id) = user_id else {
            return Ok(Err(format!("no user with username '{username}'")));
        };

        let stored = match label {
            None => None,
            Some(label) => {
                if let Some(why) = label_shape_error(label) {
                    return Ok(Err(format!("label '{label}' {why}")));
                }
                if is_reserved_username(label) {
                    return Ok(Err(format!("label '{label}' is reserved")));
                }
                if label == username {
                    None
                } else {
                    let other_username: i64 = users::table
                        .filter(users::username.eq(label))
                        .filter(users::id.ne(&user_id))
                        .count()
                        .get_result(conn)?;
                    if other_username > 0 {
                        return Ok(Err(format!("label '{label}' is another user's username")));
                    }
                    if custom_label_holder(conn, label, Some(&user_id))?.is_some() {
                        return Ok(Err(format!(
                            "label '{label}' is already another user's gallery address"
                        )));
                    }
                    Some(label)
                }
            }
        };

        diesel::update(users::table.find(&user_id))
            .set((
                users::subdomain_label.eq(stored),
                users::updated_at.eq(chrono::Utc::now().naive_utc()),
            ))
            .execute(conn)?;
        Ok(Ok(()))
    })
    .map_err(|e| format!("set subdomain label for '{username}': {e}"))?
}

/// Ensure the user's HoardFS volume exists (idempotent); returns its name.
pub fn ensure_user_volume(hfs: &hoardfs_volume::HoardFs, user_id: &str) -> Result<String, String> {
    let name = volume_name(user_id);
    let exists = hfs
        .list_volumes()
        .map_err(|e| format!("list volumes: {e}"))?
        .iter()
        .any(|v| v.name == name);
    if !exists {
        hfs.create_volume(&name)
            .map_err(|e| format!("create volume '{name}': {e}"))?;
    }
    Ok(name)
}

/// Insert a user row and create its HoardFS volume on demand.
pub fn provision_user(
    conn: &mut SqliteConnection,
    hfs: &hoardfs_volume::HoardFs,
    tenant: &NewTenant,
) -> Result<User, String> {
    validate_username(&tenant.username)?;
    if custom_label_holder(conn, &tenant.username, None)
        .map_err(|e| format!("look up username '{}': {e}", tenant.username))?
        .is_some()
    {
        return Err(format!(
            "username '{}' is in use as another user's gallery address",
            tenant.username
        ));
    }

    diesel::insert_into(users::table)
        .values((
            users::id.eq(&tenant.id),
            users::username.eq(&tenant.username),
            users::name.eq(&tenant.display_name),
            users::email.eq(&tenant.email),
            users::external_subject.eq(&tenant.external_subject),
            users::role.eq(tenant.role.as_str()),
            users::status.eq(tenant.status.as_str()),
        ))
        .execute(conn)
        .map_err(|e| format!("insert user '{}': {e}", tenant.id))?;

    ensure_user_volume(hfs, &tenant.id)?;

    users::table
        .find(&tenant.id)
        .first(conn)
        .map_err(|e| format!("load user '{}': {e}", tenant.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use diesel::r2d2::{ConnectionManager, Pool};
    use diesel_migrations::MigrationHarness;

    fn test_conn() -> crate::db::DbConnection {
        let manager = ConnectionManager::<SqliteConnection>::new(":memory:");
        let pool = Pool::builder().max_size(1).build(manager).unwrap();
        let mut conn = pool.get().unwrap();
        conn.run_pending_migrations(crate::db::MIGRATIONS).unwrap();
        conn
    }

    fn test_hoardfs(dir: &std::path::Path) -> hoardfs_volume::HoardFs {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(hoardfs_volume::HoardFs::init(dir))
            .unwrap()
    }

    #[test]
    fn migration_backfills_local_user_as_active_owner() {
        let mut conn = test_conn();
        let user: User = users::table.find(LOCAL_USER_ID).first(&mut conn).unwrap();
        assert_eq!(user.role, "owner");
        assert_eq!(user.status, "active");
        assert_eq!(user.username.as_deref(), Some("erewhon"));
        assert_eq!(user.external_subject, None);
    }

    #[test]
    fn volume_name_maps_local_user_to_default() {
        assert_eq!(volume_name(LOCAL_USER_ID), "default");
        assert_eq!(volume_name("abc-123"), "user-abc-123");
    }

    #[test]
    fn username_validation() {
        assert!(validate_username("erewhon").is_ok());
        assert!(validate_username("a2").is_ok());
        assert!(validate_username("star-gazer-9").is_ok());
        assert!(validate_username("star_gazer").is_err()); // underscore
        assert!(validate_username("trailing-").is_err()); // ends with dash
        assert!(validate_username("staging").is_err()); // reserved
        assert!(validate_username("www").is_err()); // reserved
        assert!(validate_username("x").is_err()); // too short
        assert!(validate_username("-dash").is_err()); // bad first char
        assert!(validate_username("Upper").is_err()); // uppercase
        assert!(validate_username("with space").is_err());
        assert!(validate_username(&"a".repeat(33)).is_err()); // too long
    }

    #[test]
    fn subdomain_label_rules() {
        assert_eq!(subdomain_label("erewhon"), Some("erewhon"));
        assert_eq!(subdomain_label("a2"), Some("a2"));
        assert_eq!(subdomain_label("star-gazer-9"), Some("star-gazer-9"));
        for bad in [
            "star_gazer",
            "trailing-",
            "-leading",
            "staging",
            "www",
            "x",
            "Upper",
            "",
            "dot.ted",
        ] {
            assert_eq!(subdomain_label(bad), None, "{bad:?}");
        }
        assert_eq!(subdomain_label(&"a".repeat(33)), None);
        assert!(is_reserved_username("api"));
        assert!(!is_reserved_username("erewhon"));
    }

    #[test]
    fn provision_user_creates_volume_on_demand_idempotently() {
        let mut conn = test_conn();
        let tmp = tempfile::tempdir().unwrap();
        let hfs = test_hoardfs(&tmp.path().join("hoardfs"));

        let tenant = NewTenant {
            id: "u-42".to_string(),
            username: "stargazer".to_string(),
            display_name: Some("Star Gazer".to_string()),
            email: None,
            external_subject: Some("zitadel|12345".to_string()),
            role: UserRole::Member,
            status: UserStatus::Invited,
        };
        let user = provision_user(&mut conn, &hfs, &tenant).unwrap();
        assert_eq!(user.role, "member");
        assert_eq!(user.status, "invited");
        assert_eq!(user.name.as_deref(), Some("Star Gazer"));

        let volumes = hfs.list_volumes().unwrap();
        assert!(volumes.iter().any(|v| v.name == "user-u-42"));

        // Idempotent: re-ensuring neither fails nor duplicates.
        ensure_user_volume(&hfs, "u-42").unwrap();
        let count = hfs
            .list_volumes()
            .unwrap()
            .iter()
            .filter(|v| v.name == "user-u-42")
            .count();
        assert_eq!(count, 1);

        // Unique handles: a second user with the same username is rejected.
        let dup = NewTenant {
            id: "u-43".to_string(),
            external_subject: None,
            ..tenant.clone()
        };
        assert!(provision_user(&mut conn, &hfs, &dup).is_err());
    }

    /// A bare user row with a username (no volume; these tests are DB-only).
    fn insert_named(conn: &mut SqliteConnection, id: &str, username: &str) {
        diesel::insert_into(users::table)
            .values((users::id.eq(id), users::username.eq(Some(username))))
            .execute(conn)
            .unwrap();
    }

    fn label_of(conn: &mut SqliteConnection, id: &str) -> Option<String> {
        users::table
            .find(id)
            .select(users::subdomain_label)
            .first(conn)
            .unwrap()
    }

    #[test]
    fn set_subdomain_label_stores_and_clears() {
        let mut conn = test_conn();
        insert_named(&mut conn, "u-a", "aliceh");

        set_subdomain_label(&mut conn, "aliceh", Some("deepsky")).unwrap();
        assert_eq!(label_of(&mut conn, "u-a").as_deref(), Some("deepsky"));
        // Setting the same label again is not a conflict with oneself.
        set_subdomain_label(&mut conn, "aliceh", Some("deepsky")).unwrap();
        // Replacing it frees the old one.
        set_subdomain_label(&mut conn, "aliceh", Some("deep-sky-2")).unwrap();
        assert_eq!(label_of(&mut conn, "u-a").as_deref(), Some("deep-sky-2"));

        // One's own username is the default: stored as NULL.
        set_subdomain_label(&mut conn, "aliceh", Some("aliceh")).unwrap();
        assert_eq!(label_of(&mut conn, "u-a"), None);

        // Clearing works and is idempotent.
        set_subdomain_label(&mut conn, "aliceh", Some("deepsky")).unwrap();
        set_subdomain_label(&mut conn, "aliceh", None).unwrap();
        assert_eq!(label_of(&mut conn, "u-a"), None);
        set_subdomain_label(&mut conn, "aliceh", None).unwrap();
        assert_eq!(label_of(&mut conn, "u-a"), None);

        // The opt-in flag is not this function's business.
        let enabled: bool = users::table
            .find("u-a")
            .select(users::subdomain_enabled)
            .first(&mut conn)
            .unwrap();
        assert!(!enabled);
    }

    #[test]
    fn set_subdomain_label_refuses_with_a_reason() {
        let mut conn = test_conn();
        insert_named(&mut conn, "u-a", "aliceh");
        insert_named(&mut conn, "u-b", "bobh");
        set_subdomain_label(&mut conn, "bobh", Some("nebula")).unwrap();

        let refused = |conn: &mut SqliteConnection, user: &str, label: &str| -> String {
            let err = set_subdomain_label(conn, user, Some(label)).unwrap_err();
            // Nothing was written.
            assert_eq!(label_of(conn, "u-a"), None, "{label:?}");
            err
        };

        assert!(refused(&mut conn, "aliceh", "staging").contains("reserved"));
        assert!(refused(&mut conn, "aliceh", "deep_sky").contains("invalid character"));
        assert!(refused(&mut conn, "aliceh", "deepsky-").contains("must end"));
        assert!(refused(&mut conn, "aliceh", "Deepsky").contains("must start"));
        assert!(refused(&mut conn, "aliceh", "deep.sky").contains("invalid character"));
        assert!(refused(&mut conn, "aliceh", "").contains("2-32"));
        // Another user's username: includes the migration-seeded local user.
        assert!(refused(&mut conn, "aliceh", "bobh").contains("another user's username"));
        assert!(refused(&mut conn, "aliceh", "erewhon").contains("another user's username"));
        // Another user's custom label.
        assert!(refused(&mut conn, "aliceh", "nebula").contains("already another user's"));

        // Unknown username, for both set and clear.
        let err = set_subdomain_label(&mut conn, "nobody", Some("deepsky")).unwrap_err();
        assert!(err.contains("no user with username 'nobody'"), "{err}");
        let err = set_subdomain_label(&mut conn, "nobody", None).unwrap_err();
        assert!(err.contains("no user with username 'nobody'"), "{err}");

        // Bob's label is untouched by all of the above.
        assert_eq!(label_of(&mut conn, "u-b").as_deref(), Some("nebula"));
    }

    #[test]
    fn custom_label_cannot_be_shadowed_by_a_new_username() {
        let mut conn = test_conn();
        let tmp = tempfile::tempdir().unwrap();
        let hfs = test_hoardfs(&tmp.path().join("hoardfs"));
        insert_named(&mut conn, "u-a", "aliceh");
        set_subdomain_label(&mut conn, "aliceh", Some("deepsky")).unwrap();

        assert!(!username_is_free(&mut conn, "deepsky").unwrap()); // a label
        assert!(!username_is_free(&mut conn, "aliceh").unwrap()); // a username
        assert!(username_is_free(&mut conn, "nebula").unwrap());

        let tenant = NewTenant {
            id: "u-new".to_string(),
            username: "deepsky".to_string(),
            display_name: None,
            email: None,
            external_subject: None,
            role: UserRole::Member,
            status: UserStatus::Invited,
        };
        let err = provision_user(&mut conn, &hfs, &tenant).unwrap_err();
        assert!(err.contains("gallery address"), "{err}");
        let rows: i64 = users::table
            .filter(users::id.eq("u-new"))
            .count()
            .get_result(&mut conn)
            .unwrap();
        assert_eq!(rows, 0, "the refused tenant must not be inserted");

        // Once the label is cleared the name is free again.
        set_subdomain_label(&mut conn, "aliceh", None).unwrap();
        assert!(username_is_free(&mut conn, "deepsky").unwrap());
        provision_user(&mut conn, &hfs, &tenant).unwrap();
    }
}
