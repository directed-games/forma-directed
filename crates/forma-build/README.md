# forma-build

Opt-in production build + QA gate for Forma assets. It is a separate workspace crate
(excluded from `default-members`), so it adds 0 bytes to core `forma` / `forma.wasm` and
0 tokens to `forma-mcp`.

```bash
cargo build --release -p forma-build
forma-build forma-build.json            # build every asset, exit 1 if any fails QA
forma-build --only crate --force        # rebuild one asset
forma-build --deny-warnings --json      # CI: warnings fail too, machine-readable output
```

For each asset it writes, into `out_dir`:

| File | Contents |
| --- | --- |
| `<name>.glb` (or `.blend`) | Multi-node scene export with the asset's pivot/smoothing defaults and `extras.forma` QA metadata per node |
| `<name>.png` | Software preview (`quad` view by default) |
| `<name>.qa.json` | Report (`forma-build/qa@1`): verdict, stats, and every check |
| `build-report.json` | Summary of the whole run |

Assets whose script, settings and Forma version are unchanged are reused from the previous
report (`--force` rebuilds). Outputs are written even when QA fails, so failures can be inspected.

## Manifest

```json
{
  "out_dir": "build",
  "defaults": { "unit": "m", "pivot": "base", "smooth": 35, "max_tris": 20000 },
  "assets": [
    { "src": "props/crate.forma", "max_materials": 2, "grounded": true },
    { "src": "props/lamp_*.forma", "name": "SM_", "allow_floating": ["bulb"] }
  ]
}
```

Paths are relative to the manifest. A `*` in the file name expands to one asset per match
(`name` then acts as a prefix). Unknown keys are rejected, so typos fail loudly.

| Key | Default | Meaning |
| --- | --- | --- |
| `src` | required | Forma script (a UTF-8 BOM is ignored) |
| `name` | file stem | Asset name (letters, digits, `_ - .`) |
| `dialect` | `pipe` | `pipe` or `compact` |
| `unit` | `m` | Initial model unit (`units(...)` in the script still wins) |
| `strict` | `true` | Reject non-manifold results during evaluation |
| `pivot` | `origin` | Export pivot default: `origin`, `center`, `base` |
| `smooth` | off | Export auto-smooth angle for parts without `smooth()` / `flat()` |
| `format` | `glb` | `glb` or `blend` (needs Blender) |
| `preview`, `preview_size`, `preview_view` | `true`, `768`, `quad` | Preview PNG |
| `max_tris`, `max_materials` | none | Budgets (fail when exceeded) |
| `max_size` | none | `[x, y, z]` bounding-box limit in model units |
| `grounded` | `false` | Require the lowest point at Z = 0 |
| `allow_floating` | `[]` | Parts allowed to float (lamps, hanging signs) |
| `contact_tol` | `1e-4 * diagonal` | Gap below which pieces count as touching |

## Checks

| Check | Status on failure | What it catches |
| --- | --- | --- |
| `eval` | fail | Script errors and `--strict` invariant violations |
| `manifold` (per part) | fail | Open boundaries, non-manifold edges, non-finite vertices |
| `degenerate` (per part) | warn | Zero-area faces |
| `floating` | warn | Shells not connected through contacts to anything on the ground plane. Works per shell, so one loose rivet inside a `rivets` part is caught |
| `coincident` | fail | Same-facing coplanar faces shared by two parts (z-fighting). Downward faces on the ground plane are ignored |
| `tris`, `materials`, `size`, `grounded` | fail | Manifest budgets |

## Exit codes

`0` every asset passed (warnings allowed unless `--deny-warnings`) · `1` an asset failed QA or
errored · `2` usage or manifest error.

# forma-ref

`forma-ref` (a second binary in this crate) maps reference images to camera views, so a model is
built and checked against measurements instead of estimates made by eye.

```bash
cargo build --release -p forma-build          # builds forma-build and forma-ref
forma-ref measure refs/ --longest 10          # proportions, and whether the views agree
forma-ref outline refs/ --view top --longest 10
forma-ref grid    refs/ --longest 10 --out grids/   # each picture under a grid in model coordinates
forma-ref hull    refs/ --longest 10 --out hull.forma
forma-ref regions refs/ --longest 10 --out labels/  # paint, dark and glass areas in model coordinates
forma-ref compare refs/ ship.forma --longest 10 --out review/ --min-iou 0.9
forma-ref texture refs/ ship.forma --longest 10 --out textured/   # paint the references onto the model
```

## Reference set

A folder of orthographic pictures of one subject on a plain or transparent background, named
after the view: `front.png`, `back.png`, `left.png`, `right.png`, `top.png`, `bottom.png` (any
subset; other PNG files are ignored and listed). Each name is a fixed camera of
`forma render --yaw --pitch`:

| View | yaw, pitch | Image right | Image up |
| --- | --- | --- | --- |
| `front` | 0, 0 | +X | +Z |
| `back` | 180, 0 | -X | +Z |
| `left` | 270, 0 | +Y | +Z |
| `right` | 90, 0 | -Y | +Z |
| `top` | 180, 90 | -X | -Y |
| `bottom` | 0, -90 | +X | -Y |

Convention: the model's **front faces -Y**, Z is up; `left` shows the model's own left side
(+X); in `top` and `bottom` the front of the model points to the top of the picture. If your
pictures follow another convention, map them yourself with `--map NAME=FILE@YAW,PITCH` or a
`refs.json` next to the images:

```json
{ "longest": 10, "threshold": 18,
  "views": { "front": "front.png", "top": { "image": "plan.png", "yaw": 0, "pitch": 90 },
             "hero": { "image": "concept.png", "yaw": 35, "pitch": 25 } } }
```

A view at any other angle (like `hero`) is scored by `compare` and carves the solid `hull`
writes; it has no model coordinates of its own, so `measure`, `outline` and `grid` skip it. PNG
only (8/16-bit gray, RGB, palette, alpha; not interlaced).

## Commands

- **`measure`** solves the subject's size along x, y and z from every view at once (each view
  shows two axes at its own scale) and scales it so the longest side is `--longest`. It reports
  how far each view's silhouette is from that consensus (`stretch`), the left-right symmetry of
  the front, back, top and bottom silhouettes, and the overlap of opposite views after
  mirroring. It warns when a view disagrees with the others, looks turned a quarter turn, or is
  an unmirrored copy of its opposite. Generated multi-view images are often inconsistent; this
  is where you find out, before modelling.
  It also says where the views contradict each other. A point of the subject shows in every
  view, so each pixel of a silhouette needs some depth behind it at which all the other views
  show the subject too. The pieces of a silhouette with no such depth are listed in model
  coordinates, with their share of the outline and the views that rule them out
  (`back: shows the subject at x 0.05..1, z 0.55..1 (21.6% of its outline), but the front view
  leaves no room for it`). No solid can match every view there, so decide which view to follow
  before modelling that part. Views may differ by 1% of the longest side before anything is
  reported, and only what the silhouettes prove is reported: two views that place a feature
  differently are not flagged when a third leaves room for both readings. `--json` carries the
  list as `contradictions`.
- **`regions`** reads what is inside the outlines. All views are split in one shared palette
  (at most `--colours`, default 6; colours closer than `--merge` are one colour, with
  brightness counted at 60% so the lit and the shaded side of one paint stay together), and
  every connected area of one colour covering at least `--min` of its silhouette (default
  0.003) is listed per view with its box and centre in model coordinates: where a paint band
  starts and ends, how large a dark recess is. `--outlines` adds each area as a polygon ready
  for `extrude2d`; `--out DIR` writes `DIR/<view>_regions.png`, the view redrawn in its palette
  colours, to check the split by eye.
  It ends with the colours that two views show at different places along the axis they share
  (`c2 #985e48: left has it at y 1.85..2.56, top at y 0.91..1.66 (0.92 apart)`), nearest first.
  Such an area may simply be hidden from one of the two views; when it is not, the views
  disagree about where it is and one has to be chosen. Views lit very differently can give one
  paint two palette colours; raise `--merge` when that happens.
- **`outline`** traces each silhouette into a polygon in model coordinates (x and y centred on
  the origin, z from 0), simplified to `--tol` (share of the silhouette's longer side, default
  0.004), printed as a Forma list to paste into `extrude2d`.
- **`grid`** writes each axis-aligned reference picture under a grid ruled in the same model
  coordinates (`DIR/<view>_grid.png`): labelled lines every `--step` units (by default 8 to 20
  along the longer side), faint lines at a fifth of that, red lines through 0. Read where a
  step, a chamfer or a panel line starts and ends off the grid and model it there; the outline
  alone does not show features inside the silhouette.
- **`hull`** writes a Forma-Pipe script whose part `hull` is the intersection of the extruded
  top, side and front outlines. It is the largest solid that fits those three silhouettes: the
  outlines are exact, the inside is not (a fin seen from the front runs the length of the body).
  Use it as the block to cut parts from, or as the coordinate source for parts you model.
  An opening seen through the subject (a window, the gap inside a ring) is cut through the hull
  as well (`extrude2d(..., holes=[...])`).
  Views at other angles then carve it further. Three axis views cannot tell a box from the same
  box with its vertical edges cut off; a view from 45 degrees can. Such a view has no fixed
  place on the model, so its scale and position are fitted to the solid the views before it
  left, its outline is extruded along its own camera direction, and the result is intersected
  (one `_aN` line per view, with the fit in a comment). A view is left out, with a warning that
  says why, when more than 3% of its silhouette lies outside what the other views allow (a
  wrong yaw or pitch, or a picture of a different design), or when cutting with it would remove
  more than 1% of what an axis view shows. `--json` prints the script with the views that
  carved (`carved_by`: scale, position, overlap) and the ones that were not used (`skipped`).
  The fit assumes a camera far away: a picture with strong perspective fits poorly and is
  left out rather than allowed to cut the wrong shape.
- **`compare`** evaluates a script and scores every view: silhouette overlap (IoU, 1 = identical)
  after fitting both silhouettes to their bounding boxes, the width/height ratio of each, and
  the model's overall proportions next to the references'. Where the outlines differ it prints
  the largest regions as boxes in model coordinates:

  ```text
  left      0.935    3.707      3.717     5.6%    0.9%
      missing 3.1% at y[1.2598, 3.3887] z[1.6764, 1.9103]
  ```

  `--out DIR` writes `sheet.png`, one row per view: the reference, the model, and the difference
  (grey = both, red = the model is missing material, blue = the model has extra). `--min-iou F`
  makes any view below `F` exit 1. A `HINT` line appears when the reference would match much
  better mirrored or turned, which means an image, its camera, or the model is the wrong way
  round. `--json` prints the full report.
- **`texture`** evaluates a script and paints the reference pictures onto the model. Every part
  is unwrapped and gets its own texture (`--size N` for the largest part, default 2048; smaller
  parts get less). Each texel takes its colour from the view that faces it best *and* sees it:
  a surface hidden behind another part never takes that part's picture. Views that face a
  surface nearly equally are blended. What no view colours is made up: in plain sight but
  without a pixel to trust (at a grazing angle, or within two pixels of an outline, on either
  side of it: the pixels along an outline blend the nearer surface with the farther one) it
  takes its neighbours' colour, a recess (an intake, the gap behind a mounted part) goes dark,
  the hidden face of a thin part (a fin, a pod wall) takes the picture of its other face, the
  rest takes its neighbours' colour or the part's mean. UV islands are kept at least three
  texels apart whatever the texture size, and the space between them is filled with the
  nearest colours, so the texture can be mip-mapped without dark or foreign edges. `--out DIR` (required) receives `model.glb` (textures
  embedded, the part's other material values kept; `--unlit` marks the materials
  `KHR_materials_unlit`, since the pictures already contain their lighting), `textured.png`
  (each reference beside the textured model from the same camera), `turn.png` (four corner
  views) and `sources.png` (the same four views coloured by where each colour came from: greens
  and blues are copied from a reference; yellow, orange, pink, red and black are made up). It
  prints how much of each part's surface came straight from a reference, and the share of every
  source.

  The pictures are projected, so the model has to be where the pictures say:

  - Fuse parts that touch into one solid (`a | add(b)`), not a `group()`. Fused parts share a
    real edge where they meet; grouped ones bury faces inside each other, which wastes texture
    and leaves the border between two pictures to a per-pixel depth test.
  - Do not model what a picture already draws unless it changes the outline (stripes, panels,
    canopy frames, clamps, small housings). A modelled detail a few centimetres from its drawn
    one shows up twice.
  - A feature placed from one view is wrong in every view that draws it somewhere else. Check
    each one against all the views that show it.

  Reference views of one subject often disagree about where a part is. When the model follows
  one view, another view's picture lands in the wrong place on it. An `align` rule in
  `refs.json` says where a view draws a region, so its colour is looked up there:

  ```json
  { "views": { "top": "top.png", "left": "left.png" },
    "align": [ { "view": "left", "box": [[2.1, -0.5, 0.1], [3.45, 5.2, 1.7]],
                 "axis": "y", "model": [-0.1, 4.92], "image": [1.0, 4.95] } ] }
  ```

  Inside `box` (opposite corners, model coordinates), a point's `axis` coordinate is moved from
  the `model` range to the `image` range before the `left` picture is read. Whether the view
  sees the point is still decided where the model really is.

Exit codes: `0` done · `1` the script failed or a view scored below `--min-iou` · `2` usage or
file error.

`compare` scores outlines only. Surface detail, colour and anything hidden inside the silhouette
of every view are not measured; `texture` copies colour, it does not score it.
