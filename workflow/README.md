# From reference to animated model: one workflow for every subject

These tools join Forma (modelling) to the engines around it: hullyeah (finishing),
BoneDry (rigging and motion) and Jolteon (lit renders). The conventions below were tested
on one subject of each class (an object, a character, a creature and a vehicle) and hold
for all of them. `examples/run_examples.py` rebuilds three of those tests and checks them.

## Layout

All engines sit side by side in one folder, each built in release mode:

```
model-workflow/
  forma/            upstream Forma (unchanged)
  forma-directed/   this repo: Forma plus this workflow   target/release/{forma,forma-mcp,forma-ref}
  hullyeah/         UV, AO bake, LODs, collision hulls     target/release/{hullyeah,hullyeah-mcp}
  bonedry/          rigs, skinning, motion, engine export   target/release/bonedry
  jolteon/          path-traced lit renders                 target/release/jolteon (CPU)
                                                            target-gpu/release/jolteon (--features gpu)
```

`examples/rigid-stack/stack.py` serves all of them as one MCP gateway. Set
`STACK_REPOS` to the `model-workflow` folder and `STACK_FORMA_BIN` to this repo's
`forma-mcp` so the gateway uses this build of Forma.

## Conventions for every subject

| Convention | Rule | Why |
|---|---|---|
| Frame | Z up, metres, the subject's front faces -Y, its left is +X, it stands on z = 0 | Forma's reference views and glTF export assume it; game engines import -Y front as their forward |
| Rest pose | Model the pose the rig binds to: A-pose for characters, neutral standing pose with limbs apart for creatures, closed and at rest for vehicles and objects | The reference pose becomes the bind pose; limbs that touch cannot be skinned apart |
| Parts | One named part per thing that moves, not one per material. Several materials on one moving thing: name them `COMPONENT__MATERIAL` and merge them with `glb_components.py` | Riggers and engines move objects; Forma gives each part one material |
| Names | Identifiers only (`canopy`, `wheel_FL`, `thigh_BL`), unique across the file | Jolteon scripts, BoneDry joints and engine bone maps refer to parts by name |
| Pivots | Write every hinge, axle and bone point in the asset's own coordinates, measured on the model | One set of numbers serves the rig, the render and the engine |
| Insides | Anything that opens (a canopy, door, lid, mouth) needs its inside modelled to the same standard as its outside | A closed model hides it; the open pose shows it at once |
| Review | Check animated results in the Workbench viewer (it plays glTF clips) and with `lit_review.py`, not only in measuring renders | Skinning faults, separated joints and empty interiors show only under motion and light |

## Which rig for which subject

| Subject | Rig | BoneDry path | Frame turn |
|---|---|---|---|
| Object (lid, drawer, lamp arm) | rigid parts + joints | `rig_from_parts` · `joint(type="hinge"/"slider"/...)` · `actuate` | none |
| Vehicle (door, canopy, wheels, turret) | rigid parts + joints | the same, `actuate(..., continuous=true)` for spinning | none |
| Character (two legs) | skinned skeleton | `skeleton` · `bone(..., tag=)` · `bind_skin` · `walk_cycle` / `run_cycle` | yes |
| Creature (four legs) | skinned skeleton | `skeleton` · `bone` with quadruped names · `bind_skin` · `quadruped_gait` | yes |

Rigid joints work in any frame. BoneDry's procedural locomotion (`walk_cycle`,
`run_cycle`, `quadruped_gait`), its foot-slide lint and its root motion assume the subject
faces +X, and its Godot, Unity and Unreal exports do not correct that. Its `load()` also
ignores node transforms above a mesh. So for locomotion, turn the asset at the boundary:

```
python glb_yaw.py asset.glb rig_in.glb 90 --bake      # vertices into BoneDry's frame
bonedry eval --strict --out rigged.glb script.bd       # bones written in that frame: asset (x, y, z) -> (-y, x, z)
python glb_yaw.py rigged.glb final.glb -90             # back to the asset frame (adds one root node)
python gltf_motion.py final.glb                        # feet should travel along Y, not X
```

### Skeleton names BoneDry looks for

- Two legs (`walk_cycle`, by tag): `pelvis`, `spine`, `chest`, `head`, `leg_L`/`leg_R` (thigh
  then shin), `foot_L`/`foot_R`, `arm_L`/`arm_R`, `tail`.
- Four legs (`quadruped_gait`, by bone name): `pelvis`, `spine`, `chest`, `neck`, `head`,
  `tail_1`, `tail_2`, `thigh_FL/FR/BL/BR` (front legs parented to `chest`, back legs to
  `pelvis`), `shin_FL/FR/BL/BR`. Each shin's tail is the hoof. This needs the bone-shin fix
  to `quadruped_gait` (local BoneDry branch `model-workflow-fixes`); upstream BoneDry
  drives the knee to the ground on a `bone()` skeleton.

## Tools

| Tool | Does |
|---|---|
| `glb_components.py in.glb out.glb [--map m.json] [--rest NAME]` | Merges Forma parts into one node per moving component, every material kept |
| `glb_yaw.py in.glb out.glb DEG [--bake]` | Turns a file about the vertical axis (root node, or baked into the vertices) |
| `gltf_motion.py clip.glb [node ...]` | How far each animated node travels along X, Y, Z in the asset frame |
| `lit_review.py model.glb out_dir [--gpu]` | Six path-traced views (hero, front, side, rear, top, low) framed from the model's bounds, Jolteon strict checks, one sheet |
| `../examples/rigid-stack/rigid_glb.py` | `bind_clip` copies a rigid BoneDry clip onto the finished visual file; `pose_code` writes a pose as Jolteon transforms |
| `examples/run_examples.py OUT_DIR` | Builds, rigs, animates and checks a humanoid, a quadruped and a hinged vehicle hatch |

Vehicle example in full:

```
forma eval --strict --scene --out hatch.glb hatch.forma        # parts body__paint, hatch__glass, ...
python glb_components.py hatch.glb hatch_components.glb         # two nodes: body, hatch
bonedry eval --strict --out hatch_open_rig.glb hatch_open.bd   # hinge + actuate + swept-collision lint
```

then, with `examples/rigid-stack` on `sys.path`, copy the clip onto the full-material file:

```python
from pathlib import Path
from rigid_glb import bind_clip
bind_clip(Path("hatch_components.glb"), Path("hatch_open_rig.glb"), Path("hatch_open.glb"))
```

If parts that stay still are left as separate links, BoneDry's swept-collision lint reports
every pair of them that touches, even when they are joined with fixed joints. Merge
everything that does not move into one component (`--rest body`).

## Known limits

- Jolteon has no orthographic camera in its scene language and no comparison against a
  reference; measure fidelity with `forma render --camera ortho` and `forma-ref compare`,
  and use Jolteon for the look.
- Jolteon's `frame()` fits a bounding sphere, so long subjects come out small;
  `lit_review.py` computes the camera from the bounding box instead.
- Jolteon's strict check fails a view when any hero part is hidden. `lit_review.py` makes
  only the largest part the hero.
- Upstream BoneDry's `quadruped_gait` works on its own rigid quadruped but not on a
  `bone()` skeleton (fixed on the local branch, see above).
