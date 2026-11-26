//! The host side: render jobs, what the screens and the agent tools read,
//! and the events that keep a deck's slides current.

use chimaera_plugin_api::serde_json::{json, Map, Value};
use chimaera_plugin_api::{
    host, platform, Context, Event, JobEnd, Level, Plugin, ToolDef, ToolResult,
};

use crate::deck::{self, Clips, Manifest};
use crate::view;

pub struct Manimble;

type Obj = Map<String, Value>;

const DRIVER: &str = include_str!("driver.py");
const DRIVER_PATH: &str = "driver/manimble_driver.py";
const GUIDE: &str = include_str!("guide.md");
const DECKS_KEPT: usize = 12;
const FILES_KEPT: usize = 32;
const MANIFEST_MAX: u32 = 8 << 20;
/// How long after a screen last drew a deck its files still count as watched
/// (the host sweeps a plugin's watch set for ten minutes after a render).
const OPEN_MS: u64 = 10 * 60 * 1000;
/// Pictures in one tool answer (the host carries at most 8, 8 MiB in all).
const SHOW_MAX: usize = 6;
/// A deck is looked for this deep under the workspace root, in this many folders.
const FIND_DEPTH: usize = 4;
const FIND_FOLDERS: usize = 300;
const SKIP: [&str; 9] = [
    "node_modules",
    "target",
    "media",
    "__pycache__",
    "venv",
    "site-packages",
    "build",
    "dist",
    "cache",
];

const INSTRUCTIONS: &str = "Manimble decks (a folder of Python where every class with a construct method is a slide, usually <project>/deck/ with an order.txt) in this workspace: read manimble_guide before writing or changing slides, and edit the deck's .py files and order.txt directly. Never run manim or manim-slides yourself. After every change call manimble_slides {path} and LOOK at the pictures it returns; it also lists each slide that fails to render with its file and line. A slide is finished only when it renders and every build looks right. The user sees the same slides redraw beside the code. (These tools may be deferred: load them by name.)";

fn get(cx: &Context, key: &str) -> Value {
    host::state_get(cx, key)
        .ok()
        .flatten()
        .unwrap_or(Value::Null)
}

fn put(cx: &Context, key: &str, value: &Value) {
    if let Err(err) = host::state_put(cx, key, value) {
        host::log(
            Level::Warn,
            &format!("manimble: state {key} not kept: {err}"),
        );
    }
}

/// A capped map in host state: the entry `f` edits is the newest, and the
/// oldest go past `cap`.
fn edit_map(cx: &Context, key: &str, entry: &str, cap: usize, f: impl FnOnce(&mut Obj)) {
    let mut map = get(cx, key).as_object().cloned().unwrap_or_default();
    let mut item = map
        .remove(entry)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    f(&mut item);
    item.insert("touched".into(), json!(host::now_ms()));
    map.insert(entry.to_string(), Value::Object(item));
    while map.len() > cap {
        let oldest = map
            .iter()
            .min_by_key(|(_, v)| v["touched"].as_u64().unwrap_or(0))
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => map.remove(&k),
            None => break,
        };
    }
    put(cx, key, &Value::Object(map));
}

fn deck_state(cx: &Context, dir: &str) -> Value {
    get(cx, "decks")[dir].clone()
}

fn set_deck(cx: &Context, dir: &str, f: impl FnOnce(&mut Obj)) {
    edit_map(cx, "decks", dir, DECKS_KEPT, f);
}

fn known_decks(cx: &Context) -> Vec<String> {
    let map = get(cx, "decks").as_object().cloned().unwrap_or_default();
    let mut all: Vec<(u64, String)> = map
        .iter()
        .map(|(k, v)| (v["touched"].as_u64().unwrap_or(0), k.clone()))
        .collect();
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    all.into_iter().map(|(_, k)| k).collect()
}

fn manifest(cx: &Context, dir: &str) -> Option<Manifest> {
    let path = format!("{}/deck.json", deck::key(dir));
    let bytes = platform::output_read(cx, &path, 0, MANIFEST_MAX).ok()?;
    Manifest::parse(&bytes)
}

fn clips(cx: &Context, dir: &str) -> Option<Clips> {
    let path = format!("{}/clips.json", deck::key(dir));
    let bytes = platform::output_read(cx, &path, 0, MANIFEST_MAX).ok()?;
    let mut clips = Clips::parse(&bytes)?;
    // The clips are files in the deck, and can go (a clean checkout, a
    // deleted `slides/`): a slide has its animation only while the show
    // build's own record of it (`slides/<Slide>.json`) is still there.
    let built: Vec<String> = host::list(cx, &deck::join(dir, "slides"), 2_000)
        .map(|all| all.into_iter().map(|e| e.name).collect())
        .unwrap_or_default();
    clips.slides.retain(|s| {
        built
            .iter()
            .any(|name| name.strip_suffix(".json") == Some(s.name.as_str()))
    });
    Some(clips)
}

/// The file Manimble's show build rewrites as each slide's animation
/// lands: watched, so the screen counts along while a job builds.
fn clips_stamp(dir: &str) -> String {
    deck::join(dir, "slides/.manimble-built.json")
}

fn ago(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let s = host::now_ms().saturating_sub(ms) / 1000;
    Some(match s {
        0..=9 => "just now".to_string(),
        10..=89 => format!("{s} s ago"),
        90..=5399 => format!("{} min ago", (s + 30) / 60),
        5400..=129_599 => format!("{} h ago", (s + 1800) / 3600),
        _ => format!("{} days ago", s / 86_400),
    })
}

/// The Animation resolution setting as the engine's frame height (720,
/// 1080, 1440 or 2160); anything else is the engine's own default.
fn clip_height(setting: &str) -> u32 {
    match setting {
        "1080p" => 1080,
        "1440p" => 1440,
        "4K" => 2160,
        _ => 720,
    }
}

fn setting_text(cx: &Context, key: &str) -> String {
    platform::setting(cx, key)
        .as_ref()
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn absolute(root: &str, rel: &str) -> String {
    let root = root.trim_end_matches('/');
    if rel.is_empty() {
        root.to_string()
    } else {
        format!("{root}/{rel}")
    }
}

// ---- rendering ----

enum Start {
    /// What is on disk is already rendered.
    Ready,
    Job(String),
}

/// Render a deck unless it is rendered already. `force` renders even when
/// nothing is known to have changed (a click, an agent's check after an
/// edit); while a render runs it asks for one more after it.
fn start_render(cx: &Context, dir: &str, by: &str, force: bool) -> Result<Start, String> {
    let d = deck_state(cx, dir);
    if let Some(job) = d["job"].as_str() {
        if platform::job_status(cx, job)["state"] != "done" {
            if force {
                set_deck(cx, dir, |o| {
                    o.insert("dirty".into(), json!(true));
                });
            }
            return Ok(Start::Job(job.to_string()));
        }
        // Its event hasn't come (or was lost): take its result now.
        finish(cx, dir, job);
        if !force {
            return Ok(Start::Ready);
        }
    } else if !force && d["at"].is_u64() && d["stale"] != true {
        return Ok(Start::Ready);
    }
    let roots = platform::roots(cx);
    let key = deck::key(dir);
    platform::output_write(cx, DRIVER_PATH, DRIVER.as_bytes())?;
    let wall = platform::setting(cx, "timeout_s")
        .and_then(|v| v.as_u64())
        .unwrap_or(300)
        .clamp(60, 600);
    let mut args = vec![
        absolute(&roots.output, DRIVER_PATH),
        "render".to_string(),
        "--deck".to_string(),
        absolute(&roots.workspace, dir),
        "--out".to_string(),
        absolute(&roots.output, &key),
        "--deadline".to_string(),
        (wall - 20).to_string(),
    ];
    for (flag, setting) in [("--python", "python"), ("--engine", "engine")] {
        let value = setting_text(cx, setting);
        if !value.is_empty() {
            args.push(flag.to_string());
            args.push(value);
        }
    }
    let spec = json!({
        "program": "python3",
        "args": args,
        "cwd": "output:",
        "label": format!("Rendering {}", if dir.is_empty() { "the deck" } else { dir }),
        "priority": by,
        "wall_s": wall,
    });
    match platform::job_start(cx, &spec) {
        Ok(job) => {
            edit_map(cx, "jobs", &job, 32, |o| {
                o.insert("deck".into(), json!(dir));
            });
            set_deck(cx, dir, |o| {
                o.insert("job".into(), json!(job));
                o.insert("started".into(), json!(host::now_ms()));
                o.remove("dirty");
                o.remove("error");
            });
            for view in ["deck", "slides"] {
                platform::invalidate(cx, view);
            }
            Ok(Start::Job(job))
        }
        Err(err) => {
            let words = if err.contains("not found") {
                format!("python3 isn't on this computer ({err}). Manimble's engine needs it: install the Manimble app, or Python 3.")
            } else {
                err
            };
            set_deck(cx, dir, |o| {
                o.insert("error".into(), json!(words));
                o.insert("at".into(), json!(host::now_ms()));
                o.remove("stale");
            });
            Err(words)
        }
    }
}

/// How many times one press of Animate may start the job again after its
/// time limit, while each round builds more.
const CLIP_ROUNDS: u64 = 6;

/// Build the show's animations (Manimble's own show build), unless a job
/// is at it already. `round` counts the jobs one press has started.
fn start_clips(cx: &Context, dir: &str, round: u64) -> Result<(), String> {
    let d = deck_state(cx, dir);
    if let Some(job) = d["clips_job"].as_str() {
        if platform::job_status(cx, job)["state"] != "done" {
            return Ok(());
        }
        finish_clips(cx, dir, job);
        if deck_state(cx, dir)["clips_job"].is_string() {
            return Ok(());
        }
    }
    let roots = platform::roots(cx);
    let key = deck::key(dir);
    platform::output_write(cx, DRIVER_PATH, DRIVER.as_bytes())?;
    let wall: u64 = 600;
    let mut args = vec![
        absolute(&roots.output, DRIVER_PATH),
        "clips".to_string(),
        "--deck".to_string(),
        absolute(&roots.workspace, dir),
        "--out".to_string(),
        absolute(&roots.output, &key),
        "--deadline".to_string(),
        (wall - 30).to_string(),
    ];
    for (flag, setting) in [("--python", "python"), ("--engine", "engine")] {
        let value = setting_text(cx, setting);
        if !value.is_empty() {
            args.push(flag.to_string());
            args.push(value);
        }
    }
    args.push("--height".to_string());
    args.push(clip_height(&setting_text(cx, "animation_resolution")).to_string());
    let spec = json!({
        "program": "python3",
        "args": args,
        "cwd": "output:",
        "label": format!("Animating {}", if dir.is_empty() { "the deck" } else { dir }),
        "priority": if round == 0 { "user" } else { "background" },
        "wall_s": wall,
    });
    let built = clips(cx, dir).map_or(0, |c| c.slides.len());
    // Pictures from before slides carried their code's key can't be matched
    // with animations: render them again beside this.
    if manifest(cx, dir).is_some_and(|m| m.slides.iter().any(|s| s.src.is_empty())) {
        let _ = start_render(cx, dir, "background", true);
    }
    match platform::job_start(cx, &spec) {
        Ok(job) => {
            edit_map(cx, "jobs", &job, 32, |o| {
                o.insert("deck".into(), json!(dir));
                o.insert("kind".into(), json!("clips"));
            });
            set_deck(cx, dir, |o| {
                o.insert("clips_job".into(), json!(job));
                o.insert("clips_started".into(), json!(host::now_ms()));
                o.insert("clips_round".into(), json!(round));
                o.insert("clips_had".into(), json!(built));
                o.remove("clips_error");
            });
            watch(cx);
            for view in ["deck", "slides"] {
                platform::invalidate(cx, view);
            }
            Ok(())
        }
        Err(err) => {
            set_deck(cx, dir, |o| {
                o.insert("clips_error".into(), json!(err));
            });
            Err(err)
        }
    }
}

/// An animations job ended: say what went wrong if it gave nothing, go on
/// if the time limit came first and it was getting somewhere, draw again.
fn finish_clips(cx: &Context, dir: &str, job: &str) {
    let d = deck_state(cx, dir);
    if d["clips_job"].as_str() != Some(job) {
        return;
    }
    let status = platform::job_status(cx, job);
    let started = d["clips_started"].as_u64().unwrap_or(0);
    let c = clips(cx, dir).filter(|c| c.at + 2_000 >= started);
    let built = c.as_ref().map_or(0, |c| c.slides.len());
    let unfinished = status["timed_out"] == true
        || c.as_ref()
            .is_some_and(|c| matches!(c.state.as_str(), "partial" | "building"));
    let round = d["clips_round"].as_u64().unwrap_or(0);
    let again =
        unfinished && built as u64 > d["clips_had"].as_u64().unwrap_or(0) && round < CLIP_ROUNDS;
    let error = match &c {
        Some(c) if matches!(c.state.as_str(), "failed" | "missing") => {
            Some(if c.error.is_empty() {
                "Manimble's engine or a Python with Manim wasn't found.".to_string()
            } else {
                c.error.clone()
            })
        }
        Some(_) if unfinished && !again => Some(
            "The animations ran past their time limit. Animate again: what is built is kept."
                .to_string(),
        ),
        Some(_) => None,
        None => {
            let words = last_words(cx, job);
            Some(if words.is_empty() {
                "The animations job stopped without saying why.".to_string()
            } else {
                words
            })
        }
    };
    set_deck(cx, dir, |o| {
        o.remove("clips_job");
        match &error {
            Some(e) => o.insert("clips_error".into(), json!(e)),
            None => o.remove("clips_error"),
        };
    });
    if again {
        let _ = start_clips(cx, dir, round + 1);
    }
    for view in ["deck", "slides"] {
        platform::invalidate(cx, view);
    }
}

fn last_words(cx: &Context, job: &str) -> String {
    for file in ["stderr.log", "stdout.log"] {
        let Ok(bytes) = platform::output_read(cx, &format!(".jobs/{job}/{file}"), 0, 64 << 10)
        else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        if !lines.is_empty() {
            return lines[lines.len().saturating_sub(6)..].join("\n");
        }
    }
    String::new()
}

/// A render job ended: record it, tell the editor what fails, draw again,
/// and render once more if the deck changed meanwhile. Safe to call twice
/// (the event and a waiting tool both arrive here).
fn finish(cx: &Context, dir: &str, job: &str) {
    let d = deck_state(cx, dir);
    if d["job"].as_str() != Some(job) {
        return;
    }
    let status = platform::job_status(cx, job);
    let started = d["started"].as_u64().unwrap_or(0);
    let m = manifest(cx, dir);
    // The driver writes its manifest last: one older than the job is the
    // previous render's, and this job died first.
    let wrote = m.as_ref().is_some_and(|m| m.at + 2_000 >= started);
    let error = if wrote {
        None
    } else if status["timed_out"] == true {
        Some("The render ran past its time limit. Raise it in this plugin's settings, or render again: finished slides are kept.".to_string())
    } else {
        let words = last_words(cx, job);
        Some(if words.is_empty() {
            "The render stopped without saying why.".to_string()
        } else {
            words
        })
    };
    let again = d["dirty"] == true;
    set_deck(cx, dir, |o| {
        o.remove("job");
        o.remove("dirty");
        o.remove("stale");
        o.insert("at".into(), json!(host::now_ms()));
        match &error {
            Some(e) => o.insert("error".into(), json!(e)),
            None => o.remove("error"),
        };
    });
    let key = deck::key(dir);
    match m.as_ref().filter(|_| wrote) {
        Some(m) => {
            let _ = platform::publish(cx, "diagnostics/1", &key, &deck::diagnostics(m, dir));
        }
        None => {
            let _ = platform::unpublish(cx, "diagnostics/1", &key);
        }
    }
    watch(cx);
    for view in ["deck", "slides"] {
        platform::invalidate(cx, view);
    }
    if again {
        let _ = start_render(cx, dir, "background", true);
    }
}

/// Whether a change to this file can change a slide: code, the show's
/// order, Manim's settings, a plot's recipe.
fn feeds_a_slide(name: &str) -> bool {
    [".py", ".txt", ".cfg", ".json", ".tex", ".csv", ".tsv"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

/// Files whose change the host should tell us about beyond the claimed
/// ones (it hears an editor's save and an agent's write by itself, but a
/// change made in a terminal or in Manimble only through this set): every
/// file of each known deck that can change a slide, and its project's
/// pictures. The newest deck first, within the host's 256 paths.
fn watch(cx: &Context) {
    let decks = known_decks(cx);
    // While animations build, the stamp their build rewrites.
    let mut paths: Vec<String> = decks
        .iter()
        .filter(|dir| deck_state(cx, dir)["clips_job"].is_string())
        .map(|dir| clips_stamp(dir))
        .collect();
    for dir in decks {
        let assets = deck::join(deck::deck_dir(&dir), "assets");
        let folders = [(dir.clone(), true), (assets, false)];
        for (folder, code) in folders
            .iter()
            .filter(|(f, _)| !(f.is_empty() && !dir.is_empty()))
        {
            let at = if folder.is_empty() {
                "."
            } else {
                folder.as_str()
            };
            let Ok(entries) = host::list(cx, at, 400) else {
                continue;
            };
            for e in entries.iter().filter(|e| !e.is_dir && !e.is_symlink) {
                if !code || feeds_a_slide(&e.name) {
                    paths.push(deck::join(folder, &e.name));
                }
            }
        }
    }
    paths.truncate(256);
    if let Err(err) = platform::watch(cx, &paths) {
        host::log(Level::Warn, &format!("manimble: watch: {err}"));
    }
}

/// The known deck a changed file belongs to: one of its own files, or a
/// picture in its project's `assets/`.
fn deck_of_change(cx: &Context, path: &str) -> Option<String> {
    known_decks(cx).into_iter().find(|dir| {
        let own = if dir.is_empty() {
            !path.contains('/')
        } else {
            path.strip_prefix(dir.as_str())
                .is_some_and(|rest| rest.starts_with('/') && !rest[1..].contains('/'))
        };
        let assets = deck::join(deck::deck_dir(dir), "assets/");
        own || (!dir.is_empty() && path.starts_with(&assets))
    })
}

fn changed(cx: &Context, path: &str) {
    // An animation landed: count along.
    if let Some(dir) = path.strip_suffix("slides/.manimble-built.json") {
        if known_decks(cx)
            .iter()
            .any(|d| d == dir.trim_end_matches('/'))
        {
            for view in ["deck", "slides"] {
                platform::invalidate(cx, view);
            }
        }
        return;
    }
    let Some(dir) = deck_of_change(cx, path) else {
        return;
    };
    let d = deck_state(cx, &dir);
    let open = d["shown"]
        .as_u64()
        .is_some_and(|t| host::now_ms().saturating_sub(t) < OPEN_MS);
    let on = platform::setting(cx, "render_on_change")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if open && on {
        let _ = start_render(cx, &dir, "background", true);
    } else {
        set_deck(cx, &dir, |o| {
            o.insert("stale".into(), json!(true));
        });
    }
}

/// A screen is drawing this deck: remember it, and render it if what is on
/// disk may be newer than its pictures.
fn shown(cx: &Context, dir: &str) {
    let d = deck_state(cx, dir);
    let now = host::now_ms();
    // Nobody watched its files since the last draw: they may have changed.
    let unwatched = d["shown"]
        .as_u64()
        .is_some_and(|t| now.saturating_sub(t) > OPEN_MS);
    set_deck(cx, dir, |o| {
        o.insert("shown".into(), json!(now));
        if unwatched {
            o.insert("stale".into(), json!(true));
        }
    });
    put(cx, "current", &json!(dir));
    // The watch set is the host's and lives in memory: say it again now and
    // then (a new file, a reinstalled plugin), never on every draw.
    let watched = get(cx, "watched").as_u64().unwrap_or(0);
    if d.is_null() || now.saturating_sub(watched) > 60_000 {
        put(cx, "watched", &json!(now));
        watch(cx);
    }
    let _ = start_render(cx, dir, "user", false);
}

// ---- finding decks ----

fn looks_like_deck(names: &[(String, bool)]) -> bool {
    let has = |n: &str| names.iter().any(|(name, dir)| !dir && name == n);
    let python = names
        .iter()
        .any(|(name, dir)| !dir && name.ends_with(".py"));
    python && (has("order.txt") || (has("manim.cfg") && has("common.py")))
}

/// Deck folders under the workspace root, nearest first; bounded, and only
/// when a screen or a tool has no deck to show.
fn find_decks(cx: &Context) -> Vec<String> {
    let mut found = Vec::new();
    let mut level = vec![String::new()];
    let mut listed = 0;
    for _ in 0..=FIND_DEPTH {
        let mut next = Vec::new();
        for dir in level {
            if listed >= FIND_FOLDERS {
                break;
            }
            listed += 1;
            let Ok(entries) = host::list(cx, if dir.is_empty() { "." } else { &dir }, 2000) else {
                continue;
            };
            let names: Vec<(String, bool)> = entries
                .iter()
                .filter(|e| !e.is_symlink)
                .map(|e| (e.name.clone(), e.is_dir))
                .collect();
            if looks_like_deck(&names) {
                found.push(dir.clone());
                continue;
            }
            for (name, is_dir) in names {
                if is_dir && !name.starts_with('.') && !SKIP.contains(&name.as_str()) {
                    next.push(deck::join(&dir, &name));
                }
            }
        }
        level = next;
    }
    found.truncate(DECKS_KEPT);
    found
}

/// The deck a tool call means: the folder it names (or the folder of the
/// file it names), else the one in use, else the only one here.
fn deck_for(cx: &Context, args: &Value) -> Result<String, String> {
    let path = args["path"]
        .as_str()
        .unwrap_or("")
        .trim()
        .trim_start_matches("./")
        .trim_end_matches('/');
    if path.starts_with('/') || path.split('/').any(|p| p == "..") {
        return Err("path is relative to the workspace: the deck folder, or a file in it".into());
    }
    if !path.is_empty() && path != "." {
        return match host::stat(cx, path) {
            Ok(st) if st.is_dir => Ok(path.to_string()),
            Ok(_) => Ok(deck::deck_dir(path).to_string()),
            Err(err) => Err(format!("{path}: {err}")),
        };
    }
    if let Some(dir) = get(cx, "current").as_str() {
        return Ok(dir.to_string());
    }
    let found = find_decks(cx);
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err("No Manimble deck found in this workspace. Give path: the deck folder (the one holding the slide .py files and order.txt).".into()),
        many => Err(format!(
            "Several decks here; give path, one of: {}",
            many.iter().map(|d| if d.is_empty() { "." } else { d.as_str() }).collect::<Vec<_>>().join(", ")
        )),
    }
}

// ---- the agent's answer ----

fn answer(cx: &Context, dir: &str, args: &Value) -> ToolResult {
    let d = deck_state(cx, dir);
    let name = if dir.is_empty() { "the deck" } else { dir };
    let Some(m) = manifest(cx, dir) else {
        return ToolResult::error(format!(
            "{name} couldn't be rendered: {}",
            d["error"].as_str().unwrap_or("nothing was written")
        ));
    };
    match m.state.as_str() {
        "missing" => {
            return ToolResult::error(format!(
                "Manimble's engine can't run on this computer: no {} was found (looked in: {}). Ask the user to install the Manimble app, or to set a Python with Manim and the engine folder in the Manimble plugin's settings. Don't try to render the deck another way.",
                if m.missing == "python" { "Python that has Manim" } else { "Manimble engine" },
                m.looked.join(", ")
            ));
        }
        "failed" => {
            return ToolResult::error(format!("{name} couldn't be rendered: {}", m.error));
        }
        _ => {}
    }
    if let Some(err) = d["error"].as_str() {
        return ToolResult::error(format!("{name} couldn't be rendered: {err}"));
    }
    let key = deck::key(dir);
    let roots = platform::roots(cx);
    let folder = absolute(&roots.output, &key);
    let mut t = format!(
        "{name}: {} slides in the show, {} builds{}{}.\n",
        m.shown(),
        m.builds(),
        match m.slides.len() - m.shown() {
            0 => String::new(),
            n => format!(", {n} unused"),
        },
        if m.engine_version.is_empty() {
            String::new()
        } else {
            format!(", rendered by Manimble {}", m.engine_version)
        },
    );
    if m.state == "partial" {
        t.push_str("The render ran out of time before every slide was drawn; call manimble_slides again for the rest.\n");
    }
    let failing: Vec<usize> = (0..m.slides.len())
        .filter(|i| !m.slides[*i].error.is_empty())
        .collect();
    if failing.is_empty() {
        t.push_str("Every slide renders.\n");
    } else {
        t.push_str(&format!("\n{} to fix:\n", failing.len()));
        for i in &failing {
            t.push_str(&format!("{}\n", deck::slide_line(&m, *i, dir)));
        }
    }
    let wanted = args["slides"]
        .as_str()
        .map(|s| deck::parse_slides(s, &m))
        .unwrap_or_default();
    let every_build = args["builds"].as_bool() == Some(true);
    if wanted.is_empty() {
        if args["slides"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        {
            t.push_str("\nNo slide matches what you asked for; these are the slides:\n");
        } else {
            t.push('\n');
        }
        for (i, sheet) in m.sheets.iter().take(SHOW_MAX).enumerate() {
            let first = i * 12 + 1;
            let last = (first + 11).min(m.shown());
            t.push_str(&format!(
                "Slides {first}–{last} (each slide's last build), numbered:\n![slides {first}-{last}](output:{key}/{sheet})\n"
            ));
        }
        t.push('\n');
        for i in 0..m.slides.len() {
            t.push_str(&format!("{}\n", deck::slide_line(&m, i, dir)));
        }
        t.push_str("\nLook closely with slides=\"3\" (a number, a range or a class name; add builds=true for every build).\n");
    } else {
        let mut pictures = 0;
        for i in &wanted {
            let s = &m.slides[*i];
            t.push_str(&format!("\n{}\n", deck::slide_line(&m, *i, dir)));
            let builds: Vec<usize> = if every_build {
                (0..s.builds.len()).collect()
            } else {
                s.builds.len().checked_sub(1).into_iter().collect()
            };
            for b in builds {
                if pictures >= SHOW_MAX {
                    continue;
                }
                pictures += 1;
                let build = &s.builds[b];
                let file = if build.jpg.is_empty() {
                    &build.png
                } else {
                    &build.jpg
                };
                let alt = format!("{} build {} of {}", s.name, b + 1, s.builds.len());
                t.push_str(&format!("![{alt}](output:{key}/{file})\n"));
            }
            if s.stale {
                t.push_str(
                    "  (This picture is the slide's last good render; the code now fails.)\n",
                );
            }
            t.push_str(&deck::objects_text(s, dir));
        }
        if pictures >= SHOW_MAX {
            t.push_str(&format!(
                "\n(At most {SHOW_MAX} pictures an answer: ask for fewer slides at a time to see the rest.)\n"
            ));
        }
    }
    t.push_str(&format!(
        "\nBoxes are in slide pixels ({}×{}) from the top-left. Every build's picture is listed in {folder}/deck.json.\n",
        m.size.0, m.size.1
    ));
    ToolResult::text(t)
}

// ---- the screens ----

fn selection(cx: &Context, file: &str) -> Value {
    get(cx, "sel")[file].clone()
}

fn select(cx: &Context, file: &str, f: impl FnOnce(&mut Obj)) {
    edit_map(cx, "sel", file, FILES_KEPT, f);
}

fn file_view(cx: &Context, file: &str) -> Value {
    let dir = deck::deck_dir(file);
    let key = deck::key(dir);
    let d = deck_state(cx, dir);
    let m = manifest(cx, dir);
    let c = clips(cx, dir);
    let sel = selection(cx, file);
    view::file(
        &view::Deck {
            dir,
            key: &key,
            manifest: m.as_ref(),
            rendering: d["job"].is_string(),
            job_error: d["error"].as_str(),
            ago: m.as_ref().and_then(|m| ago(m.at)),
            goto: None,
            clips: c.as_ref(),
            animating: d["clips_job"].is_string(),
            clips_error: d["clips_error"].as_str(),
        },
        &view::Shown {
            file,
            mode: sel["mode"].as_str().unwrap_or("split"),
        },
    )
}

fn overview(cx: &Context) -> Value {
    let mut decks = known_decks(cx);
    for dir in get(cx, "found")
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !decks.iter().any(|d| d == dir) {
            decks.push(dir.to_string());
        }
    }
    let current = get(cx, "current")
        .as_str()
        .map(str::to_string)
        .or_else(|| decks.first().cloned());
    let Some(dir) = current else {
        return view::overview(None, &decks);
    };
    let key = deck::key(&dir);
    let d = deck_state(cx, &dir);
    let m = manifest(cx, &dir);
    let c = clips(cx, &dir);
    let goto = get(cx, "goto");
    view::overview(
        Some(&view::Deck {
            dir: &dir,
            key: &key,
            manifest: m.as_ref(),
            rendering: d["job"].is_string(),
            job_error: d["error"].as_str(),
            ago: m.as_ref().and_then(|m| ago(m.at)),
            goto: (goto["dir"] == dir.as_str())
                .then(|| goto["slide"].as_str().zip(goto["n"].as_u64()))
                .flatten(),
            clips: c.as_ref(),
            animating: d["clips_job"].is_string(),
            clips_error: d["clips_error"].as_str(),
        }),
        &decks,
    )
}

fn claimed(args: &Value) -> Result<String, String> {
    let file = args["file"].as_str().ok_or("which file?")?;
    if file.starts_with('/') || file.split('/').any(|p| p == "..") {
        return Err("not a workspace file".into());
    }
    Ok(file.to_string())
}

impl Plugin for Manimble {
    fn tools() -> Vec<ToolDef> {
        vec![
            ToolDef::new(
                "manimble_slides",
                "Render a Manimble deck (a Manim Slides project) with Manimble's own engine and SEE it: answers with pictures (a numbered contact sheet of the show, or chosen slides at full size), every slide that fails to render with its file and line, and for chosen slides each object with the line of code that made it. Call it after every change to a deck. Unchanged slides are cached, so it usually takes a few seconds (up to about 45 s the first time).",
                json!({"type": "object", "properties": {
                    "path": {"type": "string", "description": "The deck folder (holding the slide .py files and order.txt) or a file in it, workspace-relative. Leave out when the workspace has one deck."},
                    "slides": {"type": "string", "description": "Slides to show at full size: numbers in the show (\"3\", \"2-5,9\") or class names. Leave out for the contact sheet and the list of slides."},
                    "builds": {"type": "boolean", "description": "With slides: every build of each (one picture a click) instead of only the last."},
                }}),
            ),
            ToolDef::new(
                "manimble_guide",
                "START HERE before writing or changing slides in a Manimble deck: how a deck is put together (one class per slide, builds, order.txt), how to write code that stays editable on Manimble's canvas, and how to check your work.",
                json!({"type": "object", "properties": {}}),
            ),
        ]
    }

    fn instructions() -> Option<String> {
        Some(INSTRUCTIONS.into())
    }

    fn call_tool(cx: Context, name: &str, args: Value) -> ToolResult {
        match name {
            "manimble_guide" => ToolResult::text(GUIDE),
            "manimble_slides" => {
                let dir = match deck_for(&cx, &args) {
                    Ok(dir) => dir,
                    Err(e) => return ToolResult::error(e),
                };
                put(&cx, "args", &json!({"deck": dir, "args": args}));
                put(&cx, "current", &json!(dir));
                // An agent asks right after writing, before the change event:
                // always render (unchanged slides come from the cache).
                match start_render(&cx, &dir, "agent", true) {
                    Ok(Start::Ready) => answer(&cx, &dir, &args),
                    Ok(Start::Job(job)) => ToolResult::wait(
                        job,
                        "The deck is still rendering; call manimble_slides again in a few seconds.",
                    ),
                    Err(e) => ToolResult::error(e),
                }
            }
            other => ToolResult::error(format!("unknown tool {other}")),
        }
    }

    fn tool_resume(cx: Context, _name: &str, job: &str) -> ToolResult {
        let Some(dir) = get(&cx, "jobs")[job]["deck"].as_str().map(str::to_string) else {
            return ToolResult::error("that render is no longer known; call manimble_slides again");
        };
        finish(&cx, &dir, job);
        let kept = get(&cx, "args");
        let args = if kept["deck"].as_str() == Some(dir.as_str()) {
            kept["args"].clone()
        } else {
            json!({})
        };
        answer(&cx, &dir, &args)
    }

    fn render(cx: Context, view: &str, args: Value) -> Result<Value, String> {
        match view {
            "deck" => {
                let file = claimed(&args)?;
                shown(&cx, deck::deck_dir(&file));
                Ok(file_view(&cx, &file))
            }
            "slides" => {
                if get(&cx, "current").is_null() && known_decks(&cx).is_empty() {
                    put(&cx, "found", &json!(find_decks(&cx)));
                }
                let current = get(&cx, "current")
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| get(&cx, "found")[0].as_str().map(str::to_string));
                if let Some(dir) = current {
                    shown(&cx, &dir);
                }
                Ok(overview(&cx))
            }
            other => Err(format!("no view {other}")),
        }
    }

    fn on_action(
        cx: Context,
        view: &str,
        action: &str,
        payload: Value,
    ) -> Result<Option<Value>, String> {
        match (view, action) {
            ("deck", "mode" | "render") => {
                let file = claimed(&payload)?;
                if action == "mode" {
                    let mode = payload["value"]
                        .as_str()
                        .filter(|m| matches!(*m, "code" | "slides"))
                        .unwrap_or("split");
                    select(&cx, &file, |o| {
                        o.insert("mode".into(), json!(mode));
                    });
                } else {
                    let _ = start_render(&cx, deck::deck_dir(&file), "user", true);
                }
                Ok(Some(file_view(&cx, &file)))
            }
            ("deck", "animate") => {
                let file = claimed(&payload)?;
                let _ = start_clips(&cx, deck::deck_dir(&file), 0);
                Ok(Some(file_view(&cx, &file)))
            }
            ("slides", "animate") => {
                let dir = payload["dir"].as_str().ok_or("which deck?")?;
                if !known_decks(&cx).iter().any(|d| d == dir) {
                    return Err("not a deck this plugin has shown".into());
                }
                let _ = start_clips(&cx, dir, 0);
                Ok(Some(overview(&cx)))
            }
            ("slides", "render") => {
                let dir = payload["dir"].as_str().ok_or("which deck?")?.to_string();
                let _ = start_render(&cx, &dir, "user", true);
                Ok(Some(overview(&cx)))
            }
            ("slides", "deck") => {
                let dir = payload["value"].as_str().ok_or("which deck?")?.to_string();
                if dir.starts_with('/') || dir.split('/').any(|p| p == "..") {
                    return Err("not a workspace folder".into());
                }
                shown(&cx, &dir);
                Ok(Some(overview(&cx)))
            }
            ("slides", "show") => {
                let dir = payload["dir"].as_str().ok_or("which deck?")?;
                let slide = payload["slide"].as_str().ok_or("which slide?")?;
                put(
                    &cx,
                    "goto",
                    &json!({"dir": dir, "slide": slide, "n": host::now_ms()}),
                );
                Ok(Some(overview(&cx)))
            }
            ("slides", "find") => {
                put(&cx, "found", &json!(find_decks(&cx)));
                if let Some(dir) = get(&cx, "found")[0].as_str().map(str::to_string) {
                    if get(&cx, "current").is_null() {
                        shown(&cx, &dir);
                    }
                }
                Ok(Some(overview(&cx)))
            }
            _ => Err(format!("{view} has no action {action}")),
        }
    }

    fn on_event(cx: Context, event: Event) -> Option<String> {
        match event {
            Event::JobFinished(JobEnd { id, .. }) => {
                let job = get(&cx, "jobs")[id.as_str()].clone();
                if let Some(dir) = job["deck"].as_str() {
                    if job["kind"] == "clips" {
                        finish_clips(&cx, dir, &id);
                    } else {
                        finish(&cx, dir, &id);
                    }
                }
            }
            Event::FileChanged(path) | Event::FileSaved(path) => changed(&cx, &path),
            Event::SettingsChanged(key) => {
                // Another Python or engine may draw what the last one couldn't.
                if key == "python" || key == "engine" {
                    for dir in known_decks(&cx) {
                        set_deck(&cx, &dir, |o| {
                            o.insert("stale".into(), json!(true));
                            o.remove("error");
                        });
                    }
                }
                for view in ["deck", "slides"] {
                    platform::invalidate(&cx, view);
                }
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deck_folder_is_told_from_any_python_folder() {
        let f = |names: &[&str]| -> Vec<(String, bool)> {
            names.iter().map(|n| (n.to_string(), false)).collect()
        };
        assert!(looks_like_deck(&f(&[
            "order.txt",
            "slides.py",
            "common.py"
        ])));
        assert!(looks_like_deck(&f(&["manim.cfg", "common.py", "s01.py"])));
        assert!(!looks_like_deck(&f(&["order.txt", "notes.md"])));
        assert!(!looks_like_deck(&f(&["main.py", "utils.py"])));
        assert!(!looks_like_deck(&[
            ("order.txt".into(), true),
            ("a.py".into(), false)
        ]));
    }

    #[test]
    fn the_guide_and_instructions_fit_what_the_host_carries() {
        assert!(INSTRUCTIONS.len() < 1200, "{}", INSTRUCTIONS.len());
        assert!(GUIDE.len() < 16 << 10);
        assert!(DRIVER.contains("manimble.rpc"));
    }

    #[test]
    fn animation_resolution_is_the_engines_frame_height() {
        assert_eq!(clip_height("720p"), 720);
        assert_eq!(clip_height("1080p"), 1080);
        assert_eq!(clip_height("1440p"), 1440);
        assert_eq!(clip_height("4K"), 2160);
        // An unset or unknown value is the engine's default.
        assert_eq!(clip_height(""), 720);
        assert_eq!(clip_height("8K"), 720);
    }

    #[test]
    fn paths_join_onto_the_roots() {
        assert_eq!(absolute("/w/", ""), "/w");
        assert_eq!(absolute("/w", "talk/deck"), "/w/talk/deck");
    }
}
