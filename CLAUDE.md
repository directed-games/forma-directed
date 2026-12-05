# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Forma is a pure-Rust headless 3D polyhedral modeling engine for AI agents: one geometry + language core exposed through a CLI, a stdio MCP server, a WASM npm package (`forma-3d`), and an opt-in HTTP server. `AGENTS.md` and `SKILL.md` describe how to *use* Forma as a modeling tool; this file is about *developing* it.

## This repository is `forma-directed`

It is the Directed Games build of upstream Forma (`wrong-nebula/forma`): upstream `main`, plus our own additions, plus open upstream pull requests merged early for model quality. The goal it serves is models built from reference images that hold up when seen close. The README section "What this build changes" is the record of every difference, with binary sizes and token counts. Keep it true: update it in the same change that adds, removes or re-measures something.

- Upstream's own text (most of `README.md`, `AGENTS.md`, `SKILL.md`, `docs/`) describes upstream. Leave it alone unless a change here makes it wrong.
- To take new upstream commits: merge upstream `main` (never rebase; each upstream PR we carry is its own merge commit), rebuild `wasm/forma.wasm`, run the lint gate, the tests and `npm test`, then re-measure the sizes in the README table.
- Files that conflict on most merges because both sides edit them: `crates/forma-core/src/scene.rs` (scene export), `crates/forma-core/src/ops.rs` (bevel), `crates/forma-lang/src/pipeline.rs` (name and kwarg tables), `wasm/forma.wasm` (always rebuild, never pick a side).
- `package.json` still carries upstream's package name. The npm publish workflow only runs in the upstream repository; do not publish a release or a package from here without renaming it first.
- Reference images, generated models and working notes are not part of the repository. Do not commit them. CI also rejects tracked files that contain a local absolute path (`scripts/check_local_paths.py`).

## Commands

```bash
cargo build --release                       # native `forma` + `forma-mcp` (default-members only)
cargo test                                  # default-members: forma-core, forma-lang, forma-cli, forma-mcp
cargo test -p forma-lang --test lang_ergonomics                    # one integration-test file
cargo test -p forma-lang --test lang_ergonomics macros_work_as     # one test (name substring)
cargo test -p forma-server -p forma-build -p forma-print           # opt-in crates are NOT covered by a bare `cargo test`
cargo run -q -p forma-cli -- eval --strict --out part.glb script.forma   # run the CLI from source (file or stdin)
cargo run -q -p forma-cli -- spec [--topic lang] [--gbnf]                # print the compiled language spec
cargo run -q -p forma-build --bin forma-ref -- --help                    # reference-image tool (measure, outline, hull, compare, texture)
npm run build:wasm && npm test              # rebuild wasm/forma.wasm, then run tests/npm_smoke.mjs
python3 bench/gate_verify.py                # 12-mesh verification, MCP token budget, binary size, fuzz (needs trimesh, scipy, tiktoken + release build)
```

CI (`.github/workflows/ci.yml`) runs exactly:

```bash
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --release -p forma-core -p forma-lang -p forma-cli -p forma-mcp -p forma-server -p forma-build -p forma-print \
  -- --skip test_10000_fuzzed_modeling_operations_zero_crashes_zero_nans
npm run build:wasm && npm test
python3 scripts/check_local_paths.py
```

- Clippy is a gate (`-D warnings`, lint levels in `[workspace.lints]` of `Cargo.toml`). Run it before pushing.
- The 10,000-op fuzz test in `crates/forma-core/tests/fuzz_invariants.rs` is skipped in CI; run it in `--release` when touching the kernel.
- `npm run build:wasm` is a POSIX-shell script (inline `RUSTFLAGS=...`, `cp`, `command -v`) and needs the `wasm32-unknown-unknown` target; `wasm-opt` is optional. On Windows `npm run` hands it to `cmd.exe` and it fails: run the script text in Git Bash, `eval "$(node -e "console.log(require('./package.json').scripts['build:wasm'])")"`.
- `npm test` exercises the **committed** `wasm/forma.wasm`, so Rust changes are invisible to it until the WASM is rebuilt.
- There is no `rustfmt.toml`, and the code is not rustfmt-clean (wide lines, hand-packed arrays). CI does not run `fmt`. Do not run `cargo fmt`; match the surrounding style by hand.
- Many files use CRLF line endings. A script that patches source must keep the file's own line endings.

## Architecture

Eight workspace crates in two tiers. `default-members` is the core that must stay small; everything else is opt-in and must add 0 bytes / 0 tokens to core.

```
forma-cli  forma-mcp      forma-wasm  forma-server  forma-build  forma-print     (surfaces)
        \      |              |            |             |            /
                         forma-lang        (Forma-Pipe + Forma-DSL parsers/evaluators, specs, GBNF)
                              |
                         forma-core        (f64 PolyMesh kernel, Scene, invariants, render, import/export)
```

Every surface calls the same entry point, `forma_lang::eval_script(&mut Scene, Dialect, src)`, so a script yields identical geometry everywhere.

Modules this build adds or changes most:

- `forma-core/src/export_opts.rs`: export pivots, the scene-wide smoothing default and provenance `extras`. Every `.glb` export goes through it, single part or whole scene.
- `forma-core/src/view.rs`: the free-camera renderer behind `forma render --yaw --pitch ...` (metallic/roughness shading, sun, sky, shadows, fixed framing).
- `forma-core/src/fillet.rs` (edge fillets, upstream PR 16) and `seam_fillet.rs` (blends along a boolean seam, ported from upstream PR 21).
- `forma-build`: the manifest builder with QA limits (`lib.rs`, `qa.rs`) and the `forma-ref` binary (`refs.rs` cameras, measuring, hulls and scoring; `mask.rs` silhouettes; `texture.rs` projection of the references onto the model; `png.rs` hand-rolled codec).

### Eval lifecycle (`forma-lang/src/lib.rs` + `forma-core/src/scene.rs`)

1. `eval_script` captures the previous invariants and calls `scene.begin_transaction()`.
2. The dialect evaluator mutates the `Scene`. Parts live in a `BTreeMap<String, Arc<CachedPart>>`, so a snapshot is an O(1) `Arc` clone; an op builds a new `PolyMesh` and swaps only that part's entry.
3. `Scene::set_part` is the invariant gate: it computes `MeshInvariants` (watertight, non-manifold, boundary, winding, finite, volume) and, when `scene.strict_manifold` is set, returns `SceneError::InvariantViolation`.
4. On any error `abort_transaction` restores geometry, scalars, and unit; on success `scene.observe()` builds the ~100-token text diff (`WT=ok NM=0 … bbox size tags`) plus structured JSON.

`is_invariant_violation_err` matches on the error *string* (`"invariant violation on '"`) to drive CLI exit code `3` — keep that message stable.

`Scene::new()` defaults are for local use (`allow_fs_import = true`, `max_statements = 4096`, `strict_manifold = false`); each surface sets its own policy (the CLI turns strict on by default, `forma-server` disables filesystem import and lowers limits).

### Forma-Pipe evaluator (`forma-lang/src/pipeline.rs`)

A single-pass recursive-descent parser that **evaluates while parsing — there is no AST**. Consequences:

- `parse_*` functions return `Val` (`Num`/`Bool`/`Str`/`List`/`Mesh`; tuples are lists) directly.
- Laziness (`if(c, a, b)`) is done by *skipping tokens* (`skip_arg`); macros (`def`) and list comprehensions store token ranges and re-run the parser over them, bounded by the `MAX_*` constants at the top of the file.
- Primitives and scalar functions are match arms in `eval_call`; pipe steps are match arms in `apply_pipe_op`.
- Name assignment decides persistence: `name = mesh` → `scene.set_part`, `name = number` → `scene.set_scalar` (persists across `eval` calls), `_name` stays parser-local. Macros do not persist across evals.

Adding or renaming a primitive/op means touching all of these, or the "unknown name / did you mean" and kwarg validation will reject it:

- `CALL_NAMES` / `PIPE_OP_NAMES` (or `SOFT_CALL_NAMES` for helpers a user `def` may shadow)
- `allowed_call_kwargs` / `allowed_pipe_kwargs` and `max_call_positional` / `max_pipe_positional`
- the match arm in `eval_call` / `apply_pipe_op`
- `grammar/forma_pipe.gbnf` (hand-maintained; `include_str!`'d into `forma-lang` as `SPEC_PIPE_GBNF`, nothing checks it against the parser)
- the spec text: `SPEC_PIPE` for core syntax, or a `spec_topic` entry for anything specialized

`compact.rs` is the second dialect (`Forma-DSL`, positional line-oriented); it shares `Scene` but none of the parser.

### Spec text is a budgeted artifact

`SPEC_PIPE` in `forma-lang/src/lib.rs` is embedded verbatim in the MCP `eval` tool description, so every character added costs every MCP client prompt tokens. Upstream's stated budget is 800 `o200k` tokens for the whole 4-tool schema, and `bench/gate_verify.py` still asserts it, but upstream `main` itself measures about 1,100 and this build about 1,140 (exact figures in the README table). Treat the README figure as the number not to grow: put rarely used features in `spec_topic` (`deform`, `curves`, `uv`, `remesh`, `scene`, `lang`), which agents fetch on demand through `inspect(topic)` / `forma spec --topic`.

The topic list is hard-coded in several places; adding a topic means updating `spec_topic`, the `SPEC_PIPE` "Topics:" line, CLI help in `forma-cli`, the MCP schema in both `forma-mcp/src/main.rs` and `bin/forma-mcp.mjs`, `forma-server` help, `lib/edge.mjs`, `lib/index.d.ts`, and `docs/reference/`.

### Native and JS surfaces are parallel implementations

- `crates/forma-wasm` is a hand-written C ABI (`forma_alloc`, `forma_session_*`, result buffer) with no `wasm-bindgen`. `lib/edge.mjs` is the loader/wrapper (`FormaEngine`, `FormaSession`); `lib/index.mjs` (Node) and `lib/workerd.mjs` (Cloudflare) are thin entry points over it, selected by `package.json` export conditions. `lib/edge.mjs` must keep zero `node:*` imports.
- `bin/forma.mjs` re-implements the CLI argument parsing of `crates/forma-cli/src/main.rs`, and `bin/forma-mcp.mjs` re-implements the tool schema and dispatch of `crates/forma-mcp/src/main.rs`. A new flag, tool parameter, or exit-code rule has to be added on both sides, plus `lib/index.d.ts` and `docs/reference/cli.md` / `apis.md` (which carry a native-vs-WASM parity matrix).
- A new WASM export needs the `extern "C"` function, its wrapper in `lib/edge.mjs`, and a rebuilt `wasm/forma.wasm`.

### Units and coordinates

Core geometry is unitless `f64`, right-handed, Z-up. `Scene.unit` (default metres) travels with snapshots and is applied only at export: `.3mf`/`.step` declare it, `.glb` scales to metres and converts to Y-up, `.stl`/`.obj` are raw.

## Project rules (from `CONTRIBUTING.md`, as applied here)

1. **Keep core small** — pure Rust. Core deps are only `serde`, `serde_json`, `thiserror`, `smallvec`; PNG/Deflate, ZIP (3MF), HTTP, and JSON-RPC are all hand-rolled. Do not add dependencies to default-member crates. This build accepts a larger binary for model quality (sizes in the README table); it does not accept new core dependencies.
2. **Keep MCP compact** — 4 tools; see the token note above.
3. **Strict watertightness** — `--strict` must reject non-manifold, open-boundary, inverted-winding, NaN, or zero-volume results and roll back cleanly. An operation that cannot do what was asked returns an error; it does not return its input unchanged.
4. **Domain pipelines go in opt-in crates** excluded from `default-members` (as `forma-build`, `forma-print` and `forma-server` are). Rigging, animation, baking, and PBR rendering are out of scope for upstream; the reference-texture projection here lives in `forma-build` for that reason.

Bug fixes come with a regression test (see `crates/*/tests/*regressions*.rs`). Work meant for upstream goes there as its own pull request from a branch off upstream `main`, with the size and token cost stated; large features, new ops, or new crates get an upstream issue first.

## Things that drift

- Headline numbers (MCP token count, binary sizes, version string) are repeated across `README.md`, `AGENTS.md`, `SKILL.md`, `llms.txt`, `CONTRIBUTING.md`, and `docs/`. Those are upstream's numbers and already disagree in places. The figures for this build are only in the README section "What this build changes".
- A release bumps `[workspace.package] version` in `Cargo.toml`, `package.json`, `Cargo.lock`, the version strings in `docs/` and `ROADMAP.md`, and commits a rebuilt `wasm/forma.wasm`. Upstream does this; we take it by merging.
- `bench/colab_autoresearch*.py` and `notebooks/` are historical; their embedded patches are already merged and must not be re-applied.
