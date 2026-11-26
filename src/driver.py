#!/usr/bin/env python3
"""Chimaera's Manimble plugin: run Manimble's engine on one deck.

The plugin (a sandboxed WebAssembly component) cannot run Python itself; it
starts this file as a job. It finds a Python that has Manim and a copy of
Manimble's engine, starts the engine (`python -m manimble.rpc`, the documented
JSON-lines protocol the Manimble app itself speaks), asks it to render every
slide, and writes `deck.json` into the plugin's own output folder: the slides
in show order, a picture of each build, each slide's objects with the line of
code that made them, and render errors.

The deck folder is only read. The engine's cache lives in the output folder
too, so an unchanged slide is never rendered twice.

Standard library only, and no syntax newer than Python 3.6: the interpreter
that starts this may be any `python3`, not the one that has Manim.
"""

import argparse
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

    def __init__(self, python, engine, deck, out):
        env = dict(os.environ)
        if engine:
            env["PYTHONPATH"] = engine + (os.pathsep + env["PYTHONPATH"] if env.get("PYTHONPATH") else "")
        env["MANIMBLE_PYTHON"] = python
        env["PYTHONUNBUFFERED"] = "1"
        # The deck folder is the user's: no __pycache__ beside their slides.
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        extra = [os.path.dirname(python)] + [os.path.expanduser(p) for p in EXTRA_PATH]
        path = env.get("PATH", "/usr/bin:/bin").split(os.pathsep)
        env["PATH"] = os.pathsep.join(path + [p for p in extra if os.path.isdir(p) and p not in path])
        self.log = open(os.path.join(out, "engine.log"), "w")
        self.proc = subprocess.Popen(
            [python, "-u", "-m", "manimble.rpc"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.log,
            env=env,
            cwd=deck,
            universal_newlines=True,
        )
        self.lines = queue.Queue()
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
                continue
            if "error" in msg:
                raise RuntimeError(str(msg["error"]))
            return msg.get("result") or {}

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


def describe(engine, python, out, summary, shown, deadline):
    """One slide of the manifest from the engine's summary and scene."""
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
        scene = engine.call("scene", deadline, name=slide["name"])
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
        for summary in state.get("scenes") or []:
            if timed_out and summary.get("status") != "ready":
                manifest["slides"].append(dict(summary, shown=True, builds=[], objects=[], notes=""))
                continue
            manifest["slides"].append(describe(engine, python, out, summary, True, deadline))
        for i, summary in enumerate(state.get("unusedScenes") or []):
            if timed_out or i >= UNUSED_RENDERED or time.time() > deadline - 10:
                manifest["slides"].append(dict(summary, shown=False, builds=[], objects=[], notes=""))
                continue
            manifest["slides"].append(describe(engine, python, out, summary, False, deadline))
        for slide in manifest["slides"]:
            keep_last_good(slide, before)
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


def log_tail(out, lines=12):
    try:
        with open(os.path.join(out, "engine.log"), errors="replace") as f:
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


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command")
    r = sub.add_parser("render", help="render a deck's slides and write deck.json")
    r.add_argument("--deck", required=True, help="the deck folder (the .py files of the slides)")
    r.add_argument("--out", required=True, help="where deck.json and the engine's cache go")
    r.add_argument("--python", default="", help="a Python that has Manim (default: found)")
    r.add_argument("--engine", default="", help="Manimble's engine folder (default: found)")
    r.add_argument("--deadline", type=float, default=280, help="seconds this run may take")
    args = parser.parse_args()
    if args.command != "render":
        parser.print_help()
        return 2
    return render(args)


if __name__ == "__main__":
    sys.exit(main())
