# Manimble decks in this workspace

A Manimble deck is a Manim Slides project: a folder of Python (usually `<project>/deck/`, with pictures in `<project>/assets/`). The person edits the same files on Manimble's canvas and in Chimaera, where each deck file opens with its rendered slides beside the code.

## How a deck is put together

- Every class with a `construct(self)` method, in any `.py` file of the deck folder, is a slide. The class name is the slide's name. Slides usually derive from `Deck` in `common.py`, which holds the theme constants (`FONT`, `TEXT_COLOR`, `MUTED_COLOR`, `ACCENT`, `BACKGROUND`) and shared helpers. Read `common.py` and two or three existing slides first, and write in the same style.
- `order.txt` lists the class names of the show, in order. A new slide is in the show only once its name is there. To drop a slide, take it out of `order.txt` (or end its class line with `# manimble hidden`) rather than deleting it.
- `self.next_slide()` ends a build: one click of the presenter. `self.next_slide(notes="...")` as the first statement holds the slide's speaker notes.
- Only `self.play(...)` and `self.wait(...)` record frames. Add objects before a build's last `play` or `wait`; a build that only adds objects ends with `self.wait(0.1)`.
- The frame is about 14.2 × 8 units centred on the origin (1280 × 720 pixels). Keep everything at least 0.3 units inside the edge.
- Code runs with the deck folder as the working directory.
- `slides/` inside the deck and `media/` beside it are build products (the show's animation clips): never edit them, and leave building them to the person (Animate in Chimaera, Present in Manimble).

## Write code that stays editable on the canvas

Manimble moves, retypes and recolours an object by rewriting the statement that made it.

- One object per statement, with literal arguments: `title = Text("Results", font=FONT, font_size=44, color=TEXT_COLOR).move_to((0, 3.2, 0))`.
- Position with numbers in `.move_to((x, y, 0))` (add `aligned_edge=LEFT` to line text up on its left edge). Keep loops and helpers for things nobody moves one at a time.
- Use the theme constants, and set a colour on every text, formula and axis (Manim's default white vanishes on a light theme).
- Leave `# manimble ...` comments, `manimble_helpers.py` and code you weren't asked to change exactly as they are: no renaming, reordering or reformatting.

## See what you made

- Do not run `manim` or `manim-slides` yourself. After every change call `manimble_slides` with the deck's folder and LOOK at the pictures: a contact sheet of the show, or `slides: "3"` (a number in the show, a range, or a class name) for full-size pictures, with `builds: true` to see every build of those slides.
- It also lists each slide that fails to render with the file and line, and, for the slides you ask for, every object with the line of code that made it and its box in pixels. Fix every error before saying a slide is finished.
- Check each build, not only the last: nothing overlaps, nothing runs off the slide, text contrasts with the background.
- Make one change at a time and say which slide (class name) it touched.

If Manimble's own skills are installed (`manimble-slides`, `manimble-new-deck`, `manimble-check`), they go deeper on recipes and pitfalls; this page and `manimble_slides` are enough without them.
