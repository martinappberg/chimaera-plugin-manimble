//! The screens as `ui/1` trees: a deck file's view (its code beside its
//! slides) and the Manimble tab (the whole show). Pure: data in, trees out.

use chimaera_plugin_api::serde_json::{json, Value};
use chimaera_plugin_api::ui;

use crate::deck::{self, Clips, Manifest, Slide};

/// Speaker notes one screen carries, in bytes (a screen is at most 256 KiB,
/// and the slides' pictures and places need their share).
const NOTES_BUDGET: usize = 96 << 10;

pub const INSTALL_URL: &str = "https://pachterlab.github.io/Manimble/getting-started/installation/";

/// What a screen knows about one deck.
pub struct Deck<'a> {
    /// The deck folder, workspace-relative.
    pub dir: &'a str,
    /// Its folder in the plugin's output folder.
    pub key: &'a str,
    pub manifest: Option<&'a Manifest>,
    pub rendering: bool,
    /// Why the last job gave no manifest (python3 missing, it crashed).
    pub job_error: Option<&'a str>,
    pub ago: Option<String>,
    /// The slide someone asked to see (its name), and a number that changes
    /// each time they ask: the viewer goes there again on a new number.
    pub goto: Option<(&'a str, u64)>,
    /// The animations built so far.
    pub clips: Option<&'a Clips>,
    /// An animations job is running.
    pub animating: bool,
    /// Why the last animations job gave nothing.
    pub clips_error: Option<&'a str>,
}

impl Deck<'_> {
    /// How many of the show's slides have their animation, and how many
    /// slides the show plays.
    fn animated(&self) -> (usize, usize) {
        let Some(m) = self.manifest else {
            return (0, 0);
        };
        let have = self.clips.map_or(0, |c| {
            m.played().filter(|s| c.of_slide(s).is_some()).count()
        });
        (have, m.played().count())
    }
}

/// The file view's own state: which file, and which side of it.
pub struct Shown<'a> {
    pub file: &'a str,
    /// `split`, `code` or `slides`.
    pub mode: &'a str,
}

fn picture(key: &str, path: &str) -> String {
    format!("output:{key}/{path}")
}

fn status(d: &Deck) -> Value {
    let (state, label) = match d.manifest {
        _ if d.rendering => ("busy", "Rendering…".to_string()),
        _ if d.job_error.is_some() => ("bad", "Couldn't render".to_string()),
        None => ("idle", "Not rendered".to_string()),
        Some(m) if m.state == "missing" => ("warn", "Manimble not found".to_string()),
        Some(m) if m.state == "failed" => ("bad", "Couldn't render".to_string()),
        Some(m) => {
            let slides = match m.shown() {
                1 => "1 slide".to_string(),
                n => format!("{n} slides"),
            };
            match m.errors() {
                0 if m.state == "partial" => ("warn", format!("{slides} · ran out of time")),
                0 => ("ok", slides),
                1 => ("bad", format!("{slides} · 1 doesn't render")),
                n => ("bad", format!("{slides} · {n} don't render")),
            }
        }
    };
    let mut node = json!({"type": "status", "text": label, "state": state});
    if let (Some(ago), false) = (&d.ago, d.rendering) {
        node["detail"] = json!(ago);
    }
    node
}

/// The way to the show's animations: a button while slides lack theirs,
/// the count while they build, nothing once every slide has its own.
fn animate(d: &Deck, payload: Value) -> Option<Value> {
    let (have, of) = d.animated();
    if of == 0 {
        return None;
    }
    if d.animating {
        return Some(json!({"type": "status", "state": "busy",
            "text": format!("Animating · {have} of {of}")}));
    }
    (have < of).then(|| {
        json!({"type": "button", "label": "Animate", "action": "animate", "icon": "play",
            "payload": payload,
            "title": "Build the animations the show plays. Manimble's own show build: it writes slides/ in the deck and media/ beside it, as presenting in Manimble does."})
    })
}

/// What is wrong with the animations, with what to do.
fn clip_notices(d: &Deck) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(err) = d.clips_error {
        out.push(json!({"type": "callout", "tone": "bad",
            "title": "The animations couldn't be built", "text": err}));
    }
    let (Some(m), Some(c), false) = (d.manifest, d.clips, d.animating) else {
        return out;
    };
    // A slide whose animation failed and that still has none: it plays as
    // its pictures.
    let failed: Vec<(&str, &str)> = m
        .played()
        .filter(|s| c.of_slide(s).is_none())
        .filter_map(|s| c.failure(&s.name).map(|why| (s.name.as_str(), why)))
        .collect();
    if let Some((name, why)) = failed.first() {
        let last = why
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        let title = match failed.len() {
            1 => format!("No animation for {name}"),
            n => format!("No animation for {name} and {} more", n - 1),
        };
        out.push(json!({"type": "callout", "tone": "warn", "title": title,
            "text": format!("The show plays its pictures instead. {last}")}));
    }
    out
}

/// What is wrong with the deck as a whole, with its fix.
fn deck_notices(d: &Deck) -> Vec<Value> {
    let mut out = Vec::new();
    // The last job gave nothing (no python3, it crashed, it ran out of
    // time): what the screen shows is older than the deck.
    if let Some(err) = d.job_error {
        out.push(json!({"type": "callout", "tone": "bad",
            "title": "The slides couldn't be rendered", "text": err}));
    }
    let Some(m) = d.manifest else {
        return out;
    };
    match (m.state.as_str(), m.missing.as_str()) {
        ("missing", what) => {
            let (title, text) = if what == "python" {
                ("No Python with Manim on this computer",
                 "Slides are drawn by Manimble's engine, which runs in a Python that has Manim. Install the Manimble app (it brings its own), or name a Python in this plugin's settings.")
            } else {
                ("Manimble isn't installed on this computer",
                 "Slides are drawn by Manimble's own engine. Install the Manimble app, or name the engine folder of a Manimble checkout in this plugin's settings.")
            };
            out.push(json!({"type": "callout", "tone": "warn", "title": title, "text": text,
                "actions": [{"type": "button", "label": "Get Manimble", "action": "open-url",
                             "payload": {"url": INSTALL_URL}, "icon": "external"}]}));
        }
        ("failed", _) => out.push(json!({"type": "callout", "tone": "bad",
            "title": "The slides couldn't be rendered",
            "text": if m.error.is_empty() { "Manimble's engine stopped without saying why." } else { m.error.as_str() }})),
        _ => {}
    }
    out
}

/// One word beside a slide's title about its state.
fn tag(s: &Slide) -> Option<&'static str> {
    if !s.error.is_empty() {
        Some(if s.stale {
            "last good render"
        } else {
            "doesn't render"
        })
    } else if !s.shown {
        Some("not in the show")
    } else {
        None
    }
}

/// The deck in the app's slide viewer: every build of every slide, the
/// strip, the show (hidden slides skipped) and the presenter's view.
/// `start` is the slide to open on; without one, the slide `d.goto` names.
fn deck_node(d: &Deck, m: &Manifest, start: Option<&str>) -> Value {
    // A screen is at most 256 KiB: a long deck's notes are cut to fit,
    // evenly, rather than the whole screen being refused.
    let written: usize = m
        .slides
        .iter()
        .map(|s| s.notes.len() + s.builds.iter().map(|b| b.notes.len()).sum::<usize>())
        .sum();
    let each = if written > NOTES_BUDGET {
        (NOTES_BUDGET
            / m.slides
                .iter()
                .map(|s| 1 + s.builds.len())
                .sum::<usize>()
                .max(1))
        .max(80)
    } else {
        usize::MAX
    };
    let fit = |notes: &str| -> String {
        if notes.len() <= each {
            return notes.to_string();
        }
        let mut cut: String = notes.chars().take(each.saturating_sub(1)).collect();
        while cut.len() >= each {
            cut.pop();
        }
        cut.push('…');
        cut
    };
    let slides: Vec<Value> = m
        .slides
        .iter()
        .map(|s| {
            let clips = d.clips.and_then(|c| c.of_slide(s));
            let builds: Vec<Value> = s
                .builds
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    let mut build = json!({"src": picture(d.key, &b.png)});
                    if !b.notes.is_empty() {
                        build["notes"] = json!(fit(&b.notes));
                    }
                    if let Some(c) = clips.and_then(|all| all.get(i)).filter(|c| c.video) {
                        let mut clip = json!({"src": deck::join(d.dir, &c.file)});
                        if c.looped {
                            clip["loop"] = json!(true);
                        }
                        if c.auto {
                            clip["auto"] = json!(true);
                        }
                        if c.rate != 1.0 {
                            clip["rate"] = json!(c.rate);
                        }
                        build["clip"] = clip;
                    }
                    build
                })
                .collect();
            let mut slide = json!({
                "title": s.name,
                // A slide outside order.txt is never part of the show.
                "hidden": s.hidden || !s.shown,
                "file": deck::join(d.dir, &s.file),
                "line": s.line.max(1),
                "builds": builds,
            });
            if !s.notes.is_empty() {
                slide["notes"] = json!(fit(&s.notes));
            }
            if let Some(tag) = tag(s) {
                slide["tag"] = json!(tag);
            }
            slide
        })
        .collect();
    let mut node = json!({
        "type": "slides",
        "id": d.key,
        "label": format!("{} slides", deck::title(d.dir)),
        "width": m.size.0,
        "height": m.size.1,
        "slides": slides,
    });
    if let Some(start) = start {
        node["start"] = json!(start);
    } else if let Some((slide, n)) = d.goto {
        node["start"] = json!(slide);
        node["startKey"] = json!(n);
    }
    node
}

/// What fails to render, each with its place and Ask agent: the app's own
/// problems list, silent while there is nothing to say.
fn problems(d: &Deck) -> Value {
    json!({"type": "diagnostics", "key": d.key, "mine": true, "quiet": true, "compact": true,
           "title": "Doesn't render"})
}

fn ask_agent(d: &Deck, slide: Option<&Slide>) -> Value {
    let payload = match slide {
        Some(s) => json!({"file": deck::join(d.dir, &s.file), "line": s.line.max(1),
                          "text": format!("On the slide {}: ", s.name)}),
        None => json!({"text": format!("In the Manimble deck {}: ", d.dir)}),
    };
    json!({"type": "button", "label": "Ask agent", "action": "ask-agent", "icon": "bolt",
           "payload": payload, "title": "Point an agent at this slide's code"})
}

/// The bar's right side: the way to the animations (when there is one),
/// then the two that are always there.
fn actions(animate: Option<Value>, ask: Value, render: Value) -> Vec<Value> {
    animate.into_iter().chain([ask, render]).collect()
}

/// A deck file: its code beside the slides it makes.
pub fn file(d: &Deck, shown: &Shown) -> Value {
    let deck = d.manifest.filter(|m| !m.slides.is_empty());
    let start = deck.and_then(|m| m.first_in(deck::file_name(shown.file)));
    let slide = deck.zip(start).map(|(m, i)| &m.slides[i]);
    let mode = if deck.is_some() || shown.mode == "code" {
        shown.mode
    } else {
        "split"
    };
    let bar = json!({"type": "row", "align": "between", "children": [
        {"type": "row", "children": [
            {"type": "segmented", "name": "mode", "label": "Show", "value": mode, "action": "mode",
             "payload": {"file": shown.file},
             "options": [
                 {"value": "split", "label": "Split"},
                 {"value": "code", "label": "Code"},
                 {"value": "slides", "label": "Slides"},
             ]},
            status(d),
        ]},
        {"type": "row", "children": actions(
            animate(d, json!({"file": shown.file})),
            ask_agent(d, slide),
            json!({"type": "button", "label": "Render", "action": "render", "icon": "refresh",
             "payload": {"file": shown.file}, "disabled": d.rendering,
             "title": "Render the deck again"}),
        )},
    ]});
    let editor = json!({"type": "editor", "path": shown.file});
    let mut children = vec![bar];
    children.extend(deck_notices(d));
    children.extend(clip_notices(d));
    if mode == "code" {
        children.push(editor);
        return ui::tree(ui::stack(children));
    }
    // The viewer leads its pane, so it takes the pane's height.
    let side = match deck {
        Some(m) => json!({"type": "stack", "gap": "small", "children": [
            deck_node(d, m, slide.map(|s| s.name.as_str())),
            problems(d),
        ]}),
        None => json!({"type": "stack", "children": [
            if d.rendering {
                json!({"type": "progress", "label": "Manimble is rendering the deck"})
            } else {
                json!({"type": "empty", "title": "No slides yet",
                       "text": "A slide is a class with a construct method. Render shows the ones in this folder."})
            },
        ]}),
    };
    children.push(if mode == "slides" {
        side
    } else {
        json!({"type": "split", "ratio": 0.5, "children": [editor, side]})
    });
    ui::tree(ui::stack(children))
}

/// The Manimble tab: the whole show at a glance, and every slide's place.
pub fn overview(d: Option<&Deck>, decks: &[String]) -> Value {
    let Some(d) = d else {
        return ui::tree(json!({
            "type": "empty",
            "title": "No Manimble deck here yet",
            "text": "A deck is a folder of Python slides, usually <project>/deck/ with an order.txt. Open one of its files to see its slides, or ask an agent to start one.",
            "action": {"label": "Look again", "action": "find", "payload": {}},
        }));
    };
    let mut head_left = vec![json!({"type": "heading", "text": deck::title(d.dir), "level": 2})];
    if decks.len() > 1 {
        let options: Vec<Value> = decks
            .iter()
            .map(|dir| json!({"value": dir, "label": if dir.is_empty() { "(this folder)" } else { dir.as_str() }}))
            .collect();
        head_left.push(
            json!({"type": "select", "label": "Deck", "name": "deck", "options": options,
                              "value": d.dir, "action": "deck"}),
        );
    }
    head_left.push(status(d));
    let head = json!({"type": "row", "align": "between", "children": [
        {"type": "row", "children": head_left},
        {"type": "row", "children": actions(
            animate(d, json!({"dir": d.dir})),
            ask_agent(d, None),
            json!({"type": "button", "label": "Render", "action": "render", "icon": "refresh",
             "payload": {"dir": d.dir}, "disabled": d.rendering, "title": "Render the deck again"}),
        )},
    ]});
    let mut children = vec![head];
    children.extend(deck_notices(d));
    children.extend(clip_notices(d));
    let Some(m) = d.manifest.filter(|m| !m.slides.is_empty()) else {
        if d.rendering {
            children.push(json!({"type": "progress", "label": "Manimble is rendering the deck"}));
        }
        return ui::tree(ui::stack(children));
    };
    let items: Vec<Value> = (0..m.slides.len())
        .map(|i| {
            let s = &m.slides[i];
            let mut badges = Vec::new();
            if s.builds.len() > 1 {
                badges.push(json!({"text": format!("{} builds", s.builds.len())}));
            }
            if s.hidden {
                badges.push(json!({"text": "hidden"}));
            }
            if !s.shown {
                badges.push(json!({"text": "not in the show"}));
            }
            let (file, line) = if s.error.is_empty() {
                (deck::join(d.dir, &s.file), s.line.max(1))
            } else {
                badges.push(json!({"text": "doesn't render", "tone": "bad"}));
                let (file, line, _) = deck::error_place(s, d.dir);
                (file, line)
            };
            json!({
                "title": match m.number_of(i) {
                    Some(n) => format!("{n}  {}", s.name),
                    None => s.name.clone(),
                },
                // The name shows the slide in the viewer; the place under it
                // opens its code.
                "subtitle": format!("{}:{line}", deck::file_name(&file)),
                "badges": badges,
                "action": "show",
                "payload": {"dir": d.dir, "slide": s.name},
                "file": file,
                "line": line,
            })
        })
        .collect();
    let list = json!({"type": "list", "items": items});
    children.push(json!({"type": "split", "ratio": 0.68, "children": [
        {"type": "stack", "gap": "small", "children": [deck_node(d, m, None), problems(d)]},
        list,
    ]}));
    let mut tree = ui::tree(ui::stack(children));
    // The viewer takes the tab's height, as a file view's does.
    tree["fill"] = json!(true);
    tree
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest::parse(
            json!({
                "v": 1, "state": "ok", "size": [1280, 720], "sheets": ["sheets/sheet-1-ab.jpg"],
                "slides": [
                    {"name": "Title", "file": "slides.py", "line": 6, "shown": true,
                     "builds": [{"png": "cache/Title/k/stop0.png"}], "notes": "Welcome everyone."},
                    {"name": "Method", "file": "method.py", "line": 4, "shown": true, "hidden": true,
                     "builds": [{"png": "a.png"}, {"png": "b.png", "notes": "Then this."}]},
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

    fn deck(m: Option<&Manifest>) -> Deck<'_> {
        Deck {
            dir: "talk/deck",
            key: "deck-talk-1",
            manifest: m,
            rendering: false,
            job_error: None,
            ago: None,
            goto: None,
            clips: None,
            animating: false,
            clips_error: None,
        }
    }

    fn find<'a>(v: &'a Value, kind: &str, out: &mut Vec<&'a Value>) {
        if v["type"] == kind {
            out.push(v);
        }
        for key in ["root", "children", "actions"] {
            match &v[key] {
                Value::Array(all) => all.iter().for_each(|c| find(c, kind, out)),
                Value::Object(_) => find(&v[key], kind, out),
                _ => {}
            }
        }
    }

    fn all<'a>(v: &'a Value, kind: &str) -> Vec<&'a Value> {
        let mut out = Vec::new();
        find(v, kind, &mut out);
        out
    }

    #[test]
    fn a_deck_file_shows_its_code_beside_its_slides() {
        let m = manifest();
        let tree = file(
            &deck(Some(&m)),
            &Shown {
                file: "talk/deck/method.py",
                mode: "split",
            },
        );
        assert_eq!(tree["ui"], "1");
        let body = tree["root"]["children"].as_array().unwrap().last().unwrap();
        assert_eq!(body["type"], "split");
        assert_eq!(
            body["children"][0],
            json!({"type": "editor", "path": "talk/deck/method.py"})
        );
        // The viewer leads its pane, so it takes the pane's height.
        let viewer = &body["children"][1]["children"][0];
        assert_eq!(viewer["type"], "slides");
        // It opens on the first slide written in this file.
        assert_eq!(viewer["start"], "Method");
        assert_eq!(viewer["id"], "deck-talk-1");
        assert_eq!(
            (viewer["width"].as_u64(), viewer["height"].as_u64()),
            (Some(1280), Some(720))
        );
        let slides = viewer["slides"].as_array().unwrap();
        assert_eq!(slides.len(), 4);
        assert_eq!(
            slides[0],
            json!({"title": "Title", "hidden": false, "file": "talk/deck/slides.py", "line": 6,
                   "builds": [{"src": "output:deck-talk-1/cache/Title/k/stop0.png"}],
                   "notes": "Welcome everyone."})
        );
        assert_eq!(slides[1]["hidden"], true);
        assert_eq!(
            slides[1]["builds"][1],
            json!({"src": "output:deck-talk-1/b.png", "notes": "Then this."})
        );
        assert_eq!(slides[2]["tag"], "doesn't render");
        // A class outside order.txt is never in the show.
        assert_eq!(
            (slides[3]["hidden"].as_bool(), slides[3]["tag"].as_str()),
            (Some(true), Some("not in the show"))
        );
        assert_eq!(
            all(&tree, "status")[0]["text"],
            "3 slides · 1 doesn't render"
        );
        assert_eq!(all(&tree, "diagnostics")[0]["key"], "deck-talk-1");
    }

    #[test]
    fn a_long_decks_notes_are_cut_to_fit_one_screen() {
        let slides: Vec<Value> = (0..300)
            .map(|i| {
                json!({"name": format!("S{i}"), "file": "s.py", "line": 1, "shown": true,
                            "builds": [{"png": "a.png", "notes": "é".repeat(900)}],
                            "notes": "n".repeat(3000)})
            })
            .collect();
        let m = Manifest::parse(
            json!({"v": 1, "state": "ok", "slides": slides})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let tree = file(
            &deck(Some(&m)),
            &Shown {
                file: "talk/deck/s.py",
                mode: "slides",
            },
        );
        let size = tree.to_string().len();
        assert!(size < 200 << 10, "{size}");
        let viewer = &all(&tree, "slides")[0];
        let note = viewer["slides"][0]["notes"].as_str().unwrap();
        assert!(note.ends_with('…') && note.len() < 3000, "{}", note.len());
        // Short notes are left as written.
        let short = manifest();
        let tree = file(
            &deck(Some(&short)),
            &Shown {
                file: "talk/deck/slides.py",
                mode: "slides",
            },
        );
        assert_eq!(
            all(&tree, "slides")[0]["slides"][0]["notes"],
            "Welcome everyone."
        );
    }

    #[test]
    fn the_sides_switch() {
        let m = manifest();
        let slides = file(
            &deck(Some(&m)),
            &Shown {
                file: "talk/deck/order.txt",
                mode: "slides",
            },
        );
        let body = slides["root"]["children"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(body["children"][0]["type"], "slides");
        // order.txt has no slide of its own: the show's first.
        assert_eq!(body["children"][0]["start"], "Title");
        assert!(all(&slides, "editor").is_empty());
        let code = file(
            &deck(Some(&m)),
            &Shown {
                file: "talk/deck/method.py",
                mode: "code",
            },
        );
        assert!(all(&code, "slides").is_empty());
        assert_eq!(
            code["root"]["children"].as_array().unwrap().last().unwrap()["type"],
            "editor"
        );
    }

    #[test]
    fn a_deck_with_nothing_rendered_explains_itself() {
        let tree = file(
            &deck(None),
            &Shown {
                file: "talk/deck/slides.py",
                mode: "slides",
            },
        );
        // No slide to show: the code stays reachable.
        assert_eq!(all(&tree, "editor").len(), 1);
        assert_eq!(all(&tree, "empty")[0]["title"], "No slides yet");
        let missing =
            Manifest::parse(br#"{"v":1,"state":"missing","missing":"engine","slides":[]}"#)
                .unwrap();
        let tree = file(
            &deck(Some(&missing)),
            &Shown {
                file: "talk/deck/slides.py",
                mode: "split",
            },
        );
        let callout = &all(&tree, "callout")[0];
        assert_eq!(
            callout["title"],
            "Manimble isn't installed on this computer"
        );
        assert_eq!(callout["actions"][0]["payload"]["url"], INSTALL_URL);
        assert_eq!(all(&tree, "status")[0]["state"], "warn");
        let failed = Deck {
            job_error: Some("python3 isn't on this computer"),
            ..deck(None)
        };
        let tree = file(
            &failed,
            &Shown {
                file: "talk/deck/slides.py",
                mode: "split",
            },
        );
        assert_eq!(
            all(&tree, "callout")[0]["text"],
            "python3 isn't on this computer"
        );
        assert_eq!(all(&tree, "status")[0]["text"], "Couldn't render");
    }

    #[test]
    fn the_tab_shows_the_show_and_lists_it() {
        let m = manifest();
        let tree = overview(
            Some(&deck(Some(&m))),
            &["talk/deck".into(), "old/deck".into()],
        );
        assert_eq!(tree["fill"], true);
        let viewer = &all(&tree, "slides")[0];
        assert!(viewer["start"].is_null());
        let list = &all(&tree, "list")[0];
        assert_eq!(list["items"][0]["title"], "1  Title");
        assert_eq!(list["items"][0]["action"], "show");
        assert_eq!(list["items"][0]["payload"]["slide"], "Title");
        assert_eq!(list["items"][2]["line"], 33);
        assert_eq!(list["items"][2]["badges"][0]["tone"], "bad");
        assert_eq!(all(&tree, "select")[0]["value"], "talk/deck");
        assert_eq!(overview(None, &[])["root"]["type"], "empty");
    }

    #[test]
    fn a_slide_picked_from_the_list_is_where_the_viewer_goes() {
        let m = manifest();
        let mut d = deck(Some(&m));
        d.goto = Some(("Method", 7));
        let tree = overview(Some(&d), &["talk/deck".into()]);
        let viewer = &all(&tree, "slides")[0];
        assert_eq!(viewer["start"], "Method");
        assert_eq!(viewer["startKey"], 7);
    }

    /// A deck whose one played slide (`Title`) has code key `k1`.
    fn keyed() -> Manifest {
        let mut m = manifest();
        m.slides[0].src = "k1".into();
        m
    }

    fn clips(src: &str, state: &str) -> Clips {
        Clips::parse(
            json!({"v": 1, "state": state, "at": 9, "of": 1,
                "slides": {"Title": {"src": src, "clips": [
                    {"file": "slides/files/Title/a.mp4", "kind": "video", "loop": true, "rate": 1.0}]}},
                "failed": {}})
            .to_string()
            .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn a_slide_plays_the_animation_built_from_the_code_it_has_now() {
        let m = keyed();
        let fresh = clips("k1", "ok");
        let mut d = deck(Some(&m));
        d.clips = Some(&fresh);
        let tree = overview(Some(&d), &["talk/deck".into()]);
        let build = &all(&tree, "slides")[0]["slides"][0]["builds"][0];
        assert_eq!(build["clip"]["src"], "talk/deck/slides/files/Title/a.mp4");
        assert_eq!(build["clip"]["loop"], true);
        assert!(build["clip"]["rate"].is_null());
        // Every played slide has its animation: nothing left to ask for.
        assert!(all(&tree, "button")
            .iter()
            .all(|b| b["action"] != "animate"));

        // The slide was edited since: its animation is of older code.
        let old = clips("k0", "ok");
        d.clips = Some(&old);
        let tree = overview(Some(&d), &["talk/deck".into()]);
        assert!(all(&tree, "slides")[0]["slides"][0]["builds"][0]["clip"].is_null());
        assert!(all(&tree, "button")
            .iter()
            .any(|b| b["action"] == "animate"));
    }

    #[test]
    fn building_animations_counts_along_and_a_failure_says_so() {
        let m = keyed();
        let mut d = deck(Some(&m));
        d.animating = true;
        let tree = file(
            &d,
            &Shown {
                file: "talk/deck/slides.py",
                mode: "split",
            },
        );
        assert!(all(&tree, "status")
            .iter()
            .any(|s| s["text"] == "Animating · 0 of 1"));
        assert!(all(&tree, "button")
            .iter()
            .all(|b| b["action"] != "animate"));

        let failed = Clips::parse(
            json!({"v": 1, "state": "ok", "at": 9, "of": 1, "slides": {},
                "failed": {"Title": "Building Title failed:\nNameError: name 'Txt' is not defined"}})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        d.animating = false;
        d.clips = Some(&failed);
        let tree = file(
            &d,
            &Shown {
                file: "talk/deck/slides.py",
                mode: "split",
            },
        );
        let note = all(&tree, "callout")
            .into_iter()
            .find(|c| c["title"] == "No animation for Title")
            .expect("a callout about the slide");
        assert!(note["text"]
            .as_str()
            .unwrap()
            .ends_with("name 'Txt' is not defined"));
    }
}
