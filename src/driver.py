#!/usr/bin/env python3
"""Chimaera's Manimble plugin: run Manimble's engine on one deck.

The plugin (a sandboxed WebAssembly component) cannot run Python itself; it
starts this file as a job. It finds a Python that has Manim and a copy of
Manimble's engine, starts the engine (`python -m manimble.rpc`, the documented
JSON-lines protocol the Manimble app itself speaks), asks it to render every
slide, and writes `deck.json` into the plugin's own output folder: the slides
in show order, a picture of each build, each slide's objects with the line of
code that made them, and render errors.

Rendering only reads the deck folder. The engine's cache lives in the output
folder too, so an unchanged slide is never rendered twice.

`clips` builds the show's animations: Manimble's own show build (what its
Present does), which writes the Manim Slides clips into `<deck>/slides/` and
Manim's files into `media/` beside the deck, where the Manimble app keeps and
reuses them too. It writes `clips.json` into the output folder as slides
finish: each built slide's clips, by their path in the deck.

Standard library only, and no syntax newer than Python 3.6: the interpreter
that starts this may be any `python3`, not the one that has Manim.
"""

import argparse
import ast
import collections
import hashlib
import json
import os
import queue
import shutil
import subprocess
import sys
import threading
import time

MANIFEST = "deck.json"
CLIPS = "clips.json"
VERSION = 1
OBJECTS_PER_SLIDE = 80
VALUE_CHARS = 160
ERROR_CHARS = 6000
UNUSED_RENDERED = 24
# A tool answer carries pictures of at most 2 MiB each: a build past this
# gets a JPEG beside it.
BIG_PICTURE = 1500000
SHEET_COLS = 4
SHEET_ROWS = 3
SHEET_CELL = 480

MAC_ENGINES = [
    "/Applications/Manimble.app/Contents/Resources/engine",
    "~/Applications/Manimble.app/Contents/Resources/engine",
]
MAC_PYTHONS = ["~/Library/Application Support/Manimble/python/bin/python"]
# Where TeX and ffmpeg live outside a non-login PATH (the Manimble app adds
# the same folders before it starts its engine).
EXTRA_PATH = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/Library/TeX/texbin",
    "~/Library/TinyTeX/bin/universal-darwin",
    "~/.TinyTeX/bin/x86_64-linux",
    "~/.TinyTeX/bin/aarch64-linux",
    "~/bin",
    "~/.local/bin",
]

CAN_IMPORT = (
    "import importlib.util as u, sys;"
    "sys.exit(0 if all(u.find_spec(m) for m in sys.argv[1:]) else 1)"
)


def now_ms():
    return int(time.time() * 1000)


def can_import(python, *modules):
    try:
        done = subprocess.run(
            [python, "-c", CAN_IMPORT] + list(modules),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=30,
        )
    except (OSError, subprocess.SubprocessError):
        return False
    return done.returncode == 0


def find_python(explicit):
    """A Python that has Manim: (path, the places looked in)."""
    looked = []
    if explicit:
        path = os.path.expanduser(explicit)
        looked.append(path)
        return (path if can_import(path, "manim", "PIL") else None), looked
    candidates = []
    if os.environ.get("MANIMBLE_PYTHON"):
        candidates.append(os.environ["MANIMBLE_PYTHON"])
    candidates.append(sys.executable)
    candidates += [os.path.expanduser(p) for p in MAC_PYTHONS]
    for name in ("python3", "python"):
        found = shutil.which(name)
        if found:
            candidates.append(found)
    seen = set()
    for c in candidates:
        if not c or c in seen:
            continue
        seen.add(c)
        looked.append(c)
        if os.path.isfile(c) and can_import(c, "manim", "PIL"):
            return c, looked
    return None, looked


def find_engine(explicit, python):
    """The folder holding the `manimble` package, or "" when `python` can
    already import it: (path, the places looked in)."""
    looked = []

    def good(folder):
        looked.append(folder)
        return os.path.isfile(os.path.join(folder, "manimble", "rpc.py"))

    if explicit:
        folder = os.path.expanduser(explicit)
        # The app bundle or a checkout named instead of its engine folder.
        for sub in ("", "engine", "Contents/Resources/engine"):
            if good(os.path.join(folder, sub) if sub else folder):
                return (os.path.join(folder, sub) if sub else folder), looked
        return None, looked
    env = os.environ.get("MANIMBLE_ENGINE")
    if env and good(env):
        return env, looked
    if can_import(python, "manimble.rpc"):
        return "", looked
    for folder in MAC_ENGINES:
        folder = os.path.expanduser(folder)
        if good(folder):
            return folder, looked
    # A source checkout: `manimbler` sits beside `engine/`.
    tool = shutil.which("manimbler")
    if tool:
        folder = os.path.join(os.path.dirname(os.path.realpath(tool)), "engine")
        if good(folder):
            return folder, looked
    return None, looked


def engine_version(engine):
    """Manimble's version, when the engine folder says (a checkout's VERSION,
    the app's Info.plist)."""
    if not engine:
        return ""
    try:
        with open(os.path.join(engine, "..", "VERSION")) as f:
            return f.read().strip()
    except OSError:
        pass
    try:
        import plistlib

        with open(os.path.join(engine, "..", "..", "Info.plist"), "rb") as f:
            return str(plistlib.load(f).get("CFBundleShortVersionString") or "")
    except Exception:  # noqa: BLE001 - any failure only loses a label
        return ""


def write_json(path, data):
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(data, f)
    os.replace(tmp, path)


class EngineClosed(Exception):
    pass


class Engine:
    """The JSON-lines client: one request at a time, events counted."""

    def __init__(self, python, engine, deck, out, log="engine.log", workers=None):
        env = dict(os.environ)
        if engine:
            env["PYTHONPATH"] = engine + (os.pathsep + env["PYTHONPATH"] if env.get("PYTHONPATH") else "")
        env["MANIMBLE_PYTHON"] = python
        env["PYTHONUNBUFFERED"] = "1"
        # The deck folder is the user's: no __pycache__ beside their slides.
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["CHIMAERA_MANIMBLE_WORKERS"] = str(render_workers() if workers is None else workers)
        extra = [os.path.dirname(python)] + [os.path.expanduser(p) for p in EXTRA_PATH]
        path = env.get("PATH", "/usr/bin:/bin").split(os.pathsep)
        env["PATH"] = os.pathsep.join(path + [p for p in extra if os.path.isdir(p) and p not in path])
        self.log = open(os.path.join(out, log), "w")
        self.proc = subprocess.Popen(
            [python, "-u", os.path.abspath(__file__), "_engine"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.log,
            env=env,
            cwd=deck,
            universal_newlines=True,
        )
        self.lines = queue.Queue()
        # What the engine said unasked while a request waited: `next_event`
        # hands them out in order.
        self.events = collections.deque(maxlen=4000)
        self.next_id = 0
        self.rendered = 0
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def call(self, cmd, deadline, **args):
        """The request's result. Raises TimeoutError past `deadline` (a
        time.time() value), EngineClosed when the engine went away, and
        RuntimeError with the engine's own words when it refused."""
        self.next_id += 1
        mine = self.next_id
        req = dict(args, id=mine, cmd=cmd)
        try:
            self.proc.stdin.write(json.dumps(req) + "\n")
            self.proc.stdin.flush()
        except (OSError, ValueError):
            raise EngineClosed()
        while True:
            left = deadline - time.time()
            if left <= 0:
                raise TimeoutError(cmd)
            try:
                line = self.lines.get(timeout=left)
            except queue.Empty:
                raise TimeoutError(cmd)
            if line is None:
                raise EngineClosed()
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if msg.get("event") == "rendered":
                self.rendered += 1
            if msg.get("id") != mine:
                if msg.get("event"):
                    self.events.append(msg)
                continue
            if "error" in msg:
                raise RuntimeError(str(msg["error"]))
            return msg.get("result") or {}

    def call_all(self, cmd, deadline, many):
        """`call` for each of `many` (argument dicts), sent at once: the
        engine answers on its own threads. Each answer is its result or the
        exception `call` would have raised for it (TimeoutError and
        EngineClosed are raised for the whole lot)."""
        ids = []
        try:
            for args in many:
                self.next_id += 1
                ids.append(self.next_id)
                self.proc.stdin.write(json.dumps(dict(args, id=self.next_id, cmd=cmd)) + "\n")
            self.proc.stdin.flush()
        except (OSError, ValueError):
            raise EngineClosed()
        waiting = set(ids)
        got = {}
        while waiting:
            left = deadline - time.time()
            if left <= 0:
                raise TimeoutError(cmd)
            try:
                line = self.lines.get(timeout=left)
            except queue.Empty:
                raise TimeoutError(cmd)
            if line is None:
                raise EngineClosed()
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if msg.get("event") == "rendered":
                self.rendered += 1
            if msg.get("id") not in waiting:
                if msg.get("event"):
                    self.events.append(msg)
                continue
            waiting.discard(msg["id"])
            got[msg["id"]] = RuntimeError(str(msg["error"])) if "error" in msg else (msg.get("result") or {})
        return [got[i] for i in ids]

    def next_event(self, deadline):
        """The next thing the engine says unasked. Raises as `call` does."""
        while True:
            if self.events:
                return self.events.popleft()
            left = deadline - time.time()
            if left <= 0:
                raise TimeoutError("event")
            try:
                line = self.lines.get(timeout=left)
            except queue.Empty:
                raise TimeoutError("event")
            if line is None:
                raise EngineClosed()
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if isinstance(msg, dict) and msg.get("event"):
                return msg

    def close(self):
        try:
            self.proc.stdin.close()
            self.proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            pass
        if self.proc.poll() is None:
            self.proc.kill()
        self.log.close()


def rel(path, out):
    """A path under the output folder, as the manifest names it."""
    try:
        r = os.path.relpath(os.path.realpath(path), os.path.realpath(out))
    except ValueError:
        return ""
    return "" if r.startswith("..") else r.replace(os.sep, "/")


def clip(text, n):
    text = "" if text is None else str(text)
    return text if len(text) <= n else text[: n - 1] + "…"


def slide_objects(scene):
    """What is on a slide, for an agent and for pointing: kind, text, the
    line that made it, its box in slide pixels and the first build showing it."""
    first = {}
    for i, stop in enumerate(scene.get("stops") or []):
        for row in stop.get("visible") or []:
            if len(row) >= 5 and row[0] not in first:
                first[row[0]] = (i, [round(float(v), 1) for v in row[1:5]])
    out = []
    objects = scene.get("objects") or {}
    for oid in sorted(objects, key=lambda k: int(k) if str(k).lstrip("-").isdigit() else 0):
        o = objects[oid]
        try:
            key = int(oid)
        except ValueError:
            continue
        build, box = first.get(key, (None, None))
        if box is None:
            continue
        item = {"kind": o.get("kind") or "", "loc": o.get("loc") or "", "box": box, "build": build}
        value = o.get("value")
        if isinstance(value, str) and value:
            item["value"] = clip(value, VALUE_CHARS)
        if o.get("shape"):
            item["shape"] = o["shape"]
        out.append(item)
        if len(out) >= OBJECTS_PER_SLIDE:
            break
    return out


def jpeg_beside(python, png, out):
    """A JPEG of a picture too large for a tool answer, kept under big/."""
    name = hashlib.sha1(png.encode()).hexdigest()[:16] + ".jpg"
    folder = os.path.join(out, "big")
    target = os.path.join(folder, name)
    if not os.path.isfile(target):
        os.makedirs(folder, exist_ok=True)
        code = (
            "import sys;from PIL import Image;"
            "Image.open(sys.argv[1]).convert('RGB').save(sys.argv[2],'JPEG',quality=88)"
        )
        try:
            subprocess.run([python, "-c", code, png, target], timeout=30, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except (OSError, subprocess.SubprocessError):
            return ""
    return rel(target, out) if os.path.isfile(target) else ""


def describe(engine, python, out, summary, shown, deadline, scene=None):
    """One slide of the manifest from the engine's summary and scene (asked
    here unless `scene` brings it: a result, or the engine's refusal)."""
    slide = {
        "name": summary.get("name") or "",
        "file": summary.get("file") or "",
        "line": int(summary.get("line") or 0),
        "hidden": bool(summary.get("hidden")),
        "shown": shown,
        "status": summary.get("status") or "",
        "builds": [],
        "notes": "",
        "objects": [],
    }
    try:
        if scene is None:
            scene = engine.call("scene", deadline, name=slide["name"])
        if isinstance(scene, Exception):
            raise scene
    except RuntimeError as exc:
        slide["status"] = "error"
        slide["error"] = clip(exc, ERROR_CHARS)
        return slide
    slide["status"] = scene.get("status") or slide["status"]
    if scene.get("error"):
        slide["error"] = clip(scene["error"], ERROR_CHARS)
    source = scene.get("source") or {}
    if source.get("start"):
        slide["line"] = int(source["start"])
    if source.get("end"):
        slide["end_line"] = int(source["end"])
    if scene.get("size"):
        slide["size"] = scene["size"]
    slide["notes"] = clip(scene.get("notes"), 4000)
    build_notes = scene.get("buildNotes") or []
    for i, stop in enumerate(scene.get("stops") or []):
        png = stop.get("png") or ""
        build = {"png": rel(png, out)}
        if i < len(build_notes) and build_notes[i]:
            build["notes"] = clip(build_notes[i], 2000)
        try:
            if png and os.path.getsize(png) > BIG_PICTURE:
                build["jpg"] = jpeg_beside(python, png, out)
        except OSError:
            pass
        slide["builds"].append(build)
    slide["objects"] = slide_objects(scene)
    return slide


def source_keys(deck, scenes):
    """A key per slide that changes when its animation may have: the slide's
    own class, whatever else its file holds that is not a slide, and the
    deck's files that hold no slide (helpers, manim.cfg). Animations built
    for one key are shown only while the slide still has it."""
    own = {}
    for s in scenes:
        if s.get("file") and s.get("name"):
            own.setdefault(s["file"], set()).add(s["name"])
    support = hashlib.sha1()
    try:
        names = sorted(os.listdir(deck))
    except OSError:
        names = []
    for name in names:
        if name in own or not (name.endswith(".py") or name == "manim.cfg"):
            continue
        try:
            with open(os.path.join(deck, name), "rb") as f:
                support.update(name.encode("utf-8") + b"\0" + hashlib.sha1(f.read()).digest())
        except OSError:
            continue
    keys = {}
    for file, slides in own.items():
        try:
            with open(os.path.join(deck, file), encoding="utf-8") as f:
                text = f.read()
            tree = ast.parse(text)
        except (OSError, ValueError, SyntaxError):
            continue
        lines = text.split("\n")
        tops = [n.lineno for n in tree.body] + [len(lines) + 1]
        rest = hashlib.sha1(support.digest())
        spans = {}
        for i, node in enumerate(tree.body):
            span = "\n".join(lines[tops[i] - 1:tops[i + 1] - 1])
            if isinstance(node, ast.ClassDef) and node.name in slides:
                spans[node.name] = span
            else:
                rest.update(span.encode("utf-8"))
        for name, span in spans.items():
            h = hashlib.sha1(rest.digest())
            h.update(span.encode("utf-8"))
            keys[name] = h.hexdigest()[:16]
    return keys


def render(args):
    started = time.time()
    deadline = started + max(20, args.deadline)
    out = os.path.abspath(args.out)
    deck = os.path.abspath(args.deck)
    os.makedirs(out, exist_ok=True)
    manifest_path = os.path.join(out, MANIFEST)
    manifest = {"v": VERSION, "deck": deck, "at": now_ms(), "slides": [], "sheets": []}
    before = last_good(manifest_path, out)

    def finish(state, code, **more):
        manifest["state"] = state
        manifest["took_ms"] = int((time.time() - started) * 1000)
        manifest.update(more)
        write_json(manifest_path, manifest)
        return code

    if not os.path.isdir(deck):
        return finish("failed", 2, error="%s is not a folder" % deck)
    python, looked = find_python(args.python)
    if not python:
        return finish("missing", 3, missing="python", looked=looked)
    engine_dir, looked = find_engine(args.engine, python)
    if engine_dir is None:
        return finish("missing", 3, missing="engine", looked=looked, python=python)
    manifest["python"] = python
    manifest["engine"] = engine_dir or "(installed in that Python)"
    manifest["engine_version"] = engine_version(engine_dir)

    engine = Engine(python, engine_dir, deck, out)
    try:
        engine.call("open", deadline, deck=deck, cache=os.path.join(out, "cache"))
        state = engine.call("state", deadline)
        timed_out = False
        try:
            engine.call("deck_pages", deadline - 8)
        except TimeoutError:
            timed_out = True
        late = time.time() + 6 if timed_out else deadline
        state = engine.call("state", late)
        shown = state.get("scenes") or []
        asked = [s for s in shown if not (timed_out and s.get("status") != "ready")]
        # Every slide's scene at once: one at a time was most of a warm render.
        answers = engine.call_all("scene", deadline, [{"name": s.get("name") or ""} for s in asked])
        scenes = dict(zip((id(s) for s in asked), answers))
        for summary in shown:
            if id(summary) not in scenes:
                manifest["slides"].append(dict(summary, shown=True, builds=[], objects=[], notes=""))
                continue
            manifest["slides"].append(describe(engine, python, out, summary, True, deadline, scenes[id(summary)]))
        keys = source_keys(deck, (state.get("scenes") or []) + (state.get("unusedScenes") or []))
        unused = state.get("unusedScenes") or []
        ask = [s for i, s in enumerate(unused)
               if not (timed_out or i >= UNUSED_RENDERED or time.time() > deadline - 10)]
        answers = engine.call_all("scene", deadline, [{"name": s.get("name") or ""} for s in ask]) if ask else []
        asked_unused = dict(zip((id(s) for s in ask), answers))
        for summary in unused:
            if id(summary) in asked_unused:
                manifest["slides"].append(describe(engine, python, out, summary, False, deadline, asked_unused[id(summary)]))
            else:
                manifest["slides"].append(dict(summary, shown=False, builds=[], objects=[], notes=""))
        for slide in manifest["slides"]:
            keep_last_good(slide, before)
            slide["src"] = keys.get(slide.get("name") or "", "")
        for slide in manifest["slides"]:
            if slide.get("size"):
                manifest["size"] = slide["size"]
                break
        manifest["sheets"] = sheets(python, out, manifest)
        return finish("partial" if timed_out else "ok", 0)
    except TimeoutError:
        return finish("failed", 4, error="Manimble's engine did not answer in time.")
    except EngineClosed:
        return finish("failed", 5, error="Manimble's engine stopped. " + log_tail(out))
    except RuntimeError as exc:
        return finish("failed", 6, error=clip(exc, ERROR_CHARS))
    finally:
        engine.close()


def last_good(manifest_path, out):
    """The previous run's slides that have pictures still on disk, by name."""
    try:
        with open(manifest_path, encoding="utf-8") as f:
            old = json.load(f)
    except (OSError, ValueError):
        return {}
    if not isinstance(old, dict) or old.get("v") != VERSION:
        return {}
    good = {}
    for slide in old.get("slides") or []:
        builds = slide.get("builds") or []
        if builds and all(os.path.isfile(os.path.join(out, b.get("png") or "?")) for b in builds):
            good[slide.get("name")] = slide
    return good


def keep_last_good(slide, before):
    """A slide whose code stopped running keeps its last pictures, marked
    stale: the person sees what they are fixing."""
    old = before.get(slide.get("name"))
    if not old or slide.get("builds") or not slide.get("error"):
        return
    slide["builds"] = old.get("builds") or []
    slide["objects"] = old.get("objects") or []
    slide["notes"] = slide.get("notes") or old.get("notes") or ""
    if old.get("size"):
        slide["size"] = old["size"]
    slide["stale"] = True


def log_tail(out, lines=12, name="engine.log"):
    try:
        with open(os.path.join(out, name), errors="replace") as f:
            return "\n".join(f.read().strip().splitlines()[-lines:])
    except OSError:
        return ""


SHEET_CODE = r'''
import json, sys
from PIL import Image, ImageDraw, ImageFont
spec = json.load(open(sys.argv[1]))
cols, cell, pad, label = spec["cols"], spec["cell"], 16, 30
try:
    font = ImageFont.load_default(18)
except TypeError:
    font = ImageFont.load_default()
for sheet in spec["sheets"]:
    items = sheet["items"]
    rows = (len(items) + cols - 1) // cols
    ch = round(cell * spec["ratio"])
    W = pad + cols * (cell + pad)
    H = pad + rows * (label + ch + pad)
    img = Image.new("RGB", (W, H), (244, 244, 246))
    draw = ImageDraw.Draw(img)
    for i, it in enumerate(items):
        x = pad + (i % cols) * (cell + pad)
        y = pad + (i // cols) * (label + ch + pad)
        draw.text((x + 2, y + 4), it["label"], fill=(40, 40, 48), font=font)
        box = (x, y + label, x + cell, y + label + ch)
        try:
            pic = Image.open(it["png"]).convert("RGB")
            pic.thumbnail((cell, ch))
            img.paste(pic, (x + (cell - pic.width) // 2, y + label + (ch - pic.height) // 2))
        except Exception:
            draw.rectangle(box, fill=(225, 225, 230))
            draw.text((x + 12, y + label + 12), it.get("why") or "not rendered", fill=(150, 40, 40), font=font)
        draw.rectangle(box, outline=(200, 200, 208))
    img.save(sheet["path"], "JPEG", quality=86)
'''


def sheets(python, out, manifest):
    """Contact sheets of the show (each slide's last build, numbered), for an
    overview and for an agent's first look. Named by content, so a changed
    deck gets a new picture address."""
    show = [s for s in manifest["slides"] if s.get("shown")]
    if not show:
        return []
    size = manifest.get("size") or [1280, 720]
    per = SHEET_COLS * SHEET_ROWS
    folder = os.path.join(out, "sheets")
    os.makedirs(folder, exist_ok=True)
    spec = {"cols": SHEET_COLS, "cell": SHEET_CELL, "ratio": float(size[1]) / float(size[0] or 1), "sheets": []}
    names = []
    for start in range(0, len(show), per):
        items = []
        for n, slide in enumerate(show[start : start + per], start + 1):
            builds = slide.get("builds") or []
            png = os.path.join(out, builds[-1]["png"]) if builds and builds[-1].get("png") else ""
            label = "%d  %s" % (n, slide["name"])
            if slide.get("hidden"):
                label += "  (hidden)"
            items.append({"label": clip(label, 44), "png": png, "why": "error" if slide.get("error") else ""})
        digest = hashlib.sha1(json.dumps(items, sort_keys=True).encode()).hexdigest()[:10]
        name = "sheet-%d-%s.jpg" % (start // per + 1, digest)
        names.append(name)
        path = os.path.join(folder, name)
        if not os.path.isfile(path):
            spec["sheets"].append({"path": path, "items": items})
    if spec["sheets"]:
        spec_path = os.path.join(folder, "spec.json")
        write_json(spec_path, spec)
        try:
            subprocess.run([python, "-c", SHEET_CODE, spec_path], timeout=120, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except (OSError, subprocess.SubprocessError):
            pass
    for old in os.listdir(folder):
        if old.startswith("sheet-") and old not in names:
            try:
                os.remove(os.path.join(folder, old))
            except OSError:
                pass
    return ["sheets/" + n for n in names if os.path.isfile(os.path.join(folder, n))]


def built_clips(pages, deck, keys):
    """The engine's show pages as each built slide's clips, in build order.
    A page of a slide still building, or of one whose build failed, has a
    `pending` flag and is left out."""
    root = os.path.realpath(deck)
    out = {}
    for page in pages:
        name = page.get("scene") or ""
        if not name or "pending" in page:
            continue
        file = ""
        if isinstance(page.get("file"), str):
            try:
                file = os.path.relpath(os.path.realpath(page["file"]), root).replace(os.sep, "/")
            except ValueError:
                file = ""
            if file.startswith(".."):
                file = ""
        entry = out.setdefault(name, {"src": keys.get(name, ""), "clips": []})
        entry["clips"].append({
            "file": file,
            "kind": page.get("kind") or "video",
            "loop": bool(page.get("loop")),
            "auto": bool(page.get("autoNext")),
            "rate": float(page.get("rate") or 1.0),
        })
    return out



def clips(args):
    started = time.time()
    deadline = started + max(30, args.deadline)
    out = os.path.abspath(args.out)
    deck = os.path.abspath(args.deck)
    os.makedirs(out, exist_ok=True)
    path = os.path.join(out, CLIPS)
    result = {"v": VERSION, "deck": deck, "at": now_ms(), "height": args.height,
              "state": "building", "of": 0, "slides": {}, "failed": {}}

    def finish(state, code, **more):
        result["state"] = state
        result["took_ms"] = int((time.time() - started) * 1000)
        result.update(more)
        write_json(path, result)
        return code

    if not os.path.isdir(deck):
        return finish("failed", 2, error="%s is not a folder" % deck)
    python, looked = find_python(args.python)
    if not python:
        return finish("missing", 3, missing="python", looked=looked)
    engine_dir, looked = find_engine(args.engine, python)
    if engine_dir is None:
        return finish("missing", 3, missing="engine", looked=looked, python=python)

    # A cache of its own: a render of the stills may run beside this. One
    # background worker, as the engine ships: the builds take every core.
    engine = Engine(python, engine_dir, deck, out, log="clips-engine.log", workers=1)
    try:
        engine.call("open", deadline, deck=deck, cache=os.path.join(out, "cache-clips"))
        state = engine.call("state", deadline)
        scenes = state.get("scenes") or []
        shown = [s for s in scenes if not s.get("hidden")]
        result["of"] = len(shown)
        if not shown:
            return finish("ok", 0)
        keys = source_keys(deck, scenes + (state.get("unusedScenes") or []))
        write_json(path, result)
        # `current` + `ahead` is the show's own way to build: a slide that
        # fails is skipped and the rest go on, and every finished slide is
        # reported as it lands.
        answer = engine.call("present", deadline, current=shown[0].get("name"), ahead=1, height=args.height)
        if answer.get("ok") is False:
            return finish("failed", 6, error=clip(answer.get("error"), ERROR_CHARS))
        while True:
            try:
                msg = engine.next_event(deadline)
            except TimeoutError:
                try:
                    engine.call("cancel", time.time() + 5)
                except Exception:  # noqa: BLE001
                    pass
                return finish("partial", 0)
            if msg.get("event") != "present":
                continue
            phase = msg.get("phase")
            if phase in ("ready", "update"):
                result["slides"] = built_clips(msg.get("slides") or [], deck, keys)
                write_json(path, result)
            elif phase == "failed":
                result["failed"][msg.get("scene") or ""] = clip(msg.get("error"), 1500)
                write_json(path, result)
            elif phase == "built":
                return finish("ok", 0)
            elif phase == "cancelled":
                return finish("partial", 0)
            elif phase == "error":
                return finish("failed", 6, error=clip(msg.get("error"), ERROR_CHARS))
    except TimeoutError:
        return finish("partial" if result["slides"] else "failed", 4,
                      error="Manimble's engine did not answer in time.")
    except EngineClosed:
        return finish("failed", 5, error="Manimble's engine stopped. " + log_tail(out, name="clips-engine.log"))
    except RuntimeError as exc:
        return finish("failed", 6, error=clip(exc, ERROR_CHARS))
    finally:
        engine.close()


# --- the engine, wider -----------------------------------------------------------

def render_workers():
    """Background workers for the stills. Manimble's engine renders on one
    background process (plus the one it keeps for edits); a deck's first
    render waited on slides one or two at a time on a machine with many
    cores. Each worker is a Python with Manim loaded (~200-250 MB while it
    renders), started only when it has a slide to render: at most one per
    two cores and per 4 GB of memory."""
    cpus = os.cpu_count() or 2
    return max(1, min(5, cpus // 2, memory_gb() // 4))


def memory_gb():
    """This machine's memory in whole GB (8 when it can't be told)."""
    try:
        if sys.platform == "darwin":
            out = subprocess.check_output(["sysctl", "-n", "hw.memsize"], stderr=subprocess.DEVNULL, timeout=5)
            return int(out.strip()) >> 30
        return (os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")) >> 30
    except (OSError, ValueError, subprocess.SubprocessError, AttributeError):
        return 8


def widen_engine(core, workers):
    """More background workers for the stills in Manimble's engine, made
    from its own parts: `_loop` pulls the next queued slide and renders it
    on `render_worker`, so each extra loop runs with a worker of its own
    behind that name. Anything missing (an engine that changed) leaves the
    engine as it is."""
    needed = ("WorkerProc", "Manimble")
    if not all(hasattr(core, n) for n in needed):
        return
    M = core.Manimble
    if not all(hasattr(M, n) for n in ("__init__", "_loop", "close")):
        return
    local = threading.local()

    class Current(object):
        """`render_worker` as the running loop's own worker."""

        def __init__(self, default):
            object.__setattr__(self, "_default", default)

        def _now(self):
            return getattr(local, "worker", None) or object.__getattribute__(self, "_default")

        def __getattr__(self, name):
            return getattr(self._now(), name)

        def __setattr__(self, name, value):
            setattr(self._now(), name, value)

    init, close = M.__init__, M.close
    restart = getattr(M, "_restart_workers", None)

    def __init__(self, *a, **k):
        init(self, *a, **k)
        # The engine loads its kept renders only for the show's slides, so a
        # slide outside order.txt was rendered again on every ask. Its record
        # is checked as any other (the code's key, every file it read).
        try:
            shown = set(s["name"] for s in self.scenes)
            for s in self.all_scenes:
                if s["name"] not in shown:
                    self._load_disk(s["name"])
        except Exception:  # noqa: BLE001 - rendered on ask, as before
            pass
        if workers <= 1:
            return
        try:
            first = self.render_worker
            media = os.path.dirname(first.media_dir)
            extra = [core.WorkerProc(self.python, self.deck, "background-%d" % (i + 2), core.Path(media))
                     for i in range(workers - 1)]
        except Exception:  # noqa: BLE001 - the engine's own single worker stays
            return
        self._chimaera_workers = extra
        self.render_worker = Current(first)

        def loop(w):
            local.worker = w
            self._loop()

        for w in extra:
            threading.Thread(target=loop, args=(w,), daemon=True).start()

    def close_all(self):
        try:
            close(self)
        finally:
            for w in getattr(self, "_chimaera_workers", ()):
                try:
                    w.close()
                except Exception:  # noqa: BLE001
                    pass

    M.__init__ = __init__
    M.close = close_all
    if restart is not None:
        # manim reads manim.cfg once per worker: a changed one restarts them all.
        def restart_all(self):
            restart(self)
            for w in getattr(self, "_chimaera_workers", ()):
                w.restart()

        M._restart_workers = restart_all


def run_engine():
    """`python driver.py _engine`: Manimble's JSON-lines engine, widened."""
    import runpy

    try:
        import manimble.core as core

        widen_engine(core, int(os.environ.get("CHIMAERA_MANIMBLE_WORKERS") or 1))
    except Exception as exc:  # noqa: BLE001 - the engine as Manimble ships it
        sys.stderr.write("chimaera: engine left as shipped: %r\n" % (exc,))
    runpy.run_module("manimble.rpc", run_name="__main__", alter_sys=True)
    return 0


def main():
    if sys.argv[1:2] == ["_engine"]:
        del sys.argv[1]
        return run_engine()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command")
    r = sub.add_parser("render", help="render a deck's slides and write deck.json")
    r.add_argument("--deck", required=True, help="the deck folder (the .py files of the slides)")
    r.add_argument("--out", required=True, help="where deck.json and the engine's cache go")
    r.add_argument("--python", default="", help="a Python that has Manim (default: found)")
    r.add_argument("--engine", default="", help="Manimble's engine folder (default: found)")
    r.add_argument("--deadline", type=float, default=280, help="seconds this run may take")
    c = sub.add_parser("clips", help="build the show's animations and write clips.json")
    c.add_argument("--deck", required=True, help="the deck folder (the .py files of the slides)")
    c.add_argument("--out", required=True, help="where clips.json and the engine's cache go")
    c.add_argument("--python", default="", help="a Python that has Manim (default: found)")
    c.add_argument("--engine", default="", help="Manimble's engine folder (default: found)")
    c.add_argument("--height", type=int, default=720, help="the clips' height: 720, 1080, 1440 or 2160")
    c.add_argument("--deadline", type=float, default=560, help="seconds this run may take")
    args = parser.parse_args()
    if args.command == "render":
        return render(args)
    if args.command == "clips":
        return clips(args)
    parser.print_help()
    return 2


if __name__ == "__main__":
    sys.exit(main())
