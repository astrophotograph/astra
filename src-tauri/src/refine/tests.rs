//! The pass against a stand-in for the service: it keeps files in memory,
//! "runs" a job by copying its input to its output, and does what a test
//! tells it to go wrong.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use axum::Json;
use hoardfs_core::Quality;
use serde_json::{json, Value};

use super::client::Client;
use super::pass::{self, Outcome};
use super::{Config, Refine};
use crate::commands::images::get_image_core;
use crate::daemon::process::tests::{json as body_json, request, seeded};
use crate::daemon::DaemonState;
use crate::db::models::Image;

const TOKEN: &str = "service-token";

#[derive(Default)]
struct Fake {
    files: HashMap<String, Vec<u8>>,
    /// Every tool call, in order: its name and arguments.
    calls: Vec<(String, Value)>,
    /// Job id to how it ended: `Ok(warnings)` or `Err(error)`.
    jobs: HashMap<String, Result<Vec<String>, String>>,
    /// How the next `start_process` jobs end, first call first.
    process_script: Vec<Result<Vec<String>, String>>,
    /// Answer "busy" to this many job starts.
    busy: usize,
    /// Every name a file was ever stored under.
    stored: Vec<String>,
    /// While set, every job says it is still running, at this stage and
    /// percent.
    hold: Option<(&'static str, u64)>,
}

type Shared = Arc<Mutex<Fake>>;

fn allowed(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == format!("Bearer {TOKEN}"))
}

async fn files(
    State(fake): State<Shared>,
    Path(name): Path<String>,
    method: axum::http::Method,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !allowed(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut fake = fake.lock().unwrap();
    match method.as_str() {
        "PUT" => {
            fake.stored.push(name.clone());
            fake.files.insert(name, body.to_vec());
            StatusCode::CREATED.into_response()
        }
        "GET" => match fake.files.get(&name) {
            Some(bytes) => bytes.clone().into_response(),
            None => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "no such file" })),
            )
                .into_response(),
        },
        _ => match fake.files.remove(&name) {
            Some(_) => StatusCode::NO_CONTENT.into_response(),
            None => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "no such file" })),
            )
                .into_response(),
        },
    }
}

async fn tools(
    State(fake): State<Shared>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(arguments): Json<Value>,
) -> Response {
    if !allowed(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if name == "get_job" {
        let held = fake.lock().unwrap().hold;
        if let Some((stage, progress)) = held {
            // As the service does: the question is held a moment
            tokio::time::sleep(Duration::from_millis(10)).await;
            return Json(json!({
                "id": arguments["job_id"], "state": "running", "stage": stage, "progress": progress,
            }))
            .into_response();
        }
    }
    let mut fake = fake.lock().unwrap();
    fake.calls.push((name.clone(), arguments.clone()));
    match name.as_str() {
        "start_process" | "start_cosmic_clarity" => {
            if fake.busy > 0 {
                fake.busy -= 1;
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({ "error": "busy: 1 job running and this server runs 1 at a time" }),
                    ),
                )
                    .into_response();
            }
            let end = if name == "start_process" && !fake.process_script.is_empty() {
                fake.process_script.remove(0)
            } else {
                Ok(Vec::new())
            };
            if end.is_ok() {
                let input = arguments["input"].as_str().unwrap().to_string();
                let output = arguments["output"].as_str().unwrap().to_string();
                let bytes = fake
                    .files
                    .get(&input)
                    .cloned()
                    .expect("the input was uploaded");
                fake.stored.push(output.clone());
                fake.files.insert(output, bytes);
            }
            let id = format!("job{}", fake.jobs.len());
            fake.jobs.insert(id.clone(), end);
            Json(json!({ "id": id, "state": "running" })).into_response()
        }
        "get_job" => {
            let id = arguments["job_id"].as_str().unwrap();
            match fake.jobs.get(id).expect("a job that was started") {
                Ok(warnings) => Json(
                    json!({ "id": id, "state": "succeeded", "seconds": 1.5, "warnings": warnings }),
                ),
                Err(error) => Json(json!({ "id": id, "state": "failed", "error": error })),
            }
            .into_response()
        }
        "spcc_curves" => Json(json!(
            "One-shot colour cameras (--osc-camera):\n  Test Cam 9000   [Sensor]\n"
        ))
        .into_response(),
        other => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("no such tool: {other}") })),
        )
            .into_response(),
    }
}

/// The stand-in, listening on a port of its own.
async fn service() -> (String, Shared) {
    let fake = Shared::default();
    let app = axum::Router::new()
        .route("/files/{*name}", put(files).get(files).delete(files))
        .route("/tools/{name}", post(tools))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, fake)
}

fn config(base: &str) -> Config {
    let mut config = Config::new(Client::new(base, TOKEN).unwrap().impatient());
    config.retry_after = vec![Duration::from_millis(10)];
    config
}

/// `seeded()`'s daemon with the pass turned on.
fn turned_on(state: Arc<DaemonState>, config: Config) -> Arc<DaemonState> {
    let mut state = Arc::into_inner(state).expect("the only handle");
    state.refine = Refine::with(config);
    Arc::new(state)
}

fn row(state: &DaemonState, image: &Image) -> Image {
    get_image_core(&state.db, "alice", &image.id)
        .unwrap()
        .unwrap()
}

fn metadata(image: &Image) -> Value {
    serde_json::from_str(image.metadata.as_deref().unwrap()).unwrap()
}

async fn variant(state: &Arc<DaemonState>, quality: Quality) -> Option<Vec<u8>> {
    let state = state.clone();
    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let hfs = state.hoardfs.lock().unwrap();
        match rt.block_on(hfs.get_file_quality("user-alice", "/2026/m42.fits", quality.clone())) {
            Ok((bytes, found, _)) if found == quality => Some(bytes),
            _ => None,
        }
    })
    .await
    .unwrap()
}

/// The preview as the API serves it (which draws one that is missing).
async fn served(state: &Arc<DaemonState>, token: &str, image: &Image) -> Vec<u8> {
    let router = crate::daemon::router(state.clone());
    let uri = format!("/api/images/{}/preview", image.id);
    let (status, _, bytes) = request(&router, "GET", token, &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    bytes
}

/// The gradient removal of every linear job the service was given.
fn gradients_asked(fake: &Shared) -> Vec<String> {
    fake.lock()
        .unwrap()
        .calls
        .iter()
        .filter(|(name, _)| name == "start_process")
        .map(|(_, a)| a["gradient"].as_str().unwrap_or("").to_string())
        .collect()
}

async fn finished(state: &Arc<DaemonState>) {
    for _ in 0..400 {
        if state.processing.background_passes() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the pass did not end");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pass_stores_the_master_and_shows_it() {
    let (state, _tmp, alice, _bob, image) = seeded().await;
    let (base, fake) = service().await;
    let state = turned_on(state, config(&base));
    let before = served(&state, &alice, &image).await;
    assert!(variant(&state, super::quality()).await.is_none());

    let outcome = pass::run(&state, &config(&base), "alice", &image.id).await;
    assert_eq!(outcome, Outcome::Shown);

    let after = row(&state, &image);
    let meta = metadata(&after);
    assert_eq!(meta["refined"]["state"], "done");
    assert_eq!(meta["refined"]["recipe"], "osc_quick");
    assert_eq!(meta["refined"]["gradient"], "plane");
    assert_eq!(meta["refined"]["gradient_removal"], true);
    assert_eq!(meta["refined"]["source_blob"], json!(after.blob_id));
    assert_eq!(meta["processing"]["engine"], "refined");
    assert!(super::is_shown(&after) && super::has_master(&after));
    assert!(
        after.updated_at > image.updated_at,
        "the picture's URLs are versioned on it"
    );

    let master = variant(&state, super::quality()).await.expect("a master");
    let master = image::load_from_memory(&master).unwrap();
    let shown = served(&state, &alice, &after).await;
    assert_ne!(shown, before, "the preview is the refined picture now");
    assert_eq!(
        Some(&shown),
        variant(&state, Quality::Preview).await.as_ref()
    );
    let shown = image::load_from_memory(&shown).unwrap();
    assert_eq!(
        (shown.width(), shown.height()),
        (master.width(), master.height())
    );

    let fake = fake.lock().unwrap();
    let names: Vec<&str> = fake.calls.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "start_process",
            "get_job",
            "start_cosmic_clarity",
            "get_job"
        ]
    );
    let process = &fake.calls[0].1;
    assert_eq!(process["recipe"], "osc_quick");
    assert_eq!(
        (&process["stretch"], &process["denoise"]),
        (&json!(false), &json!(false))
    );
    assert!(process.get("osc_camera").is_none());
    assert_eq!(fake.calls[2].1["operation"], "denoise");
    // nothing of the user or the file in the names, and nothing left behind
    assert!(
        fake.files.is_empty(),
        "left on the service: {:?}",
        fake.files.keys()
    );
    assert_eq!(fake.stored.len(), 4);
    assert!(fake
        .stored
        .iter()
        .all(|n| n.starts_with("astra/") && !n.contains("alice") && !n.contains("m42")));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_is_refined_in_the_background_and_others_are_not() {
    let (state, _tmp, _alice, _bob, image) = seeded().await;
    let (base, fake) = service().await;
    let mut only_alice = config(&base);
    only_alice.users = Some(vec!["alice".to_string()]);
    let state = turned_on(state, only_alice);
    assert!(state.refine.for_user("alice") && !state.refine.for_user("bob"));
    assert!(!Refine::default().for_user("alice"));

    let rt = tokio::runtime::Handle::current();
    super::on_image_stored(&state, &rt, "bob", &image.id);
    finished(&state).await;
    assert!(fake.lock().unwrap().calls.is_empty());
    assert!(super::info(&row(&state, &image)).is_none());

    super::on_image_stored(&state, &rt, "alice", &image.id);
    finished(&state).await;
    assert!(super::is_shown(&row(&state, &image)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_someone_made_stays_and_the_refined_one_can_be_chosen() {
    let (state, _tmp, alice, _bob, image) = seeded().await;
    let (base, _fake) = service().await;
    let state = turned_on(state, config(&base));
    let router = crate::daemon::router(state.clone());
    let look = |look: &'static str| {
        let (router, alice, id) = (router.clone(), alice.clone(), image.id.clone());
        async move {
            let (status, _, body) = request(
                &router,
                "POST",
                &alice,
                &format!("/api/images/{id}/look"),
                Some(json!({ "look": look })),
            )
            .await;
            (status, body_json(&body))
        }
    };

    // no pass yet: nothing to choose
    let (status, body) = look("refined").await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::CONFLICT, &json!("no_refined_picture"))
    );
    let (status, body) = look("sepia").await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!("invalid_look"))
    );

    // the owner processes the image, then the pass comes back
    let (status, _, _) = request(
        &router,
        "POST",
        &alice,
        &format!("/api/images/{}/process", image.id),
        Some(json!({ "stretchMethod": "mtf", "bgPercent": 0.25, "sigma": 2.0 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let theirs = variant(&state, Quality::Preview).await.unwrap();
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Stored
    );
    let after = row(&state, &image);
    assert_eq!(
        metadata(&after)["processing"]["engine"],
        "processinator-native"
    );
    assert_eq!(variant(&state, Quality::Preview).await.unwrap(), theirs);
    assert!(super::has_master(&after) && !super::is_shown(&after));

    // their own picture is not swapped for the fast one from here
    let (status, body) = look("fast").await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::CONFLICT, &json!("processed_elsewhere"))
    );

    // choosing the refined picture shows it, and fast goes back
    let (status, body) = look("refined").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["image"]["refinable"], true);
    let refined = variant(&state, Quality::Preview).await.unwrap();
    assert_ne!(refined, theirs);
    assert!(super::is_shown(&row(&state, &image)));

    let (status, _) = look("fast").await;
    assert_eq!(status, StatusCode::OK);
    let fast = row(&state, &image);
    assert!(metadata(&fast).get("processing").is_none());
    assert!(super::has_master(&fast), "the master is kept");
    assert_ne!(variant(&state, Quality::Preview).await.unwrap(), refined);

    let (status, _) = look("refined").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(variant(&state, Quality::Preview).await.unwrap(), refined);
}

#[tokio::test(flavor = "multi_thread")]
async fn gradient_removal_is_dropped_when_the_linear_half_goes_wrong() {
    let (state, _tmp, _alice, _bob, image) = seeded().await;
    let (base, fake) = service().await;
    let state = turned_on(state, config(&base));

    // a result that looks wrong, then a good one
    fake.lock().unwrap().process_script = vec![Ok(vec![
        "channel R is black over half the image (median 0)".to_string(),
    ])];
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Shown
    );
    {
        let fake = fake.lock().unwrap();
        let starts: Vec<&Value> = fake
            .calls
            .iter()
            .filter(|(n, _)| n == "start_process")
            .map(|(_, a)| &a["gradient"])
            .collect();
        assert_eq!(starts, [&json!("plane"), &json!("off")]);
    }
    let record = metadata(&row(&state, &image))["refined"].clone();
    assert_eq!(
        (&record["gradient"], &record["gradient_removal"]),
        (&json!("off"), &json!(false))
    );

    // failing both ways is a failure, with the service's words, and the
    // picture that was shown stays
    let shown = variant(&state, Quality::Preview).await.unwrap();
    fake.lock().unwrap().process_script = vec![
        Err("abe: singular matrix".to_string()),
        Err("spcc: no stars".to_string()),
    ];
    let outcome = pass::run(&state, &config(&base), "alice", &image.id).await;
    assert!(
        matches!(&outcome, Outcome::Failed(e) if e.contains("spcc: no stars")),
        "{outcome:?}"
    );
    let meta = metadata(&row(&state, &image));
    assert_eq!(meta["refined"]["state"], "failed");
    assert_eq!(meta["refined"]["reason"], "failed");
    assert_eq!(variant(&state, Quality::Preview).await.unwrap(), shown);
    assert!(
        fake.lock().unwrap().files.is_empty(),
        "files are removed after a failure too"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_is_down_or_busy_leaves_the_fast_picture() {
    let (state, _tmp, alice, _bob, image) = seeded().await;
    // a port nothing listens on
    let closed = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let state = turned_on(state, config(&closed));
    let before = served(&state, &alice, &image).await;
    let outcome = pass::run(&state, &config(&closed), "alice", &image.id).await;
    assert!(matches!(outcome, Outcome::Failed(_)));
    let after = row(&state, &image);
    let meta = metadata(&after);
    assert_eq!(meta["refined"]["state"], "failed");
    assert_eq!(meta["refined"]["reason"], "unavailable");
    assert!(meta.get("processing").is_none());
    assert_eq!(served(&state, &alice, &after).await, before);
    assert_eq!(
        after.updated_at, image.updated_at,
        "nothing the picture shows changed"
    );

    // busy for a moment: asked again, and it goes through
    let (base, fake) = service().await;
    fake.lock().unwrap().busy = 2;
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Shown
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_refine_route_queues_and_says_when_it_cannot() {
    let (state, _tmp, alice, bob, image) = seeded().await;
    let uri = format!("/api/images/{}/refine", image.id);

    // off: nobody can ask
    let router = crate::daemon::router(state.clone());
    let (status, _, body) = request(&router, "POST", &alice, &uri, None).await;
    assert_eq!(
        (status, &body_json(&body)["error"]),
        (StatusCode::CONFLICT, &json!("refine_unavailable"))
    );
    let (_, _, body) = request(
        &router,
        "GET",
        &alice,
        &format!("/api/images/{}", image.id),
        None,
    )
    .await;
    assert_eq!(body_json(&body)["refinable"], false);
    drop(router);

    let (base, _fake) = service().await;
    let mut only_alice = config(&base);
    only_alice.users = Some(vec!["alice".to_string()]);
    let state = turned_on(state, only_alice);
    let router = crate::daemon::router(state.clone());
    let (status, _, _) = request(&router, "POST", &bob, &uri, None).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _, body) = request(&router, "POST", &alice, &uri, None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let body = body_json(&body);
    assert_eq!(body["image"]["refinable"], true);
    let state_now = serde_json::from_str::<Value>(body["image"]["metadata"].as_str().unwrap())
        .unwrap()["refined"]["state"]
        .clone();
    assert!(
        state_now == "queued" || state_now == "running" || state_now == "done",
        "{state_now}"
    );
    finished(&state).await;
    assert!(super::is_shown(&row(&state, &image)));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_step_in_hand_is_told_while_the_pass_runs() {
    let (state, _tmp, alice, _bob, image) = seeded().await;
    let (base, fake) = service().await;
    let state = turned_on(state, config(&base));
    let router = crate::daemon::router(state.clone());
    let uri = format!("/api/images/{}", image.id);
    assert_eq!(state.refine.progress(&image.id), None);

    // The first job stays at its second step, 40 percent through
    fake.lock().unwrap().hold = Some(("2/2 sharpen", 40));
    let (status, _, _) = request(&router, "POST", &alice, &format!("{uri}/refine"), None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let mut told = None;
    for _ in 0..400 {
        told = state.refine.progress(&image.id);
        if told.as_ref().is_some_and(|p| p.step == "sharpen") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let told = told.expect("a pass that says where it is");
    assert_eq!(
        (told.step, told.percent, told.waiting),
        ("sharpen", Some(40), false)
    );

    // The image's answer carries it, with the steps in order
    let (_, _, body) = request(&router, "GET", &alice, &uri, None).await;
    let body = body_json(&body);
    assert_eq!(body["refine_progress"]["step"], "sharpen");
    assert_eq!(body["refine_progress"]["percent"], 40);
    assert_eq!(
        body["refine_progress"]["steps"],
        json!(["send", "calibrate", "sharpen", "stretch", "denoise", "save"])
    );

    // Over: nothing is said any more
    fake.lock().unwrap().hold = None;
    finished(&state).await;
    assert_eq!(state.refine.progress(&image.id), None);
    let (_, _, body) = request(&router, "GET", &alice, &uri, None).await;
    assert!(body_json(&body).get("refine_progress").is_none());
    assert!(super::is_shown(&row(&state, &image)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_is_busy_is_said_to_be_waited_for() {
    let (state, _tmp, _alice, _bob, image) = seeded().await;
    let (base, fake) = service().await;
    let state = turned_on(state, config(&base));
    fake.lock().unwrap().busy = 3;
    let watcher = {
        let (state, id) = (state.clone(), image.id.clone());
        tokio::spawn(async move {
            for _ in 0..2000 {
                if state.refine.progress(&id).is_some_and(|p| p.waiting) {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            false
        })
    };
    let outcome = pass::run(&state, &config(&base), "alice", &image.id).await;
    assert_eq!(outcome, Outcome::Shown);
    assert!(watcher.await.unwrap(), "the wait was never told");
    assert_eq!(state.refine.progress(&image.id), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_asks_again_with_another_gradient_removal_and_fast_is_remembered() {
    let (state, _tmp, alice, _bob, image) = seeded().await;
    let (base, fake) = service().await;
    let state = turned_on(state, config(&base));
    let router = crate::daemon::router(state.clone());
    let uri = format!("/api/images/{}", image.id);
    let post = |path: &'static str, body: Option<Value>| {
        let (router, alice, uri) = (router.clone(), alice.clone(), uri.clone());
        async move {
            let (status, _, bytes) =
                request(&router, "POST", &alice, &format!("{uri}/{path}"), body).await;
            (status, body_json(&bytes))
        }
    };

    // no body: the default, a tilted plane, and the picture is shown
    let (status, _) = post("refine", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    finished(&state).await;
    assert_eq!(gradients_asked(&fake), ["plane"]);
    assert!(super::is_shown(&row(&state, &image)));

    // the owner prefers the fast picture: that is remembered, and a pass
    // nobody asked for by hand (an upload's, a restart's) leaves it showing
    let (status, _) = post("look", Some(json!({ "look": "fast" }))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(metadata(&row(&state, &image))["refined_look"], "fast");
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Stored
    );
    let after = row(&state, &image);
    assert!(!super::is_shown(&after));
    assert_eq!(metadata(&after)["refined"]["state"], "done");

    // a name the service does not have is refused and nothing is queued
    let (status, body) = post("refine", Some(json!({ "gradient": "cubic" }))).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!("invalid_gradient"))
    );
    assert_eq!(metadata(&row(&state, &image))["refined"]["state"], "done");

    // asked for by hand with the full model: it runs with it, the record
    // says so, and the owner sees what they asked for
    let (status, body) = post("refine", Some(json!({ "gradient": "full" }))).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let queued: Value = serde_json::from_str(body["image"]["metadata"].as_str().unwrap()).unwrap();
    assert!(queued.get("refined_look").is_none());
    finished(&state).await;
    assert_eq!(gradients_asked(&fake).last().unwrap(), "full");
    let after = row(&state, &image);
    let record = metadata(&after)["refined"].clone();
    assert_eq!(
        (&record["gradient"], &record["gradient_asked"]),
        (&json!("full"), &json!("full"))
    );
    assert!(super::is_shown(&after));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pass_cut_short_by_a_restart_is_queued_again() {
    let (state, _tmp, _alice, _bob, image) = seeded().await;
    let (base, fake) = service().await;
    let state = turned_on(state, config(&base));
    pass::mark_queued(&state, &image.id, super::Gradient::Full, false).await;
    assert_eq!(metadata(&row(&state, &image))["refined"]["state"], "queued");

    super::requeue_unfinished(&state, &tokio::runtime::Handle::current());
    finished(&state).await;
    assert!(super::is_shown(&row(&state, &image)));
    // with the gradient removal it had been asked for
    assert_eq!(gradients_asked(&fake), ["full"]);
    assert_eq!(
        metadata(&row(&state, &image))["refined"]["gradient"],
        "full"
    );

    // a finished one is left alone
    let before = row(&state, &image);
    super::requeue_unfinished(&state, &tokio::runtime::Handle::current());
    finished(&state).await;
    assert_eq!(row(&state, &image).metadata, before.metadata);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crop_is_cut_from_the_master_and_the_look_survives_it() {
    let (state, _tmp, alice, _bob, image) = seeded().await;
    let (base, fake) = service().await;
    let state = turned_on(state, config(&base));
    let fast = image::load_from_memory(&served(&state, &alice, &image).await).unwrap();
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Shown
    );
    let calls = fake.lock().unwrap().calls.len();
    let whole = image::load_from_memory(&variant(&state, Quality::Preview).await.unwrap()).unwrap();

    // an upload records the frame's size from the header; the seeded
    // image did not come through one
    {
        use crate::db::schema::images;
        use diesel::prelude::*;
        let mut meta = metadata(&row(&state, &image));
        meta["NAXIS1"] = json!(whole.width());
        meta["NAXIS2"] = json!(whole.height());
        diesel::update(images::table.find(&image.id))
            .set(images::metadata.eq(Some(meta.to_string())))
            .execute(&mut state.db.get().unwrap())
            .unwrap();
    }

    // a master nothing else could have drawn: a smooth ramp, which a JPEG
    // keeps almost exactly
    {
        let ramp = image::RgbImage::from_fn(whole.width(), whole.height(), |x, y| {
            image::Rgb([(x * 2).min(255) as u8, (y * 2).min(255) as u8, 128])
        });
        let mut jpeg = std::io::Cursor::new(Vec::new());
        ramp.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        let state = state.clone();
        let rt = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let hfs = state.hoardfs.lock().unwrap();
            rt.block_on(hfs.add_variant(
                "user-alice",
                "/2026/m42.fits",
                super::quality(),
                jpeg.get_ref(),
                "image/jpeg",
            ))
            .unwrap();
        })
        .await
        .unwrap();
    }

    let router = crate::daemon::router(state.clone());
    let uri = format!("/api/images/{}/crop", image.id);
    let (w, h) = (whole.width() / 2, whole.height() / 2);
    let rect = json!({ "x": 4, "y": 8, "w": w, "h": h });
    let (status, _, body) = request(&router, "POST", &alice, &uri, Some(rect)).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let after = row(&state, &image);
    assert!(super::is_shown(&after), "still the refined picture");
    let cut = image::load_from_memory(&variant(&state, Quality::Preview).await.unwrap()).unwrap();
    assert_eq!((cut.width(), cut.height()), (w, h));
    // that part of the master (a JPEG of a JPEG, so nearly the same
    // pixels), and nothing like that part of the fast picture
    let part = |picture: &image::DynamicImage| {
        image::imageops::crop_imm(&picture.to_rgb8(), 4, 8, w, h).to_image()
    };
    let apart = |a: &image::RgbImage, b: &image::RgbImage| {
        let sum: u64 = a
            .as_raw()
            .iter()
            .zip(b.as_raw())
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        sum as f64 / a.as_raw().len() as f64
    };
    let master =
        image::load_from_memory(&variant(&state, super::quality()).await.unwrap()).unwrap();
    let from_master = apart(&part(&master), &cut.to_rgb8());
    let from_fast = apart(&part(&fast), &cut.to_rgb8());
    assert!(
        from_master < 3.0 && from_fast > 20.0,
        "{from_master} from the master, {from_fast} from the fast picture"
    );
    assert_eq!(
        fake.lock().unwrap().calls.len(),
        calls,
        "nothing was run again"
    );

    // a later pass shows the new picture cut the same way
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Shown
    );
    let again = image::load_from_memory(&variant(&state, Quality::Preview).await.unwrap()).unwrap();
    assert_eq!((again.width(), again.height()), (w, h));
    let master =
        image::load_from_memory(&variant(&state, super::quality()).await.unwrap()).unwrap();
    assert_eq!(
        (master.width(), master.height()),
        (whole.width(), whole.height())
    );
}

/// The pass against the real service, on a real stack. Not run by
/// `cargo test`; by hand:
///
/// ```text
/// ASTRA_REFINE_LIVE_URL=https://saspro.bcc.sh \
/// ASTRA_REFINE_LIVE_TOKEN_SOURCE=ho:saspro-mcp/token \
/// ASTRA_REFINE_LIVE_FITS=/path/to/stack.fit \
/// ASTRA_REFINE_LIVE_OUT=/some/dir \
///   cargo test --lib refine::tests::live -- --ignored --nocapture
/// ```
///
/// Writes the master, the preview before and the preview after into the
/// output directory, to look at.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the real service: see the comment"]
async fn live() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} not set"));
    let base = var("ASTRA_REFINE_LIVE_URL");
    let token = crate::mail::read_secret(&var("ASTRA_REFINE_LIVE_TOKEN_SOURCE")).unwrap();
    let stack = std::fs::read(var("ASTRA_REFINE_LIVE_FITS")).unwrap();
    let out = std::path::PathBuf::from(var("ASTRA_REFINE_LIVE_OUT"));
    std::fs::create_dir_all(&out).unwrap();

    let (state, _tmp, alice, _bob, image) = seeded().await;
    // the real stack in place of the seeded one
    {
        let (state, id) = (state.clone(), image.id.clone());
        let rt = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            use crate::db::schema::images;
            use diesel::prelude::*;
            let hfs = state.hoardfs.lock().unwrap();
            rt.block_on(hfs.put_file("user-alice", "/2026/m42.fits", &stack))
                .unwrap();
            let blob = hfs
                .get_file_info("user-alice", "/2026/m42.fits")
                .unwrap()
                .current_version
                .blob_id;
            diesel::update(images::table.find(&id))
                .set(images::blob_id.eq(Some(blob)))
                .execute(&mut state.db.get().unwrap())
                .unwrap();
        })
        .await
        .unwrap();
    }
    let image = row(&state, &image);
    std::fs::write(out.join("fast.jpg"), served(&state, &alice, &image).await).unwrap();

    let config = Config::new(Client::new(&base, &token).unwrap());
    let started = std::time::Instant::now();
    let outcome = pass::run(&state, &config, "alice", &image.id).await;
    let after = row(&state, &image);
    println!(
        "outcome: {outcome:?} in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    println!("refined: {:#}", metadata(&after)["refined"]);
    assert_eq!(outcome, Outcome::Shown);
    std::fs::write(
        out.join("refined.jpg"),
        served(&state, &alice, &after).await,
    )
    .unwrap();
    std::fs::write(
        out.join("master.jpg"),
        variant(&state, super::quality()).await.unwrap(),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pass_is_a_version_and_a_default_chosen_by_hand_is_left_alone() {
    let (state, _tmp, alice, _bob, image) = seeded().await;
    let (base, _fake) = service().await;
    let state = turned_on(state, config(&base));
    state.versions.set_users(&["alice"]);
    let router = crate::daemon::router(state.clone());
    let kinds = |state: &Arc<DaemonState>| -> Vec<(i32, String)> {
        crate::versions::list(state, &image.id)
            .unwrap()
            .into_iter()
            .map(|v| (v.seq, v.kind))
            .collect()
    };

    // The pass on upload: the look the upload got is kept, the refined
    // picture is the default
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Shown
    );
    let versions = crate::versions::list(&state, &image.id).unwrap();
    assert_eq!(
        kinds(&state),
        vec![(2, "refined".to_string()), (1, "fast".to_string())]
    );
    let (refined, fast) = (&versions[0], &versions[1]);
    assert!(refined.has_full && refined.master_key.is_some());
    assert!(!fast.has_full);
    let after = row(&state, &image);
    assert_eq!(
        after.default_version_id.as_deref(),
        Some(refined.id.as_str())
    );
    assert!(!after.default_pinned);

    // The owner goes back to the fast picture: that version, pinned
    let look = format!("/api/images/{}/look", image.id);
    let (status, _, body) = request(
        &router,
        "POST",
        &alice,
        &look,
        Some(json!({ "look": "fast" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let after = row(&state, &image);
    assert_eq!(after.default_version_id.as_deref(), Some(fast.id.as_str()));
    assert!(after.default_pinned);
    assert_eq!(kinds(&state).len(), 2, "no copy of the fast version");

    // A pass nobody asked for leaves it: one more version, not the default
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Stored
    );
    let after = row(&state, &image);
    assert_eq!(after.default_version_id.as_deref(), Some(fast.id.as_str()));
    assert_eq!(kinds(&state).len(), 3);
    let newest = crate::versions::list(&state, &image.id).unwrap().remove(0);
    assert_eq!((newest.seq, newest.kind.as_str()), (3, "refined"));

    // Choosing the refined look shows the newest pass's version
    let (status, _, body) = request(
        &router,
        "POST",
        &alice,
        &look,
        Some(json!({ "look": "refined" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let after = row(&state, &image);
    assert_eq!(
        after.default_version_id.as_deref(),
        Some(newest.id.as_str())
    );
    assert_eq!(kinds(&state).len(), 3);

    // A pass asked for by hand takes the default, whatever was pinned
    let (status, _, body) = request(
        &router,
        "POST",
        &alice,
        &format!("/api/images/{}/refine", image.id),
        Some(json!({ "gradient": "full" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    finished(&state).await;
    let after = row(&state, &image);
    let newest = crate::versions::list(&state, &image.id).unwrap().remove(0);
    assert_eq!((newest.seq, newest.kind.as_str()), (4, "refined"));
    assert_eq!(
        after.default_version_id.as_deref(),
        Some(newest.id.as_str())
    );
    assert!(!after.default_pinned);
    assert_eq!(
        serde_json::from_str::<Value>(newest.recipe.as_deref().unwrap()).unwrap()["gradient"],
        "full"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pass_the_owner_asked_for_takes_the_picture_from_one_they_processed() {
    let (state, _tmp, alice, _bob, image) = seeded().await;
    let (base, _fake) = service().await;
    let state = turned_on(state, config(&base));
    state.versions.set_users(&["alice"]);
    let router = crate::daemon::router(state.clone());

    // The owner's own picture, made in Process
    let (status, _, body) = request(
        &router,
        "POST",
        &alice,
        &format!("/api/images/{}/process", image.id),
        Some(json!({ "stretchMethod": "arcsinh" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let processed = row(&state, &image).default_version_id.expect("a version");

    // A pass nobody asked for is kept and leaves it
    assert_eq!(
        pass::run(&state, &config(&base), "alice", &image.id).await,
        Outcome::Stored
    );
    assert_eq!(
        row(&state, &image).default_version_id.as_deref(),
        Some(processed.as_str())
    );

    // One the owner asks for is the image's picture when it ends
    let (status, _, body) = request(
        &router,
        "POST",
        &alice,
        &format!("/api/images/{}/refine", image.id),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    finished(&state).await;
    let after = row(&state, &image);
    let newest = crate::versions::list(&state, &image.id).unwrap().remove(0);
    assert_eq!(newest.kind, "refined");
    assert_eq!(
        after.default_version_id.as_deref(),
        Some(newest.id.as_str())
    );
    assert!(super::is_shown(&after));
    // The processed one is still there to go back to
    assert!(crate::versions::get(&state, &image.id, &processed).is_ok());

    // Without versions the older rule stands: the owner's picture stays
    state.versions.set_users(&[]);
    let (status, _, _) = request(
        &router,
        "POST",
        &alice,
        &format!("/api/images/{}/process", image.id),
        Some(json!({ "stretchMethod": "arcsinh" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = request(
        &router,
        "POST",
        &alice,
        &format!("/api/images/{}/refine", image.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    finished(&state).await;
    assert!(!super::is_shown(&row(&state, &image)));
}
