use super::*;
use crate::daemon::process::tests::seeded;

/// A JPEG of one colour.
fn jpeg_of(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    jpeg(
        &image::RgbImage::from_pixel(width, height, image::Rgb(rgb)),
        90,
    )
    .unwrap()
}

fn pictures(rgb: [u8; 3]) -> Pictures {
    Pictures {
        full: Some((jpeg_of(400, 300, rgb), "image/jpeg".to_string())),
        preview: jpeg_of(200, 150, rgb),
        thumbnail: jpeg_of(40, 30, rgb),
        size: (400, 300),
    }
}

fn row(state: &DaemonState, image: &Image) -> Image {
    fresh(state, &image.id).unwrap()
}

/// What the image's plain variant of that quality holds.
fn stored(state: &DaemonState, rt: &Handle, image: &Image, quality: Quality) -> Option<Vec<u8>> {
    let (volume, path, _) = place(image).unwrap();
    read(state, rt, &volume, &path, &quality)
        .unwrap()
        .map(|(bytes, _)| bytes)
}

fn put(state: &DaemonState, rt: &Handle, image: &Image, quality: Quality, bytes: &[u8]) {
    let (volume, path, _) = place(image).unwrap();
    write(state, rt, &volume, &path, &[(quality, bytes, "image/jpeg")]).unwrap();
}

fn set_metadata(state: &DaemonState, image: &Image, change: impl FnOnce(&mut Map<String, Value>)) {
    let mut root = metadata_root(&row(state, image));
    change(&mut root);
    diesel::update(images::table.find(&image.id))
        .set(images::metadata.eq(Some(Value::Object(root).to_string())))
        .execute(&mut state.db.get().unwrap())
        .unwrap();
}

/// Run blocking code the way the routes do: off the async threads, with
/// the runtime's handle to wait on HoardFS.
async fn blocking<T: Send + 'static>(
    state: &Arc<DaemonState>,
    work: impl FnOnce(&DaemonState, &Handle) -> T + Send + 'static,
) -> T {
    let (state, rt) = (state.clone(), Handle::current());
    tokio::task::spawn_blocking(move || work(&state, &rt))
        .await
        .unwrap()
}

#[test]
fn versions_are_kept_only_for_the_users_named() {
    let versions = Versions::default();
    assert!(!versions.for_user("alice"));
    versions.set_users(&["alice"]);
    assert!(versions.for_user("alice"));
    assert!(!versions.for_user("bob"));
    versions.set_users(&["*"]);
    assert!(versions.for_user("bob"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_is_written_once_and_the_newest_shown_one_is_the_default() {
    let (state, _tmp, _, _, image) = seeded().await;
    // The fixture's row is from before its file was attached
    let image = fresh(&state, &image.id).unwrap();
    let (first, second, unshown, image) = blocking(&state, move |state, rt| {
        let first = record(
            state,
            rt,
            &image,
            NewVersion::new(Kind::Fast, pictures([10, 10, 10])),
            true,
        )
        .unwrap();
        let mut new = NewVersion::new(Kind::Processed, pictures([200, 0, 0]));
        new.parent = Some(first.id.clone());
        let second = record(state, rt, &row(state, &image), new, true).unwrap();
        let unshown = record(
            state,
            rt,
            &row(state, &image),
            NewVersion::new(Kind::Refined, pictures([0, 0, 200])),
            false,
        )
        .unwrap();
        (first, second, unshown, row(state, &image))
    })
    .await;

    assert_eq!((first.seq, second.seq, unshown.seq), (1, 2, 3));
    assert_eq!(second.parent_id.as_deref(), Some(first.id.as_str()));
    assert!(second.has_full);
    assert_eq!((second.width, second.height), (400, 300));
    // The one written without being shown did not take the default
    assert_eq!(
        image.default_version_id.as_deref(),
        Some(second.id.as_str())
    );
    assert!(!image.default_pinned);

    let listed = list(&state, &image.id).unwrap();
    assert_eq!(
        listed.iter().map(|v| v.seq).collect::<Vec<_>>(),
        vec![3, 2, 1],
        "newest first"
    );
    assert_eq!(counts(&state, &[image.id.clone()]).unwrap()[&image.id], 3);

    let (full, preview) = blocking(&state, move |state, rt| {
        (
            picture(state, rt, &image, &first, Size::Full).unwrap(),
            picture(state, rt, &image, &second, Size::Preview).unwrap(),
        )
    })
    .await;
    assert_eq!(full.0, jpeg_of(400, 300, [10, 10, 10]));
    assert_eq!(full.1, "image/jpeg");
    assert_eq!(preview.0, jpeg_of(200, 150, [200, 0, 0]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_from_before_versions_gets_one_from_what_is_stored() {
    let (state, _tmp, _, _, image) = seeded().await;
    // The fixture's row is from before its file was attached
    let image = fresh(&state, &image.id).unwrap();
    let (image, preview) = blocking(&state, move |state, rt| {
        put(
            state,
            rt,
            &image,
            Quality::Preview,
            &jpeg_of(200, 150, [9, 9, 9]),
        );
        put(
            state,
            rt,
            &image,
            Quality::Thumbnail,
            &jpeg_of(40, 30, [9, 9, 9]),
        );
        let image = ensure(state, rt, &image).unwrap();
        // A second touch finds the versions there
        let again = ensure(state, rt, &image).unwrap();
        assert_eq!(again.default_version_id, image.default_version_id);
        let version = get(
            state,
            &image.id,
            image.default_version_id.as_deref().unwrap(),
        )
        .unwrap();
        let preview = picture(state, rt, &image, &version, Size::Preview)
            .unwrap()
            .0;
        (image, preview)
    })
    .await;

    let versions = list(&state, &image.id).unwrap();
    assert_eq!(versions.len(), 1);
    let only = &versions[0];
    assert_eq!(only.kind, "fast");
    assert!(!only.has_full, "an upload's look has no full-size picture");
    assert_eq!(only.recipe, None);
    assert_eq!(image.default_version_id.as_deref(), Some(only.id.as_str()));
    assert_eq!(preview, jpeg_of(200, 150, [9, 9, 9]));
}

#[tokio::test(flavor = "multi_thread")]
async fn first_touch_finds_a_refined_master_and_an_attached_file_beside_the_shown_picture() {
    let (state, _tmp, _, _, image) = seeded().await;
    // The fixture's row is from before its file was attached
    let image = fresh(&state, &image.id).unwrap();
    let blob = image.blob_id.clone().unwrap();
    let image = blocking(&state, move |state, rt| {
        // Processed here and shown; a refined master and an attached file
        // stored beside it
        put(state, rt, &image, Quality::Preview, &jpeg_of(200, 150, [1, 2, 3]));
        put(state, rt, &image, Quality::Thumbnail, &jpeg_of(40, 30, [1, 2, 3]));
        put(state, rt, &image, crate::refine::quality(), &jpeg_of(400, 300, [0, 0, 250]));
        put(state, rt, &image, Quality::Full, &jpeg_of(500, 400, [0, 250, 0]));
        set_metadata(state, &image, |root| {
            root.insert(
                "processing".into(),
                json!({ "processed_at": "2026-12-30T10:00:00Z", "engine": "processinator-native",
                        "recipe": { "version": 1, "steps": [] }, "params": { "bgPercent": 0.2 } }),
            );
            root.insert(
                "refined".into(),
                json!({ "state": "done", "finished_at": "2026-12-29T10:00:00Z", "gradient": "plane", "source_blob": blob }),
            );
            root.insert(
                "rendition".into(),
                json!({ "tool": "PixInsight", "filename": "m42.tif", "attached_at": "2026-12-28T10:00:00Z" }),
            );
        });
        ensure(state, rt, &row(state, &image)).unwrap()
    })
    .await;

    let versions = list(&state, &image.id).unwrap();
    assert_eq!(
        versions
            .iter()
            .map(|v| (v.seq, v.kind.as_str()))
            .collect::<Vec<_>>(),
        vec![(3, "processed"), (2, "refined"), (1, "external")],
        "numbered in the order they were made"
    );
    let (processed, refined, external) = (&versions[0], &versions[1], &versions[2]);
    assert_eq!(
        image.default_version_id.as_deref(),
        Some(processed.id.as_str())
    );
    assert_eq!(
        serde_json::from_str::<Value>(processed.recipe.as_deref().unwrap()).unwrap(),
        json!({ "version": 1, "steps": [] })
    );
    assert!(!processed.has_full);
    assert!(refined.has_full && refined.master_key.is_some());
    assert_eq!(
        serde_json::from_str::<Value>(refined.recipe.as_deref().unwrap()).unwrap()["gradient"],
        "plane"
    );
    assert!(external.has_full);
    assert_eq!((external.width, external.height), (500, 400));
    assert_eq!(external.recipe, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn making_a_version_the_default_puts_its_pictures_and_its_mirror_back() {
    let (state, _tmp, _, _, image) = seeded().await;
    // The fixture's row is from before its file was attached
    let image = fresh(&state, &image.id).unwrap();
    let (fast, processed, after_processed, after_fast, shown_fast, shown_processed) =
        blocking(&state, move |state, rt| {
            // The look an upload gets, no crop, nothing in `processing`
            let fast = record(state, rt, &image, NewVersion::new(Kind::Fast, pictures([5, 5, 5])), true).unwrap();
            // Then a run with a crop and a recipe
            diesel::update(images::table.find(&image.id))
                .set(images::crop_rect.eq(Some(r#"{"x":1,"y":2,"w":64,"h":48}"#)))
                .execute(&mut state.db.get().unwrap())
                .unwrap();
            set_metadata(state, &image, |root| {
                root.insert(
                    "processing".into(),
                    json!({ "engine": "processinator-native", "recipe": { "version": 1, "steps": [] } }),
                );
            });
            let processed = record(
                state,
                rt,
                &row(state, &image),
                NewVersion::new(Kind::Processed, pictures([90, 0, 0])),
                true,
            )
            .unwrap();

            let after_fast = make_default(state, rt, &row(state, &image), &fast.id, true).unwrap();
            let shown_fast = stored(state, rt, &image, Quality::Preview).unwrap();
            let after_processed = make_default(state, rt, &after_fast, &processed.id, true).unwrap();
            let shown_processed = stored(state, rt, &image, Quality::Thumbnail).unwrap();
            (fast, processed, after_processed, after_fast, shown_fast, shown_processed)
        })
        .await;

    // Back on the fast version: its bytes, no processing record, no crop
    assert_eq!(shown_fast, jpeg_of(200, 150, [5, 5, 5]));
    assert_eq!(
        after_fast.default_version_id.as_deref(),
        Some(fast.id.as_str())
    );
    assert!(after_fast.default_pinned, "chosen by hand");
    assert_eq!(after_fast.crop_rect, None);
    assert!(metadata_root(&after_fast).get("processing").is_none());

    // And forward again: the recipe and the crop it was made with
    assert_eq!(shown_processed, jpeg_of(40, 30, [90, 0, 0]));
    assert_eq!(
        after_processed.default_version_id.as_deref(),
        Some(processed.id.as_str())
    );
    assert_eq!(
        CropRect::of(&after_processed),
        Some(CropRect {
            x: 1,
            y: 2,
            w: 64,
            h: 48
        })
    );
    assert_eq!(
        metadata_root(&after_processed)["processing"]["recipe"],
        json!({ "version": 1, "steps": [] })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refined_default_brings_its_master_back_for_the_code_that_reads_it() {
    let (state, _tmp, _, _, image) = seeded().await;
    // The fixture's row is from before its file was attached
    let image = fresh(&state, &image.id).unwrap();
    let (first_master, second_master) = (
        jpeg_of(400, 300, [0, 0, 100]),
        jpeg_of(400, 300, [0, 0, 200]),
    );
    let (one, two) = (first_master.clone(), second_master.clone());
    let (master_after, record_after) = blocking(&state, move |state, rt| {
        let refined = |master: &[u8], gradient: &str| {
            let mut new = NewVersion::new(Kind::Refined, pictures([0, 0, 50]));
            new.master = Some(master.to_vec());
            new.mirror = Some(json!({
                "processing": { "engine": "refined" },
                "refined": { "state": "done", "gradient": gradient },
            }));
            record(state, rt, &row(state, &image), new, true).unwrap()
        };
        let gentle = refined(&one, "plane");
        refined(&two, "full");
        // The second pass overwrote the one master the older code knows
        put(state, rt, &image, crate::refine::quality(), &two);

        let image = make_default(state, rt, &row(state, &image), &gentle.id, true).unwrap();
        (
            stored(state, rt, &image, crate::refine::quality()).unwrap(),
            metadata_root(&image)["refined"].clone(),
        )
    })
    .await;

    assert_eq!(
        master_after, first_master,
        "the first pass's master is the stored one again"
    );
    assert_ne!(master_after, second_master);
    assert_eq!(record_after["gradient"], "plane");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_of_another_original_is_listed_but_cannot_be_shown() {
    let (state, _tmp, _, _, image) = seeded().await;
    // The fixture's row is from before its file was attached
    let image = fresh(&state, &image.id).unwrap();
    let (default, read) = blocking(&state, move |state, rt| {
        let version = record(
            state,
            rt,
            &image,
            NewVersion::new(Kind::Fast, pictures([1, 1, 1])),
            true,
        )
        .unwrap();
        // The image gets another original
        diesel::update(images::table.find(&image.id))
            .set(images::blob_id.eq(Some("another-blob")))
            .execute(&mut state.db.get().unwrap())
            .unwrap();
        let image = row(state, &image);
        assert_eq!(list(state, &image.id).unwrap().len(), 1);
        assert!(!is_current(&image, &version));
        (
            make_default(state, rt, &image, &version.id, true).map(|_| ()),
            picture(state, rt, &image, &version, Size::Preview).map(|_| ()),
        )
    })
    .await;
    assert_eq!(default, Err(Problem::Stale));
    assert_eq!(read, Err(Problem::Stale));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_can_be_named_and_deleted_but_not_while_it_is_the_default() {
    let (state, _tmp, _, _, image) = seeded().await;
    // The fixture's row is from before its file was attached
    let image = fresh(&state, &image.id).unwrap();
    let (older, newer, image) = blocking(&state, move |state, rt| {
        let older = record(
            state,
            rt,
            &image,
            NewVersion::new(Kind::Fast, pictures([1, 1, 1])),
            true,
        )
        .unwrap();
        let newer = record(
            state,
            rt,
            &row(state, &image),
            NewVersion::new(Kind::Processed, pictures([2, 2, 2])),
            true,
        )
        .unwrap();
        (older, newer, row(state, &image))
    })
    .await;

    let named = rename(&state, &image.id, &older.id, Some("  Soft stretch "), None).unwrap();
    assert_eq!(named.name.as_deref(), Some("Soft stretch"));
    let described = rename(&state, &image.id, &older.id, None, Some("for the print")).unwrap();
    assert_eq!(
        described.name.as_deref(),
        Some("Soft stretch"),
        "left as it was"
    );
    assert_eq!(described.description.as_deref(), Some("for the print"));
    assert_eq!(
        rename(&state, &image.id, &older.id, Some(""), None)
            .unwrap()
            .name,
        None
    );
    assert!(matches!(
        rename(
            &state,
            &image.id,
            &older.id,
            Some(&"x".repeat(NAME_MAX + 1)),
            None
        ),
        Err(Problem::Other(_))
    ));
    assert_eq!(
        rename(&state, &image.id, "nope", Some("x"), None).map(|_| ()),
        Err(Problem::NotFound)
    );

    assert_eq!(delete(&state, &image, &newer.id), Err(Problem::IsDefault));
    assert_eq!(delete(&state, &image, &older.id), Ok(()));
    assert_eq!(list(&state, &image.id).unwrap().len(), 1);
    assert_eq!(delete(&state, &image, &older.id), Err(Problem::NotFound));
}
