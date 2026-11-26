# Manimble for Chimaera

A [Chimaera](https://github.com/martinappberg/chimaera) workbench plugin for [Manimble](https://pachterlab.github.io/Manimble/) decks: Manim Slides projects where every slide is a Python class.

## What it adds

**For you.** A deck's files (`<project>/deck/*.py` and `order.txt`) open with their slides beside the code, in the app's slide viewer: every build of every slide, a thumbnail strip, keys that walk builds and then slides, the image viewer's zoom and area tool to point an agent at part of a slide, **@** to hand an agent the slide's code, **present** (full screen, a click a build, hidden and unused slides skipped) and **presenter** (this slide, the next click, your notes, a timer). **Animate** builds the show's real Manim animations; after that the show plays each build's clip on its click and holds its last frame, and the viewer's play button plays the one you are looking at. Open the deck in two windows and they keep step while either is in the show. Slides redraw a few seconds after you or an agent change any file of the deck; a slide that fails to render is marked on its line in the editor, keeps its last good picture, and is listed with Ask agent. The Manimble tab shows the whole show beside a list of its slides: a slide's name shows it, the place under the name opens its code.

**For agents.** `manimble_slides` renders the deck and answers with pictures (a numbered contact sheet, or chosen slides and builds at full size), every slide that fails with its file and line, and for chosen slides each object with the line of code that made it and its box. `manimble_guide` says how a deck is put together and how to write code that stays editable on Manimble's canvas.

## How it works

The component (`plugin.wasm`) is sandboxed and cannot run Python. It starts one job, `python3 driver.py` (`src/driver.py`, written into the plugin's own output folder), which finds a Python that has Manim and a copy of Manimble's engine, starts the engine (`manimble.rpc`, the documented JSON-lines protocol the Manimble app itself speaks), asks it to render every slide, and writes `deck.json`: the slides in show order, a picture of each build, each slide's objects with the line that made them, and render errors. The engine runs with more background workers than it ships with (one per two cores and per 4 GB of memory, at most five; built from the engine's own parts, and left as shipped if they ever change), asked for every slide at once, and with its kept renders of slides outside `order.txt` loaded too. The engine's cache lives in the output folder, so an unchanged slide is never rendered twice: the first render of a 46-slide deck takes about 10 s on a 10-core laptop (23 s with the engine's own two workers) and a render with nothing changed about 1.5 s. **Animate** builds the animations with the engine's own build (Manim, every core busy: about 30 s for 124 clips the first time, then only the slides that changed), at the **Animation resolution** setting (720p to 4K).

Rendering slides only reads the deck folder: nothing is written beside your slides (no `.manimble`, no `__pycache__`).

Animations are different, and only happen when you press **Animate**. It runs Manimble's own show build (what its Present does), which writes the Manim Slides clips into `<deck>/slides/` and Manim's working files into `media/` beside the deck. Those are the folders the Manimble app uses, so a show built in one is ready in the other, and a slide is built again only when its code changes. The driver writes `clips.json` as slides finish and the screen counts along. A slide edited since keeps its pictures up to date and plays without its animation until you press Animate again (the plugin compares a key of the slide's code, the rest of its file, and the deck's helper files).

## What it needs

- **Manimble's engine and a Python with Manim.** With the Manimble app installed on a Mac (`/Applications/Manimble.app` and its Python under `~/Library/Application Support/Manimble/python`), nothing else. Elsewhere, set **Python with Manim** and **Manimble engine** in the plugin's settings (a checkout's `engine/` folder), or have `MANIMBLE_PYTHON` / `MANIMBLE_ENGINE` in the environment your terminals get. Tested with Manimble 0.4.6.
- **`python3` on the host**, to start the driver (any Python 3.6 or later; it only needs the standard library).
- **Chimaera 0.77.0 or later**, the first release with the slide viewer for plugin decks (the `slides` node). There, Manimble is on the Extensions page under Presentations; or `chimaera plugin add martinappberg/chimaera-plugin-manimble`.

It is a privileged plugin: it runs `python3`, and a deck is Python code that runs when its slides are rendered, with your access. Switch it on only in workspaces whose decks you trust.

## Not yet

Drawing or moving objects on a slide (Manimble's canvas editing), animations in the presenter's own view (it shows pictures; the show window plays the clips), playing a clip backwards on a step back, `.manimble` packages, and decks outside a folder named `deck` opening on their own (the Manimble tab and `manimble_slides` take any deck folder).

## Build and try

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release --target wasm32-wasip2
mkdir -p dist
cp target/wasm32-wasip2/release/chimaera_plugin_manimble.wasm dist/plugin.wasm
cp plugin.toml dist/plugin.toml
```

Then, from a Chimaera checkout with its isolated daemon running:

```sh
CHIMAERA_HOME="$PWD/.chimaera-dev" target/debug/chimaera plugin add --path /absolute/path/to/chimaera-plugin-manimble/dist
```

Switch **Manimble** on in a workspace (Extensions → Plugins) and open a file of a deck.

The driver runs on its own too, which is the quickest way to check an engine: `python3 src/driver.py render --deck <deck folder> --out <scratch folder>` writes `<scratch folder>/deck.json`.

## Layout

| File | What |
|---|---|
| `plugin.toml` | The manifest: the file kind, the two views, the tools, `python3`, the settings |
| `src/driver.py` | The job: finds Python and the engine, drives the engine; `render` writes `deck.json` and the contact sheets, `clips` builds the animations and writes `clips.json` |
| `src/deck.rs` | The manifest as data and what follows from it without the host (paths, error places, an agent's text); unit-tested |
| `src/view.rs` | The screens as `ui/1` trees; unit-tested |
| `src/plugin.rs` | The host side: render jobs, the watch set, events, the tools |
| `src/guide.md` | What `manimble_guide` answers |

Manimble is by the Pachter Lab (BSD 2-Clause). This plugin ships none of its code: it runs the engine you have installed.
