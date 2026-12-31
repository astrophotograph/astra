// @generated automatically by Diesel CLI.

diesel::table! {
    access_tokens (id) {
        id -> Text,
        user_id -> Text,
        name -> Text,
        token_hash -> Text,
        created_at -> Timestamp,
        last_used_at -> Nullable<Timestamp>,
        revoked_at -> Nullable<Timestamp>,
    }
}

diesel::table! {
    astro_objects (id) {
        id -> Text,
        name -> Text,
        display_name -> Text,
        object_type -> Nullable<Text>,
        seq -> Nullable<Integer>,
        aliases -> Nullable<Text>,
        notes -> Nullable<Text>,
        metadata -> Nullable<Text>,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    astronomy_todos (id) {
        id -> Text,
        user_id -> Text,
        name -> Text,
        ra -> Text,
        dec -> Text,
        magnitude -> Text,
        size -> Text,
        object_type -> Nullable<Text>,
        added_at -> Text,
        completed -> Bool,
        completed_at -> Nullable<Text>,
        goal_time -> Nullable<Text>,
        notes -> Nullable<Text>,
        flagged -> Bool,
        last_updated -> Nullable<Text>,
        created_at -> Timestamp,
        updated_at -> Timestamp,
        tags -> Nullable<Text>,
    }
}

diesel::table! {
    image_versions (id) {
        id -> Text,
        image_id -> Text,
        user_id -> Text,
        seq -> Integer,
        kind -> Text,
        name -> Nullable<Text>,
        description -> Nullable<Text>,
        recipe -> Nullable<Text>,
        params -> Nullable<Text>,
        crop_rect -> Nullable<Text>,
        parent_id -> Nullable<Text>,
        source_blob -> Text,
        width -> Integer,
        height -> Integer,
        has_full -> Bool,
        master_key -> Nullable<Text>,
        created_at -> Timestamp,
        linear_key -> Nullable<Text>,
    }
}

diesel::table! {
    image_components (id) {
        id -> Text,
        composite_id -> Text,
        component_id -> Text,
        channel -> Text,
        source_plane -> Text,
        position -> Integer,
        created_at -> Timestamp,
    }
}

diesel::table! {
    collection_images (id) {
        id -> Text,
        collection_id -> Text,
        image_id -> Text,
        created_at -> Timestamp,
    }
}

diesel::table! {
    collections (id) {
        id -> Text,
        user_id -> Text,
        name -> Text,
        description -> Nullable<Text>,
        visibility -> Text,
        template -> Nullable<Text>,
        favorite -> Bool,
        tags -> Nullable<Text>,
        metadata -> Nullable<Text>,
        created_at -> Timestamp,
        updated_at -> Timestamp,
        archived -> Bool,
    }
}

diesel::table! {
    equipment_sets (user_id, id) {
        user_id -> Text,
        id -> Text,
        data -> Text,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    identity_bindings (did) {
        did -> Text,
        user_id -> Text,
        issuer -> Text,
        subject -> Text,
        signed_json -> Text,
        created_at -> Timestamp,
    }
}

diesel::table! {
    images (id) {
        id -> Text,
        user_id -> Text,
        collection_id -> Nullable<Text>,
        filename -> Text,
        url -> Nullable<Text>,
        summary -> Nullable<Text>,
        description -> Nullable<Text>,
        content_type -> Nullable<Text>,
        favorite -> Bool,
        tags -> Nullable<Text>,
        visibility -> Nullable<Text>,
        location -> Nullable<Text>,
        annotations -> Nullable<Text>,
        metadata -> Nullable<Text>,
        created_at -> Timestamp,
        updated_at -> Timestamp,
        thumbnail -> Nullable<Text>,
        fits_url -> Nullable<Text>,
        blob_id -> Nullable<Text>,
        rkey -> Nullable<Text>,
        hidden -> Bool,
        crop_rect -> Nullable<Text>,
        default_version_id -> Nullable<Text>,
        default_pinned -> Bool,
    }
}

diesel::table! {
    kith_edges (actor_id, target_kind, target_id, edge_kind) {
        actor_id -> Text,
        target_kind -> Text,
        target_id -> Text,
        edge_kind -> Text,
        weight -> Double,
        metadata -> Nullable<Text>,
        created_at -> Text,
        signed_json -> Nullable<Text>,
    }
}

diesel::table! {
    kith_notifications (id) {
        id -> Text,
        recipient_id -> Text,
        source_id -> Text,
        entity_kind -> Text,
        entity_id -> Text,
        event_kind -> Text,
        payload_json -> Nullable<Text>,
        created_at -> Text,
        read -> Integer,
    }
}

diesel::table! {
    kith_subscriptions (id) {
        id -> Text,
        actor_id -> Text,
        topic_kind -> Text,
        topic_id -> Text,
        filter_json -> Nullable<Text>,
        created_at -> Text,
    }
}

diesel::table! {
    magic_tokens (token_hash) {
        token_hash -> Text,
        user_id -> Text,
        expires_at -> Timestamp,
        used_at -> Nullable<Timestamp>,
        created_at -> Timestamp,
    }
}

diesel::table! {
    observation_schedules (id) {
        id -> Text,
        user_id -> Text,
        name -> Text,
        description -> Nullable<Text>,
        scheduled_date -> Nullable<Text>,
        location -> Nullable<Text>,
        items -> Text,
        is_active -> Bool,
        created_at -> Timestamp,
        updated_at -> Timestamp,
        equipment_id -> Nullable<Text>,
    }
}

diesel::table! {
    blob_digests (blob_id, quality) {
        blob_id -> Text,
        quality -> Text,
        cid -> Text,
        sha256 -> Text,
        size -> BigInt,
        mime -> Text,
        variant_blob_id -> Nullable<Text>,
    }
}

diesel::table! {
    observer_locations (user_id, id) {
        user_id -> Text,
        id -> Text,
        data -> Text,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    oidc_identities (user_id) {
        user_id -> Text,
        issuer -> Text,
        subject -> Text,
        claimed_did -> Nullable<Text>,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    published_collections (id) {
        id -> Text,
        collection_id -> Text,
        user_id -> Text,
        slug -> Text,
        title -> Text,
        visibility -> Text,
        published_at -> Timestamp,
        updated_at -> Timestamp,
        view_count -> Integer,
    }
}

diesel::table! {
    published_records (uri) {
        uri -> Text,
        collection_id -> Text,
        user_id -> Text,
        collection -> Text,
        rkey -> Text,
        cid -> Text,
        signed_json -> Text,
        updated_at -> Timestamp,
        private -> Bool,
        seq -> BigInt,
    }
}

diesel::table! {
    record_seq (id) {
        id -> Integer,
        value -> BigInt,
        pruned_through -> BigInt,
    }
}

diesel::table! {
    record_tombstones (seq) {
        seq -> BigInt,
        uri -> Text,
        user_id -> Text,
        collection -> Text,
        rkey -> Text,
        private -> Bool,
        grants -> Text,
        deleted_at -> Timestamp,
    }
}

diesel::table! {
    scan_roots (id) {
        id -> Text,
        user_id -> Text,
        path -> Text,
        created_at -> Timestamp,
    }
}

diesel::table! {
    scanned_directories (id) {
        id -> Text,
        user_id -> Text,
        path -> Text,
        fs_modified_at -> BigInt,
        last_scanned_at -> Text,
        image_count -> Integer,
    }
}

diesel::table! {
    simbad_cache (id) {
        id -> Text,
        object_name -> Text,
        data -> Text,
        cached_at -> Timestamp,
    }
}

diesel::table! {
    users (id) {
        id -> Text,
        email -> Nullable<Text>,
        name -> Nullable<Text>,
        image -> Nullable<Text>,
        username -> Nullable<Text>,
        first_name -> Nullable<Text>,
        last_name -> Nullable<Text>,
        summary -> Nullable<Text>,
        bio -> Nullable<Text>,
        description -> Nullable<Text>,
        metadata -> Nullable<Text>,
        created_at -> Timestamp,
        updated_at -> Timestamp,
        external_subject -> Nullable<Text>,
        role -> Text,
        status -> Text,
        did -> Nullable<Text>,
        subdomain_enabled -> Bool,
        subdomain_label -> Nullable<Text>,
    }
}

diesel::table! {
    viewer_sessions (id) {
        id -> Text,
        user_id -> Text,
        created_at -> Timestamp,
        last_seen_at -> Timestamp,
        expires_at -> Timestamp,
    }
}

diesel::joinable!(access_tokens -> users (user_id));
diesel::joinable!(astronomy_todos -> users (user_id));
diesel::joinable!(collection_images -> collections (collection_id));
diesel::joinable!(collection_images -> images (image_id));
diesel::joinable!(collections -> users (user_id));
diesel::joinable!(equipment_sets -> users (user_id));
diesel::joinable!(identity_bindings -> users (user_id));
diesel::joinable!(image_versions -> images (image_id));
diesel::joinable!(images -> collections (collection_id));
diesel::joinable!(images -> users (user_id));
diesel::joinable!(magic_tokens -> users (user_id));
diesel::joinable!(observer_locations -> users (user_id));
diesel::joinable!(oidc_identities -> users (user_id));
diesel::joinable!(observation_schedules -> users (user_id));
diesel::joinable!(published_collections -> collections (collection_id));
diesel::joinable!(published_collections -> users (user_id));
diesel::joinable!(published_records -> users (user_id));
diesel::joinable!(viewer_sessions -> users (user_id));

diesel::allow_tables_to_appear_in_same_query!(
    access_tokens,
    astro_objects,
    astronomy_todos,
    blob_digests,
    collection_images,
    collections,
    equipment_sets,
    identity_bindings,
    image_components,
    image_versions,
    images,
    kith_edges,
    kith_notifications,
    kith_subscriptions,
    magic_tokens,
    observation_schedules,
    observer_locations,
    oidc_identities,
    published_collections,
    published_records,
    record_seq,
    record_tombstones,
    scan_roots,
    scanned_directories,
    simbad_cache,
    users,
    viewer_sessions,
);
