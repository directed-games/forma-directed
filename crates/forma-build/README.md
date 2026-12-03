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
