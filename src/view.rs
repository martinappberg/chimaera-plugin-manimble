//! The screens as `ui/1` trees: a deck file's view (its code beside its
//! slides) and the Manimble tab (the whole show). Pure: data in, trees out.

use chimaera_plugin_api::serde_json::{json, Value};
use chimaera_plugin_api::ui;

use crate::deck::{self, Manifest, Slide};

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
}

/// The file view's own state: which file, which slide and build, which side.
pub struct Shown<'a> {
    pub file: &'a str,
    pub slide: usize,
    pub build: usize,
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

fn slide_notice(d: &Deck, s: &Slide) -> Option<Value> {
    if s.error.is_empty() {
        return None;
    }
    let (file, line, message) = deck::error_place(s, d.dir);
    let place = format!("{}:{line}", deck::file_name(&file));
    Some(json!({
        "type": "callout", "tone": "bad",
        "title": format!("{} doesn't render", s.name),
        "text": if s.stale {
            format!("{message} ({place}). The picture is its last good render.")
        } else {
            format!("{message} ({place})")
        },
        "actions": [
            {"type": "button", "label": "Go to line", "action": "open-file",
             "payload": {"file": file, "line": line}},
            {"type": "button", "label": "Ask agent", "action": "ask-agent", "icon": "bolt", "tone": "accent",
             "payload": {"file": file, "line": line,
                         "text": format!("The slide {} doesn't render: {message}", s.name)}},
        ],
    }))
}

fn option_label(m: &Manifest, index: usize) -> String {
    let s = &m.slides[index];
    let mut label = match m.number_of(index) {
        Some(n) => format!("{n} · {}", s.name),
        None => format!("{} (unused)", s.name),
    };
    if s.hidden {
        label.push_str(" (hidden)");
    }
    if !s.error.is_empty() {
        label.push_str(" — error");
    }
    label
}

/// The row over the picture: step, pick a slide, pick a build, what it is.
fn controls(d: &Deck, m: &Manifest, shown: &Shown) -> Value {
    let s = &m.slides[shown.slide];
    let options: Vec<Value> = (0..m.slides.len())
        .map(|i| json!({"value": m.slides[i].name, "label": option_label(m, i)}))
        .collect();
    let at_start = shown.slide == 0 && shown.build == 0;
    let at_end = shown.slide + 1 >= m.slides.len() && shown.build + 1 >= s.builds.len();
    let mut row = vec![
        json!({"type": "button", "label": "‹", "action": "step", "title": "Previous build or slide",
               "payload": {"file": shown.file, "by": -1}, "disabled": at_start}),
        json!({"type": "button", "label": "›", "action": "step", "title": "Next build or slide",
               "payload": {"file": shown.file, "by": 1}, "disabled": at_end}),
        json!({"type": "select", "label": "Slide", "name": "slide", "options": options,
               "value": s.name, "action": "pick", "payload": {"file": shown.file}}),
    ];
    if s.builds.len() > 1 {
        let builds: Vec<Value> = (1..=s.builds.len())
            .map(|n| json!({"value": n.to_string(), "label": n.to_string(), "title": format!("Build {n} of {}", s.builds.len())}))
            .collect();
        row.push(
            json!({"type": "segmented", "name": "build", "label": "Build", "options": builds,
                        "value": (shown.build + 1).to_string(), "action": "build",
                        "payload": {"file": shown.file}}),
        );
    }
    if s.hidden {
        row.push(json!({"type": "badge", "text": "hidden"}));
    }
    if !s.shown {
        row.push(json!({"type": "badge", "text": "not in the show"}));
    }
    // A slide written in another file: one click to its code.
    if s.file != deck::file_name(shown.file) {
        row.push(
            json!({"type": "link", "text": format!("{}:{}", s.file, s.line.max(1)),
                        "file": deck::join(d.dir, &s.file), "line": s.line.max(1)}),
        );
    }
    json!({"type": "row", "children": row})
}

/// The slide itself: its picture first (it takes the pane's height), then
/// its notes.
fn stage(d: &Deck, m: &Manifest, shown: &Shown) -> Value {
    let s = &m.slides[shown.slide];
    let mut children = Vec::new();
    match s.builds.get(shown.build).or(s.builds.last()) {
        Some(b) => children.push(json!({
            "type": "image", "src": picture(d.key, &b.png),
            "alt": if s.builds.len() > 1 {
                format!("{}, build {} of {}", s.name, shown.build + 1, s.builds.len())
            } else {
                s.name.clone()
            },
        })),
        None if d.rendering => children.push(json!({"type": "progress", "label": "Manimble is rendering the deck"})),
        None => children.push(json!({"type": "empty", "title": "No picture",
            "text": if s.error.is_empty() { "This slide hasn't been rendered." } else { "This slide doesn't render yet." }})),
    }
    let build_notes = s.builds.get(shown.build).map_or("", |b| b.notes.as_str());
    let notes: Vec<&str> = [s.notes.as_str(), build_notes]
        .into_iter()
        .filter(|n| !n.trim().is_empty())
        .collect();
    if !notes.is_empty() {
        // One node a paragraph: a text node doesn't keep line breaks.
        let paragraphs: Vec<Value> = notes
            .iter()
            .flat_map(|n| n.split('\n'))
            .filter(|p| !p.trim().is_empty())
            .take(40)
            .map(|p| json!({"type": "text", "text": p.trim()}))
            .collect();
        children.push(json!({"type": "section", "title": "Speaker notes", "children": paragraphs}));
    }
    json!({"type": "stack", "gap": "small", "children": children})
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

/// A deck file: its code beside the slides it makes.
pub fn file(d: &Deck, shown: &Shown) -> Value {
    let slide = d.manifest.and_then(|m| m.slides.get(shown.slide));
    let has_slides = slide.is_some();
    let mode = if has_slides || shown.mode == "code" {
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
        {"type": "row", "children": [
            ask_agent(d, slide),
            {"type": "button", "label": "Render", "action": "render", "icon": "refresh",
             "payload": {"file": shown.file}, "disabled": d.rendering,
             "title": "Render the deck again"},
        ]},
    ]});
    let editor = json!({"type": "editor", "path": shown.file});
    let mut children = vec![bar];
    if mode == "code" {
        children.extend(deck_notices(d));
        children.push(editor);
        return ui::tree(ui::stack(children));
    }
    let side = match (d.manifest, slide) {
        (Some(m), Some(s)) => {
            children.push(controls(d, m, shown));
            children.extend(deck_notices(d));
            children.extend(slide_notice(d, s));
            stage(d, m, shown)
        }
        _ => {
            children.extend(deck_notices(d));
            json!({"type": "stack", "children": [
                if d.rendering {
                    json!({"type": "progress", "label": "Manimble is rendering the deck"})
                } else {
                    json!({"type": "empty", "title": "No slides yet",
                           "text": "A slide is a class with a construct method. Render shows the ones in this folder."})
                },
            ]})
        }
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
        {"type": "row", "children": [
            ask_agent(d, None),
            {"type": "button", "label": "Render", "action": "render", "icon": "refresh",
             "payload": {"dir": d.dir}, "disabled": d.rendering, "title": "Render the deck again"},
        ]},
    ]});
    let mut children = vec![head];
    children.extend(deck_notices(d));
    let Some(m) = d.manifest.filter(|m| !m.slides.is_empty()) else {
        if d.rendering {
            children.push(json!({"type": "progress", "label": "Manimble is rendering the deck"}));
        }
        return ui::tree(ui::stack(children));
    };
    let pictures: Vec<Value> = m
        .sheets
        .iter()
        .enumerate()
        .map(|(i, sheet)| {
            let first = i * 12 + 1;
            json!({"type": "image", "src": picture(d.key, sheet),
                   "alt": format!("Slides {first}–{}", (first + 11).min(m.shown()))})
        })
        .collect();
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
                "subtitle": format!("{}:{}", s.file, s.line.max(1)),
                "badges": badges,
                "file": file,
                "line": line,
            })
        })
        .collect();
    let list = json!({"type": "list", "items": items});
    children.push(if pictures.is_empty() {
        list
    } else {
        json!({"type": "split", "ratio": 0.68, "children": [
            {"type": "stack", "gap": "small", "children": pictures},
            list,
        ]})
    });
    let mut tree = ui::tree(ui::stack(children));
    // The sheets take the tab's height, as a file view's viewer does.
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
                    {"name": "Method", "file": "method.py", "line": 4, "shown": true,
                     "builds": [{"png": "a.png"}, {"png": "b.png"}]},
                    {"name": "Broken", "file": "method.py", "line": 30, "shown": true, "builds": [],
                     "error": "name 'Txt' is not defined  (at method.py:33: t = Txt(\"x\"))"},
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
    fn a_deck_file_shows_its_code_beside_its_slide() {
        let m = manifest();
        let tree = file(
            &deck(Some(&m)),
            &Shown {
                file: "talk/deck/method.py",
                slide: 1,
                build: 1,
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
        // The picture leads its pane, so the viewer takes the pane's height.
        assert_eq!(body["children"][1]["children"][0]["type"], "image");
        assert_eq!(
            body["children"][1]["children"][0]["src"],
            "output:deck-talk-1/b.png"
        );
        assert_eq!(
            body["children"][1]["children"][0]["alt"],
            "Method, build 2 of 2"
        );
        let select = &all(&tree, "select")[0];
        assert_eq!(select["value"], "Method");
        assert_eq!(select["options"][2]["label"], "3 · Broken — error");
        assert_eq!(all(&tree, "segmented").len(), 2);
    }

    #[test]
    fn a_slide_in_another_file_links_to_its_code_and_notes_show() {
        let m = manifest();
        let tree = file(
            &deck(Some(&m)),
            &Shown {
                file: "talk/deck/order.txt",
                slide: 0,
                build: 0,
                mode: "slides",
            },
        );
        let link = &all(&tree, "link")[0];
        assert_eq!(
            (link["file"].as_str(), link["line"].as_u64()),
            (Some("talk/deck/slides.py"), Some(6))
        );
        let body = tree["root"]["children"].as_array().unwrap().last().unwrap();
        assert_eq!(body["children"][0]["type"], "image");
        assert_eq!(
            all(&tree, "section")[0]["children"][0]["text"],
            "Welcome everyone."
        );
        assert!(all(&tree, "editor").is_empty());
    }

    #[test]
    fn a_slide_that_fails_says_where_and_offers_the_fix() {
        let m = manifest();
        let tree = file(
            &deck(Some(&m)),
            &Shown {
                file: "talk/deck/method.py",
                slide: 2,
                build: 0,
                mode: "split",
            },
        );
        let callout = &all(&tree, "callout")[0];
        assert_eq!(callout["title"], "Broken doesn't render");
        assert!(callout["text"].as_str().unwrap().contains("method.py:33"));
        assert_eq!(
            callout["actions"][0]["payload"],
            json!({"file": "talk/deck/method.py", "line": 33})
        );
        assert_eq!(callout["actions"][1]["action"], "ask-agent");
        assert_eq!(
            all(&tree, "status")[0]["text"],
            "3 slides · 1 doesn't render"
        );
    }

    #[test]
    fn a_deck_with_nothing_rendered_explains_itself() {
        let tree = file(
            &deck(None),
            &Shown {
                file: "talk/deck/slides.py",
                slide: 0,
                build: 0,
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
                slide: 0,
                build: 0,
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
    }

    #[test]
    fn the_tab_lists_the_show() {
        let m = manifest();
        let tree = overview(
            Some(&deck(Some(&m))),
            &["talk/deck".into(), "old/deck".into()],
        );
        assert_eq!(tree["fill"], true);
        let list = &all(&tree, "list")[0];
        assert_eq!(list["items"][0]["title"], "1  Title");
        assert_eq!(list["items"][2]["line"], 33);
        assert_eq!(list["items"][2]["badges"][0]["tone"], "bad");
        assert_eq!(
            all(&tree, "image")[0]["src"],
            "output:deck-talk-1/sheets/sheet-1-ab.jpg"
        );
        assert_eq!(all(&tree, "select")[0]["value"], "talk/deck");
        assert_eq!(overview(None, &[])["root"]["type"], "empty");
    }
}
