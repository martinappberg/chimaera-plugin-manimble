//! A deck as the driver's manifest describes it, and what follows from it
//! without the host: where a deck lives, which slide a file shows, where an
//! error points, what an agent is told. Pure: data in, data out.

use chimaera_plugin_api::serde_json::{json, Value};

/// One build of a slide: what the audience sees when that step has finished.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Build {
    /// The picture, relative to the deck's output folder.
    pub png: String,
    /// A JPEG of the same picture, when the PNG is too large for a tool answer.
    pub jpg: String,
    pub notes: String,
}

/// Something on a slide Manimble tracks: a text, a formula, a picture, a shape.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Object {
    pub kind: String,
    pub value: String,
    /// `file.py:line` of the statement that made it, relative to the deck.
    pub loc: String,
    /// Its box in slide pixels: x0, y0, x1, y1 from the top-left.
    pub rect: [f64; 4],
    /// The first build that shows it (from 0).
    pub build: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slide {
    /// The class name.
    pub name: String,
    /// Its file, relative to the deck folder.
    pub file: String,
    pub line: u32,
    pub end_line: u32,
    pub hidden: bool,
    /// In the show (`order.txt`), as opposed to an unused class.
    pub shown: bool,
    pub error: String,
    /// The builds are the last good render: the code no longer runs.
    pub stale: bool,
    pub builds: Vec<Build>,
    pub notes: String,
    pub objects: Vec<Object>,
    /// The driver's key for the code that draws the slide: animations built
    /// for another key are of older code.
    pub src: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Manifest {
    /// `ok`, `partial` (the time limit came first), `missing` (no Python
    /// with Manim, or no engine) or `failed`.
    pub state: String,
    pub at: u64,
    pub took_ms: u64,
    pub slides: Vec<Slide>,
    pub sheets: Vec<String>,
    pub size: (u32, u32),
    pub error: String,
    /// `python` or `engine`, when `state` is `missing`.
    pub missing: String,
    pub looked: Vec<String>,
    pub engine_version: String,
}

/// One build's animation: a Manim Slides clip in the deck's `slides/`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Clip {
    /// The file, relative to the deck folder.
    pub file: String,
    /// A video (the other kind is a picture: nothing to play).
    pub video: bool,
    pub looped: bool,
    /// The show moves on by itself when it ends.
    pub auto: bool,
    pub rate: f64,
}

/// One slide's clips, and the key of the code they were built from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlideClips {
    pub name: String,
    pub src: String,
    pub clips: Vec<Clip>,
}

/// What the clips job wrote (`clips.json`): the animations built so far.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Clips {
    /// `building`, `ok`, `partial` (the time limit came first), `missing`
    /// or `failed`.
    pub state: String,
    pub at: u64,
    /// How many slides the show has.
    pub of: usize,
    pub slides: Vec<SlideClips>,
    /// Slides whose animation did not build, with the build's last words.
    pub failed: Vec<(String, String)>,
    pub error: String,
}

impl Clips {
    pub fn parse(bytes: &[u8]) -> Option<Clips> {
        let v: Value = chimaera_plugin_api::serde_json::from_slice(bytes).ok()?;
        if v["v"].as_u64() != Some(1) || !v["state"].is_string() {
            return None;
        }
        let slides = v["slides"]
            .as_object()
            .map(|all| {
                all.iter()
                    .map(|(name, s)| SlideClips {
                        name: name.clone(),
                        src: text(s, "src"),
                        clips: s["clips"]
                            .as_array()
                            .map(|all| all.iter().map(one_clip).collect())
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let failed = v["failed"]
            .as_object()
            .map(|all| {
                all.iter()
                    .map(|(name, why)| (name.clone(), why.as_str().unwrap_or("").to_string()))
                    .collect()
            })
            .unwrap_or_default();
        Some(Clips {
            state: text(&v, "state"),
            at: number(&v, "at"),
            of: number(&v, "of") as usize,
            slides,
            failed,
            error: text(&v, "error"),
        })
    }

    /// This slide's clips, while they are still its animation: built from
    /// the code it has now, one for each of its builds.
    pub fn of_slide(&self, s: &Slide) -> Option<&[Clip]> {
        let mine = self.slides.iter().find(|c| c.name == s.name)?;
        (!s.src.is_empty()
            && mine.src == s.src
            && !mine.clips.is_empty()
            && mine.clips.len() == s.builds.len())
        .then_some(mine.clips.as_slice())
    }

    /// Why this slide has no animation, when its build failed.
    pub fn failure(&self, name: &str) -> Option<&str> {
        self.failed
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, why)| why.as_str())
    }
}

fn one_clip(v: &Value) -> Clip {
    let file = text(v, "file");
    // A clip lives in the deck folder; anything else is not ours to show.
    let inside = !file.is_empty() && !file.starts_with('/') && !file.split('/').any(|p| p == "..");
    Clip {
        video: inside && v["kind"] == "video",
        file: if inside { file } else { String::new() },
        looped: v["loop"] == true,
        auto: v["auto"] == true,
        rate: v["rate"].as_f64().filter(|r| *r > 0.0).unwrap_or(1.0),
    }
}

impl Manifest {
    /// The slides a show plays: in `order.txt`, not hidden, rendering.
    pub fn played(&self) -> impl Iterator<Item = &Slide> {
        self.slides
            .iter()
            .filter(|s| s.shown && !s.hidden && !s.builds.is_empty() && s.error.is_empty())
    }
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

fn number(v: &Value, key: &str) -> u64 {
    v[key]
        .as_u64()
        .or_else(|| v[key].as_f64().map(|f| f.max(0.0) as u64))
        .unwrap_or(0)
}

impl Manifest {
    /// The driver's `deck.json`; `None` for anything else.
    pub fn parse(bytes: &[u8]) -> Option<Manifest> {
        let v: Value = chimaera_plugin_api::serde_json::from_slice(bytes).ok()?;
        if v["v"].as_u64() != Some(1) || !v["state"].is_string() {
            return None;
        }
        let slides = v["slides"]
            .as_array()
            .map(|all| all.iter().map(slide).collect())
            .unwrap_or_default();
        let list = |key: &str| -> Vec<String> {
            v[key]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(Manifest {
            state: text(&v, "state"),
            at: number(&v, "at"),
            took_ms: number(&v, "took_ms"),
            slides,
            sheets: list("sheets"),
            size: (
                v["size"][0].as_u64().unwrap_or(1280) as u32,
                v["size"][1].as_u64().unwrap_or(720) as u32,
            ),
            error: text(&v, "error"),
            missing: text(&v, "missing"),
            looked: list("looked"),
            engine_version: text(&v, "engine_version"),
        })
    }

    /// The slides of the show, in order: (number from 1, index, slide).
    pub fn show(&self) -> impl Iterator<Item = (usize, usize, &Slide)> {
        self.slides
            .iter()
            .enumerate()
            .filter(|(_, s)| s.shown)
            .enumerate()
            .map(|(n, (i, s))| (n + 1, i, s))
    }

    pub fn shown(&self) -> usize {
        self.slides.iter().filter(|s| s.shown).count()
    }

    pub fn builds(&self) -> usize {
        self.slides
            .iter()
            .filter(|s| s.shown)
            .map(|s| s.builds.len())
            .sum()
    }

    pub fn errors(&self) -> usize {
        self.slides.iter().filter(|s| !s.error.is_empty()).count()
    }

    /// A slide's number in the show, if it is in it.
    pub fn number_of(&self, index: usize) -> Option<usize> {
        self.show().find(|(_, i, _)| *i == index).map(|(n, _, _)| n)
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.slides.iter().position(|s| s.name == name)
    }

    /// The slide a file opens on: the first one written in it, in the show
    /// before unused ones; a file with no slide (common.py, order.txt) opens
    /// on the first slide of the show.
    pub fn first_in(&self, file_name: &str) -> Option<usize> {
        let in_file = |shown: bool| {
            self.slides
                .iter()
                .position(|s| s.file == file_name && s.shown == shown)
        };
        in_file(true)
            .or_else(|| in_file(false))
            .or_else(|| self.slides.iter().position(|s| s.shown))
            .or(if self.slides.is_empty() {
                None
            } else {
                Some(0)
            })
    }
}

fn slide(v: &Value) -> Slide {
    let builds = v["builds"]
        .as_array()
        .map(|all| {
            all.iter()
                .map(|b| Build {
                    png: text(b, "png"),
                    jpg: text(b, "jpg"),
                    notes: text(b, "notes"),
                })
                .filter(|b| !b.png.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let objects = v["objects"]
        .as_array()
        .map(|all| {
            all.iter()
                .map(|o| {
                    let mut rect = [0.0; 4];
                    for (i, slot) in rect.iter_mut().enumerate() {
                        *slot = o["box"][i].as_f64().unwrap_or(0.0);
                    }
                    Object {
                        kind: text(o, "kind"),
                        value: text(o, "value"),
                        loc: text(o, "loc"),
                        rect,
                        build: number(o, "build") as usize,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Slide {
        name: text(v, "name"),
        file: text(v, "file"),
        line: number(v, "line") as u32,
        end_line: number(v, "end_line") as u32,
        hidden: v["hidden"].as_bool() == Some(true),
        shown: v["shown"].as_bool() != Some(false),
        error: text(v, "error"),
        stale: v["stale"].as_bool() == Some(true),
        builds,
        notes: text(v, "notes"),
        objects,
        src: text(v, "src"),
    }
}

/// The folder of a workspace-relative file (`talk/deck/slides.py` →
/// `talk/deck`); the workspace root is the empty string.
pub fn deck_dir(file: &str) -> &str {
    file.rsplit_once('/').map_or("", |(dir, _)| dir)
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{}/{name}", dir.trim_end_matches('/'))
    }
}

/// What a deck is called on screen: its project folder (`talk/deck` →
/// `talk`), else the folder itself.
pub fn title(dir: &str) -> &str {
    let dir = dir.trim_end_matches('/');
    let (parent, last) = dir.rsplit_once('/').unwrap_or(("", dir));
    if last == "deck" && !parent.is_empty() {
        file_name(parent)
    } else if last.is_empty() {
        "deck"
    } else {
        last
    }
}

/// The deck's own top-level folder in the plugin's output folder: readable,
/// and distinct for every deck path (FNV-1a over the path).
pub fn key(dir: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in dir.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let slug: String = title(dir)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(24)
        .collect();
    format!("deck-{}-{:08x}", slug.trim_matches('-'), hash as u32)
}

/// Where a slide's error points: (workspace path, line, the message alone).
/// The engine ends an error with `(at file.py:23: the line)` when the failing
/// line is in the deck.
pub fn error_place(slide: &Slide, dir: &str) -> (String, u32, String) {
    let fallback = || {
        (
            join(dir, &slide.file),
            slide.line.max(1),
            slide.error.trim().to_string(),
        )
    };
    let Some(at) = slide.error.rfind("(at ") else {
        return fallback();
    };
    let rest = &slide.error[at + 4..];
    let mut parts = rest.splitn(3, ':');
    let (Some(file), Some(line)) = (parts.next(), parts.next()) else {
        return fallback();
    };
    let Ok(line) = line.trim().trim_end_matches(')').parse::<u32>() else {
        return fallback();
    };
    if file.is_empty() || file.contains("..") || file.starts_with('/') {
        return fallback();
    }
    let message = slide.error[..at].trim();
    (
        join(dir, file),
        line.max(1),
        if message.is_empty() {
            slide.error.trim().to_string()
        } else {
            message.to_string()
        },
    )
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The deck's render errors as `diagnostics/1` items: marks in the editor,
/// and the problems list.
pub fn diagnostics(m: &Manifest, dir: &str) -> Value {
    let items: Vec<Value> = m
        .slides
        .iter()
        .filter(|s| !s.error.is_empty())
        .take(200)
        .map(|s| {
            let (file, line, message) = error_place(s, dir);
            json!({
                "file": file,
                "severity": "error",
                "line": line,
                "message": clip(&format!("{} doesn't render: {message}", s.name), 600),
                "source": "manimble",
            })
        })
        .collect();
    json!({ "items": items })
}

/// The slides an agent asked for: numbers in the show (`3`, `2-5,9`) or class
/// names, separated by commas or spaces. Indexes into `slides`, in the order
/// asked, each once.
pub fn parse_slides(spec: &str, m: &Manifest) -> Vec<usize> {
    let by_number: Vec<usize> = m.show().map(|(_, i, _)| i).collect();
    let mut out: Vec<usize> = Vec::new();
    let mut push = |i: usize| {
        if !out.contains(&i) {
            out.push(i);
        }
    };
    for part in spec.split([',', ' ', ';']).filter(|p| !p.is_empty()) {
        if let Some(i) = m.find(part) {
            push(i);
            continue;
        }
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim().parse::<usize>(), b.trim().parse::<usize>()),
            None => (part.parse::<usize>(), part.parse::<usize>()),
        };
        if let (Ok(a), Ok(b)) = (a, b) {
            for n in a..=b.min(a.saturating_add(200)) {
                if let Some(i) = n.checked_sub(1).and_then(|n| by_number.get(n)) {
                    push(*i);
                }
            }
        }
    }
    out
}

/// One line about a slide, for an agent: its number, name, source and state.
pub fn slide_line(m: &Manifest, index: usize, dir: &str) -> String {
    let s = &m.slides[index];
    let number = m
        .number_of(index)
        .map_or_else(|| "unused".to_string(), |n| n.to_string());
    let mut line = format!(
        "{number}. {} ({}:{})",
        s.name,
        join(dir, &s.file),
        s.line.max(1)
    );
    match s.builds.len() {
        0 => {}
        1 => line.push_str(" · 1 build"),
        n => line.push_str(&format!(" · {n} builds")),
    }
    if s.hidden {
        line.push_str(" · hidden");
    }
    if !s.error.is_empty() {
        let (file, at, message) = error_place(s, dir);
        line.push_str(&format!(
            " · DOES NOT RENDER at {file}:{at}: {}",
            clip(&message, 400)
        ));
    }
    line
}

/// What is on a slide, for an agent: each object with the line that made it
/// and its box, so "the label on the right" has an address in the code.
pub fn objects_text(s: &Slide, dir: &str) -> String {
    let mut out = String::new();
    for o in s.objects.iter().take(40) {
        let what = if o.value.is_empty() {
            o.kind.clone()
        } else {
            format!("{} {:?}", o.kind, clip(&o.value, 60))
        };
        let [x0, y0, x1, y1] = o.rect;
        out.push_str(&format!(
            "  - {what} — {} — box {:.0},{:.0} {:.0}×{:.0}{}\n",
            join(dir, &o.loc),
            x0,
            y0,
            (x1 - x0).max(0.0),
            (y1 - y0).max(0.0),
            if s.builds.len() > 1 {
                format!(" — from build {}", o.build + 1)
            } else {
                String::new()
            },
        ));
    }
    if s.objects.len() > 40 {
        out.push_str(&format!("  - … and {} more\n", s.objects.len() - 40));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest::parse(
            json!({
                "v": 1, "state": "ok", "at": 5, "took_ms": 2100, "size": [1280, 720],
                "engine_version": "0.4.6", "sheets": ["sheets/sheet-1-ab.jpg"],
                "slides": [
                    {"name": "Title", "file": "slides.py", "line": 6, "end_line": 12, "shown": true,
                     "builds": [{"png": "cache/Title/k/stop0.png"}],
                     "objects": [{"kind": "text", "value": "hello", "loc": "slides.py:8",
                                  "box": [559.5, 268.0, 720.4, 326.0], "build": 0}]},
                    {"name": "Method", "file": "method.py", "line": 4, "shown": true, "hidden": true,
                     "builds": [{"png": "a.png"}, {"png": "b.png", "notes": "say this"}, {"png": "c.png"}]},
                    {"name": "Broken", "file": "method.py", "line": 30, "shown": true, "builds": [],
                     "error": "name 'Txt' is not defined  (at method.py:33: t = Txt(\"x\"))"},
                    {"name": "Spare", "file": "spare.py", "line": 2, "shown": false,
                     "builds": [{"png": "s.png"}]},
                ],
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn a_manifest_reads_and_anything_else_does_not() {
        let m = manifest();
        assert_eq!(m.slides.len(), 4);
        assert_eq!((m.shown(), m.builds(), m.errors()), (3, 4, 1));
        assert_eq!(m.slides[0].objects[0].rect[2], 720.4);
        assert_eq!(m.slides[1].builds[1].notes, "say this");
        assert!(m.slides[1].hidden && !m.slides[3].shown);
        assert!(Manifest::parse(b"{}").is_none());
        assert!(Manifest::parse(b"not json").is_none());
        assert!(Manifest::parse(br#"{"v": 2, "state": "ok"}"#).is_none());
    }

    #[test]
    fn a_missing_engine_says_where_it_looked() {
        let m = Manifest::parse(
            br#"{"v":1,"state":"missing","missing":"engine","looked":["/Applications/Manimble.app/Contents/Resources/engine"],"slides":[]}"#,
        )
        .unwrap();
        assert_eq!(
            (m.state.as_str(), m.missing.as_str()),
            ("missing", "engine")
        );
        assert_eq!(m.looked.len(), 1);
    }

    #[test]
    fn decks_have_folders_titles_and_distinct_keys() {
        assert_eq!(deck_dir("talk/deck/slides.py"), "talk/deck");
        assert_eq!(deck_dir("slides.py"), "");
        assert_eq!(title("talk/deck"), "talk");
        assert_eq!(title("deck"), "deck");
        assert_eq!(title("a/My Talk"), "My Talk");
        assert_eq!(title(""), "deck");
        assert_eq!(join("", "x.py"), "x.py");
        assert_eq!(join("a/deck", "x.py"), "a/deck/x.py");
        let (a, b) = (key("v6/deck"), key("v7/deck"));
        assert!(
            a.starts_with("deck-v6-") && b.starts_with("deck-v7-"),
            "{a} {b}"
        );
        assert_ne!(key("a/x/deck"), key("b/x/deck"));
        assert!(key("Qualifying Exams/Oral — proposal/deck")
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }

    #[test]
    fn a_file_opens_on_its_own_first_slide() {
        let m = manifest();
        assert_eq!(m.first_in("method.py"), Some(1));
        assert_eq!(m.first_in("spare.py"), Some(3));
        assert_eq!(m.first_in("common.py"), Some(0));
        assert_eq!(m.first_in("order.txt"), Some(0));
        assert_eq!((m.number_of(2), m.number_of(3)), (Some(3), None));
    }

    #[test]
    fn an_error_points_at_its_line() {
        let m = manifest();
        let (file, line, message) = error_place(&m.slides[2], "talk/deck");
        assert_eq!((file.as_str(), line), ("talk/deck/method.py", 33));
        assert_eq!(message, "name 'Txt' is not defined");
        let mut plain = m.slides[2].clone();
        plain.error = "LaTeX failed".into();
        assert_eq!(
            error_place(&plain, "d"),
            ("d/method.py".into(), 30, "LaTeX failed".into())
        );
        plain.error = "bad (at ../../etc/passwd:3: x)".into();
        assert_eq!(error_place(&plain, "d").0, "d/method.py");
        let items = diagnostics(&m, "talk/deck");
        assert_eq!(items["items"].as_array().unwrap().len(), 1);
        assert_eq!(items["items"][0]["line"], 33);
        assert_eq!(items["items"][0]["severity"], "error");
    }

    #[test]
    fn slides_are_asked_for_by_number_or_name() {
        let m = manifest();
        assert_eq!(parse_slides("2", &m), vec![1]);
        assert_eq!(parse_slides("1-2, Spare", &m), vec![0, 1, 3]);
        assert_eq!(parse_slides("Method,2,9", &m), vec![1]);
        assert!(parse_slides("", &m).is_empty());
        assert!(parse_slides("0, 99, nope", &m).is_empty());
    }

    #[test]
    fn an_agent_reads_where_things_are() {
        let m = manifest();
        assert_eq!(
            slide_line(&m, 0, "talk/deck"),
            "1. Title (talk/deck/slides.py:6) · 1 build"
        );
        assert!(slide_line(&m, 1, "d").ends_with("· 3 builds · hidden"));
        assert!(slide_line(&m, 2, "d").contains("DOES NOT RENDER at d/method.py:33"));
        assert!(slide_line(&m, 3, "d").starts_with("unused. Spare"));
        let text = objects_text(&m.slides[0], "talk/deck");
        assert!(
            text.contains("text \"hello\" — talk/deck/slides.py:8 — box 560,268 161×58"),
            "{text}"
        );
    }

    #[test]
    fn clips_are_a_slides_only_while_they_match_it() {
        let mut m = manifest();
        m.slides[1].src = "k".into();
        let c = Clips::parse(
            json!({"v": 1, "state": "partial", "at": 7, "of": 3,
                "slides": {"Method": {"src": "k", "clips": [
                    {"file": "slides/files/Method/1.mp4", "kind": "video"},
                    {"file": "../../etc/passwd", "kind": "video"},
                    {"file": "slides/files/Method/3.png", "kind": "image", "auto": true, "rate": 2.0}]}},
                "failed": {"Broken": "boom"}})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let clips = c
            .of_slide(&m.slides[1])
            .expect("three clips for three builds");
        assert!(clips[0].video && clips[0].rate == 1.0);
        // A path out of the deck is no clip; a picture is nothing to play.
        assert!(!clips[1].video && clips[1].file.is_empty());
        assert!(!clips[2].video && clips[2].auto && clips[2].rate == 2.0);
        assert_eq!(c.failure("Broken"), Some("boom"));
        // Another key (the code changed), or another number of builds.
        m.slides[1].src = "k2".into();
        assert!(c.of_slide(&m.slides[1]).is_none());
        m.slides[1].src = "k".into();
        m.slides[1].builds.pop();
        assert!(c.of_slide(&m.slides[1]).is_none());
        assert!(Clips::parse(b"{}").is_none());
        // The show plays what is in order.txt, not hidden, and renders.
        assert_eq!(
            manifest()
                .played()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["Title"]
        );
    }
}
