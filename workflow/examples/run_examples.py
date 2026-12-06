"""Build, rig and animate one test subject per class and check the motion.

    python run_examples.py OUT_DIR

  character  humanoid.forma -> skinned skeleton -> walk_cycle       (BoneDry frame turn)
  creature   quadruped_gen.py -> skinned skeleton -> quadruped_gait (BoneDry frame turn)
  vehicle    hatch.forma -> components -> rigid hinge -> actuate   (no turn needed)

Every result is checked: feet and hooves travel along the asset's front axis (Y), not
sideways; the creature clip lints clean; the hatch's front lifts and its materials
survive. Exit code 0 when all pass.

Binaries come from FORMA_BIN and BONEDRY_BIN, or from the model-workflow layout:
<forma-directed>/target/release/forma and <forma-directed>/../bonedry/target/release/bonedry.
The creature needs BoneDry with the bone-shin fix to quadruped_gait (branch
model-workflow-fixes in the local clone); without it the clip's knees separate and
the loop-seam lint fails.
"""
import json
import os
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
WORKFLOW = HERE.parent
REPO = WORKFLOW.parent
sys.path.insert(0, str(WORKFLOW))
sys.path.insert(0, str(REPO / "examples" / "rigid-stack"))
from gltf_motion import motion_ranges  # noqa: E402

EXE = ".exe" if os.name == "nt" else ""
FORMA = os.environ.get("FORMA_BIN") or str(REPO / "target" / "release" / ("forma" + EXE))
BONEDRY = os.environ.get("BONEDRY_BIN") or str(REPO.parent / "bonedry" / "target" / "release" / ("bonedry" + EXE))


def run(cmd, cwd):
    r = subprocess.run([str(c) for c in cmd], cwd=cwd, capture_output=True, text=True)
    if r.returncode != 0:
        raise SystemExit(f"failed: {' '.join(map(str, cmd))}\n{r.stdout}\n{r.stderr}")
    return r.stdout + r.stderr


def yaw(src, dst, degrees, bake, cwd):
    run([sys.executable, WORKFLOW / "glb_yaw.py", src, dst, degrees] + (["--bake"] if bake else []), cwd)


def check(ok, label, detail):
    print(f"{'PASS' if ok else 'FAIL'}  {label}: {detail}")
    return ok


def along_front(ranges, names, label, minimum):
    ok = True
    for n in names:
        x, y, _ = ranges[n]
        ok &= check(y >= minimum and y > 3 * x, f"{label} {n} travels along the front axis",
                    f"X {x:.3f} m, Y {y:.3f} m")
    return ok


def character(out):
    shutil.copy(HERE / "humanoid.forma", out)
    shutil.copy(HERE / "humanoid_walk.bd", out)
    run([FORMA, "eval", "--strict", "--scene", "--out", "humanoid.glb", "humanoid.forma"], out)
    yaw("humanoid.glb", "humanoid_in.glb", "90", True, out)
    run([BONEDRY, "eval", "--strict", "--out", "humanoid_walk_rig.glb", "humanoid_walk.bd"], out)
    yaw("humanoid_walk_rig.glb", "humanoid_walk.glb", "-90", False, out)
    _, _, ranges = motion_ranges(out / "humanoid_walk.glb")
    return along_front(ranges, ["foot_L", "foot_R"], "character", 0.1)


def creature(out):
    run([sys.executable, HERE / "quadruped_gen.py", out], out)
    run([FORMA, "eval", "--strict", "--scene", "--out", "quadruped.glb", "quadruped.forma"], out)
    yaw("quadruped.glb", "quadruped_in.glb", "90", True, out)
    report = run([BONEDRY, "eval", "--strict", "--json", "--out", "quadruped_trot_rig.glb", "quadruped_trot.bd"], out)
    codes = re.findall(r'"code":\s*"([A-Z_]+)"', report)
    yaw("quadruped_trot_rig.glb", "quadruped_trot.glb", "-90", False, out)
    _, _, ranges = motion_ranges(out / "quadruped_trot.glb")
    ok = along_front(ranges, ["shin_FL", "shin_BR"], "creature", 0.05)
    return check(not codes, "creature trot lints clean", ", ".join(codes) or "no findings") and ok


def vehicle(out):
    shutil.copy(HERE / "hatch.forma", out)
    shutil.copy(HERE / "hatch_open.bd", out)
    run([FORMA, "eval", "--strict", "--scene", "--out", "hatch.glb", "hatch.forma"], out)
    run([sys.executable, WORKFLOW / "glb_components.py", "hatch.glb", "hatch_components.glb"], out)
    run([BONEDRY, "eval", "--strict", "--out", "hatch_open_rig.glb", "hatch_open.bd"], out)
    from rigid_glb import bind_clip
    bind_clip(out / "hatch_components.glb", out / "hatch_open_rig.glb", out / "hatch_open.glb")
    _, _, ranges = motion_ranges(out / "hatch_open.glb")
    data = (out / "hatch_open.glb").read_bytes()
    doc = json.loads(data[20:20 + struct.unpack_from("<I", data, 12)[0]])
    ok = check(ranges["hatch"][2] > 0.3 and max(ranges["body"]) < 1e-6, "vehicle hatch lifts, body stays",
               f"hatch Z {ranges['hatch'][2]:.3f} m, body {max(ranges['body']):.2g} m")
    return check(len(doc["materials"]) == 5 and len(doc["nodes"]) == 2, "vehicle keeps every material on two components",
                 f"{len(doc['nodes'])} nodes, {len(doc['materials'])} materials") and ok


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    out = Path(sys.argv[1]).resolve()
    results = []
    for name, step in (("character", character), ("creature", creature), ("vehicle", vehicle)):
        d = out / name
        d.mkdir(parents=True, exist_ok=True)
        results.append(step(d))
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
