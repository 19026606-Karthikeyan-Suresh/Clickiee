//! Measures "Show me how" against recorded screens.
//!
//! `walk_eval_live` replays every fixture through the app's real planner and
//! matcher with local Ollama, and prints how many tasks end at the right
//! control. Run it with:
//!
//! ```text
//! cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture walk_eval_live
//! ```
//!
//! `CLICKIEE_EVAL_MODEL` picks the text model (default `qwen3:8b`) and
//! `CLICKIEE_EVAL_ONLY` keeps only fixtures whose id contains that text.
//! The runner can't replay completion or UI Automation timing: "first step"
//! covers building the control list, planning and matching on a recorded
//! tree. The real start-to-ring time comes from the `first_step` debug log.

use super::{
    AppInfo, ExpectedAction, PlannedStep, Role, TargetSpec,
    fixture::{Fixture, Hop, Screen, TEXT_HOP},
    matching::{self, Candidate},
    needs, routes,
};
use crate::{
    platform::{Frame, Native, Rect, TextRecognition},
    services::{ai, settings::Settings},
    walkthrough::{VISION_MAX_EDGE, geometry},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// The same cap the UI Automation worker puts on the control list.
const CONTROLS_LIMIT: usize = 300;
/// The planner works from the control list only when it has this many.
const MIN_CONTROLS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// A whole route was pointed at in order, or nothing was planned for an impossible task.
    Right,
    /// A confident match that is not where any route goes.
    WrongPoint,
    /// A control was not found, even after one re-plan.
    CantFind,
    /// The plan ended before the route did.
    Short,
}

impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::WrongPoint => "WRONG POINT",
            Self::CantFind => "can't find",
            Self::Short => "short",
        }
    }
}

struct Run {
    id: String,
    outcome: Outcome,
    hit: usize,
    expected: usize,
    stats: Vec<ai::CallStats>,
    first_step: Duration,
    planned: Vec<String>,
}

/// The control labels the planner is given for a screen: the app's real functions.
fn controls_of(fixture: &Fixture, screen: &Screen) -> Vec<matching::Control> {
    let all = matching::planner_controls(&visible(fixture, screen), &screen.title, &[], CONTROLS_LIMIT);
    matching::offer(all, &fixture.goal, app_info(fixture).is_site(), matching::OFFERED)
}

/// The controls a search of the guided window would see on `screen`. A fixture
/// whose id ends in `two-windows` also holds another window's copy of every
/// control; only the front window is searched.
fn visible(fixture: &Fixture, screen: &Screen) -> Vec<Candidate> {
    let front_only = fixture.id.ends_with("two-windows");
    screen
        .nodes
        .iter()
        .filter(|node| !front_only || node.window_rank == 0)
        .cloned()
        .collect()
}

/// The largest enabled document or text box in the front window, where a
/// "select text" step points.
fn text_area(nodes: &[Candidate]) -> Option<Rect> {
    nodes
        .iter()
        .filter(|node| node.role == Role::TextField && node.enabled && !node.offscreen)
        .min_by_key(|node| (node.window_rank, std::cmp::Reverse(node.rect.area())))
        .map(|node| node.rect)
}

/// Where a planned step would be pointed on `nodes`, or `None` when it would not be found.
fn ground(step: &PlannedStep, nodes: &[Candidate]) -> Option<Rect> {
    if step.action == ExpectedAction::Select {
        return text_area(nodes);
    }
    let found = matching::best(nodes, &step.target)?;
    found.is_confident().then(|| nodes[found.index].rect)
}

fn expected_rect(hop: &Hop, nodes: &[Candidate]) -> Option<Rect> {
    if hop.name == TEXT_HOP {
        return text_area(nodes);
    }
    nodes
        .iter()
        .find(|node| hop.is(node))
        .map(|node| node.rect)
}

fn inside(point: (i32, i32), rect: Rect) -> bool {
    point.0 >= rect.x && point.0 < rect.right() && point.1 >= rect.y && point.1 < rect.bottom()
}

/// Plans a fixture's first screen. An empty plan is `Ok(vec![])`.
async fn plan(settings: &Settings, fixture: &Fixture) -> Result<Vec<PlannedStep>, String> {
    let screen = &fixture.screens[0];
    let nodes = visible(fixture, screen);
    let app = app_info(fixture);
    // The same steps the app takes before it shows the first step: a known
    // route if there is one, else the model, then the selection step.
    let steps = match routes::known(&fixture.goal, &app, &nodes) {
        Some(steps) => steps,
        None => {
            let controls = controls_of(fixture, screen);
            let input = ai::PlanInput { goal: &fixture.goal, app: &app, controls: &controls, done: &[] };
            ai::route(settings, &input).await?
        }
    };
    Ok(needs::with_selection(steps, screen.selection, &fixture.goal, &fixture.app.exe))
}

/// The app a fixture was recorded from, as the planner is told it.
fn app_info(fixture: &Fixture) -> AppInfo {
    let app = &fixture.app;
    AppInfo { exe: app.exe.clone(), name: app.name.clone(), version: app.version.clone(), store: app.store, site: app.site.clone() }
}

/// Re-plans once from `screen` after a step could not be found. Nothing, or an error, is `[]`.
async fn replan(
    settings: &Settings,
    fixture: &Fixture,
    screen: &Screen,
    done: &[String],
) -> Vec<PlannedStep> {
    let finished: Vec<String> = done.iter().map(|label| matching::normalize(label)).collect();
    let mut controls = controls_of(fixture, screen);
    controls.retain(|control| control.kind == "drop-down" || !finished.contains(&matching::normalize(&control.name)));
    let app = app_info(fixture);
    let input = ai::PlanInput { goal: &fixture.goal, app: &app, controls: &controls, done };
    ai::route(settings, &input).await.unwrap_or_default()
}

async fn run_fixture(settings: &Settings, fixture: &Fixture) -> Run {
    let started = Instant::now();
    ai::take_calls();
    let expected = fixture.routes.iter().map(Vec::len).min().unwrap_or(0);
    let mut run = Run {
        id: fixture.id.clone(),
        outcome: Outcome::Short,
        hit: 0,
        expected,
        stats: Vec::new(),
        first_step: Duration::ZERO,
        planned: Vec::new(),
    };
    let mut steps = match plan(settings, fixture).await {
        Ok(steps) => steps,
        Err(message) => {
            println!("  {}: planning failed: {message}", fixture.id);
            run.outcome = Outcome::CantFind;
            run.first_step = started.elapsed();
            run.stats = ai::take_calls();
            return run;
        }
    };
    run.planned = steps.iter().map(|step| step.target.label.clone()).collect();

    let mut alive: Vec<usize> = (0..fixture.routes.len()).collect();
    let mut replanned_at = None;
    let mut index = 0;
    run.outcome = if steps.is_empty() {
        if fixture.routes.is_empty() { Outcome::Right } else { Outcome::CantFind }
    } else if fixture.routes.is_empty() {
        // The planner invented a way to do something this app can't do.
        Outcome::WrongPoint
    } else {
        loop {
            let Some(step) = steps.get(index).cloned() else {
                break Outcome::Short;
            };
            let (mut hits, mut elsewhere) = (Vec::new(), false);
            let mut screen_for_replan = 0;
            for (position, &route) in alive.iter().enumerate() {
                let hop = &fixture.routes[route][index];
                let screen = &fixture.screens[hop.screen];
                if position == 0 {
                    screen_for_replan = hop.screen;
                }
                let nodes = visible(fixture, screen);
                let Some(found) = ground(&step, &nodes) else {
                    continue;
                };
                match expected_rect(hop, &nodes) {
                    Some(wanted) if inside(found.center(), wanted) => hits.push(route),
                    _ => elsewhere = true,
                }
            }
            if index == 0 {
                run.first_step = started.elapsed();
            }
            if !hits.is_empty() {
                alive = hits;
                index += 1;
                run.hit += 1;
                if alive.iter().any(|&route| fixture.routes[route].len() == index) {
                    break Outcome::Right;
                }
                continue;
            }
            if elsewhere {
                break Outcome::WrongPoint;
            }
            if replanned_at == Some(index) {
                break Outcome::CantFind;
            }
            replanned_at = Some(index);
            let done: Vec<String> = steps[..index].iter().map(|step| step.target.label.clone()).collect();
            let fresh = replan(settings, fixture, &fixture.screens[screen_for_replan], &done).await;
            if fresh.is_empty() {
                break Outcome::CantFind;
            }
            steps.truncate(index);
            steps.extend(fresh);
        }
    };
    if run.first_step.is_zero() {
        run.first_step = started.elapsed();
    }
    run.stats = ai::take_calls();
    run
}

fn median(mut values: Vec<u128>) -> u128 {
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

/// Asks Ollama to drop the model from memory, so the next call is a cold start.
async fn unload(http: &reqwest::Client, model: &str) {
    let _ = http
        .post("http://127.0.0.1:11434/api/chat")
        .json(&json!({"model": model, "messages": [], "keep_alive": 0}))
        .send()
        .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
}

/// The share of the model on the GPU, from `/api/ps` (`size_vram / size`).
async fn gpu_percent(http: &reqwest::Client, model: &str) -> Option<u64> {
    let ps: Value = http.get("http://127.0.0.1:11434/api/ps").send().await.ok()?.json().await.ok()?;
    ps["models"].as_array()?.iter().find_map(|entry| {
        let name = entry["name"].as_str()?;
        let (size, vram) = (entry["size"].as_u64()?, entry["size_vram"].as_u64()?);
        (name == model || name.split(':').next() == Some(model)).then(|| if size == 0 { 0 } else { vram * 100 / size })
    })
}

#[tokio::test]
#[ignore = "needs local Ollama"]
async fn walk_eval_live() {
    let model = std::env::var("CLICKIEE_EVAL_MODEL").unwrap_or_else(|_| "qwen3:8b".into());
    let only = std::env::var("CLICKIEE_EVAL_ONLY").unwrap_or_default();
    let settings = Settings { text_model: model.clone(), ..Settings::default() };
    let fixtures: Vec<Fixture> = Fixture::load_all()
        .unwrap()
        .into_iter()
        .map(|fixture| Fixture { goal: crate::analysis::actions::guide::question(&fixture.goal), ..fixture })
        .filter(|fixture| fixture.id.contains(&only))
        .filter(|fixture| {
            let controls = controls_of(fixture, &fixture.screens[0]).len();
            // Before the route planner there is no picture to plan from.
            controls >= MIN_CONTROLS || {
                println!("skipping {}: only {controls} controls on its first screen", fixture.id);
                false
            }
        })
        .collect();
    assert!(!fixtures.is_empty(), "no fixtures to run");
    let http = reqwest::Client::new();

    // Cold: drop the model, then time loading it and the first plan.
    unload(&http, &model).await;
    let cold_started = Instant::now();
    ai::warm(&settings, || {}).await;
    let warm_up = cold_started.elapsed();
    ai::take_calls();

    let mut runs = Vec::new();
    for fixture in &fixtures {
        let run = run_fixture(&settings, fixture).await;
        println!(
            "{:<28} {:<11} hit {}/{}  calls {}  first step {} ms  planned {:?}",
            run.id,
            run.outcome.label(),
            run.hit,
            run.expected,
            run.stats.len(),
            run.first_step.as_millis(),
            run.planned
        );
        runs.push(run);
    }

    let tasks = runs.iter().filter(|run| run.outcome == Outcome::Right).count();
    let (hit, expected) = runs.iter().fold((0, 0), |(h, e), run| (h + run.hit, e + run.expected));
    let wrong = runs.iter().filter(|run| run.outcome == Outcome::WrongPoint).count();
    let cant = runs.iter().filter(|run| matches!(run.outcome, Outcome::CantFind | Outcome::Short)).count();
    let total_calls: usize = runs.iter().map(|run| run.stats.len()).sum();
    let per_walk = total_calls as f64 / runs.len() as f64;
    let cold = warm_up + runs[0].first_step;
    let warm = median(runs.iter().skip(1).map(|run| run.first_step.as_millis()).collect());
    // Calls after the first that needed more than a second to load the model.
    let reloads = runs.iter().flat_map(|run| run.stats.iter()).skip(1).filter(|call| call.load_ms > 1000).count();
    let gpu = gpu_percent(&http, &model).await.map_or("n/a".to_owned(), |percent| format!("{percent}%"));

    println!("model {model}  gpu {gpu}  tasks {tasks}/{}  steps hit {hit}/{expected}  wrong points {wrong}  can't find {cant}", runs.len());
    println!(
        "model calls/walk {per_walk:.1}  first step warm {warm} ms (median)  first step cold {} ms  reloads {reloads}",
        cold.as_millis()
    );

    let report = json!({
        "model": model, "gpu": gpu, "tasks_right": tasks, "tasks": runs.len(), "steps_hit": hit, "steps_expected": expected,
        "wrong_points": wrong, "cant_find": cant, "calls_per_walk": per_walk, "first_step_warm_ms": warm,
        "first_step_cold_ms": cold.as_millis() as u64, "reloads": reloads,
        "first_call_load_ms": runs.iter().flat_map(|run| run.stats.iter()).next().map_or(0, |call| call.load_ms),
        "fixtures": runs.iter().map(|run| json!({
            "id": run.id, "outcome": run.outcome.label(), "hit": run.hit, "expected": run.expected,
            "calls": run.stats.len(), "first_step_ms": run.first_step.as_millis() as u64, "planned": run.planned,
        })).collect::<Vec<_>>(),
    });
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("walk-eval");
    std::fs::create_dir_all(&dir).unwrap();
    let text = serde_json::to_string_pretty(&report).unwrap();
    std::fs::write(dir.join("latest.json"), &text).unwrap();
    std::fs::write(dir.join(format!("{}.json", model.replace([':', '/'], "-"))), text).unwrap();
}

/// Decodes a PNG into top-down BGRA, the order captured frames use.
fn bgra_from_png(path: &std::path::Path) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buffer).unwrap();
    let mut bgra = Vec::with_capacity(info.width as usize * info.height as usize * 4);
    match info.color_type {
        png::ColorType::Rgba => {
            for px in buffer[..info.buffer_size()].chunks_exact(4) {
                bgra.extend([px[2], px[1], px[0], px[3]]);
            }
        }
        png::ColorType::Rgb => {
            for px in buffer[..info.buffer_size()].chunks_exact(3) {
                bgra.extend([px[2], px[1], px[0], 255]);
            }
        }
        other => panic!("unsupported PNG color type {other:?}"),
    }
    (info.width, info.height, bgra)
}

/// Locates three labelled buttons (and one label that is not there) in
/// drawn windows of four sizes, through the app's own image preparation and
/// `ai::locate`. A hit means the centre of the mapped box is inside the button.
/// The pictures come from the script in the plan (task 0.6).
#[tokio::test]
#[ignore = "needs local Ollama and a vision model"]
async fn walk_vision_live() {
    let settings = Settings::default();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("walk-vision");
    let step = |label: &str| PlannedStep {
        instruction: format!("Click {label}."),
        target: TargetSpec { label: label.into(), role: Role::Button, near: String::new(), ..Default::default() },
        action: ExpectedAction::Click,
        hint: String::new(),
        needs_selection: false,
    };
    let (mut hits, mut absent_ok, mut tried) = (0, 0, 0);
    for (w, h) in [(1344, 952), (1000, 700), (815, 610), (420, 300)] {
        let (width, height, pixels) = bgra_from_png(&dir.join(format!("{w}x{h}.png")));
        assert_eq!((width, height), (w, h));
        let frame_rect = Rect::new(0, 0, w as i32, h as i32);
        let frame = Frame::new(frame_rect, pixels).unwrap();
        let masked = Native::mask_scaled(frame, VISION_MAX_EDGE).unwrap();
        let buttons = [
            ("Settings", Rect::new(w as i32 - 110, 48, 100, 32)),
            ("Apply", Rect::new(w as i32 - 220, h as i32 - 60, 100, 32)),
            ("Word wrap", Rect::new(60, (h / 2) as i32, 100, 32)),
        ];
        let mut line = format!("{w}x{h} sent as {:?}:", masked.png_size);
        for (label, button) in buttons {
            tried += 1;
            let found = ai::locate(&settings, &masked, &step(label)).await;
            let hit = match &found {
                Ok(Some(bbox)) => geometry::image_to_desktop(*bbox, masked.rect, masked.png_size)
                    .is_some_and(|rect| inside(rect.center(), button)),
                _ => false,
            };
            hits += usize::from(hit);
            line.push_str(&format!("  {label} {}", if hit { "hit" } else { "MISS" }));
        }
        let absent = matches!(ai::locate(&settings, &masked, &step("Bold")).await, Ok(None));
        absent_ok += usize::from(absent);
        line.push_str(&format!("  Bold {}", if absent { "absent" } else { "FOUND?" }));
        println!("{line}");
    }
    println!("vision hits {hits}/{tried}  absent labels reported absent {absent_ok}/4");
}

/// What the planner is offered for the first screen of the Windows 11 font-size fixture.
#[test]
fn the_planner_is_offered_real_controls_only() {
    let fixture = Fixture::load(&Fixture::path("notepad11-font-size")).unwrap();
    let screen = &fixture.screens[0];
    let names: Vec<String> =
        controls_of(&fixture, screen).into_iter().map(|control| control.name).collect();
    for wanted in ["Settings", "Bold", "View"] {
        assert!(names.iter().any(|name| name == wanted), "{wanted} missing from {names:?}");
    }
    for unwanted in ["Untitled", "Close Tab", "Vertical"] {
        assert!(!names.iter().any(|name| name.starts_with(unwanted)), "{unwanted} offered in {names:?}");
    }
}

/// Matching a hop's name with no role must find the recorded node: if it
/// can't, the planner can name a control and the app still can't point at it.
#[test]
fn walk_grounding_offline() {
    for fixture in Fixture::load_all().unwrap() {
        for route in &fixture.routes {
            for hop in route.iter().filter(|hop| hop.name != super::fixture::TEXT_HOP) {
                let screen = &fixture.screens[hop.screen];
                let nodes = visible(&fixture, screen);
                let spec = TargetSpec { label: hop.name.clone(), role: hop.role.unwrap_or(Role::Other), near: hop.near.clone(), id: hop.id.clone(), page: app_info(&fixture).is_site() };
                let settled = matching::settle(&nodes, &spec, false, 8, 0.5);
                let found = settled.best.map(|(index, _)| &nodes[index]);
                assert!(
                    found.is_some_and(|node| hop.is(node)),
                    "{}: {:?} on screen {} matched {:?}",
                    fixture.id,
                    hop.name,
                    hop.screen,
                    found.map(|node| (&node.name, &node.id)),
                );
            }
        }
    }
}
