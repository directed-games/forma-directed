"""Path-traced review sheet of any .glb under studio light, framed from its real bounds.

    python lit_review.py model.glb out_dir [--jolteon PATH] [--gpu] [--spp N]
                         [--views hero,front,side,rear,top,low] [--env studio_soft]

Writes out_dir/<view>.png for each view, out_dir/sheet.png (all views tiled) and the
.jolt scripts used. Each render runs with Jolteon's --strict check (framing, exposure,
convergence); a view that fails is reported, not saved.

Use it for the look of a model: materials, shading, how parts read under light. It is
not a measuring tool (perspective camera); compare against references with
`forma render --camera ortho` and `forma-ref compare`.

Views are named by where the camera stands relative to the subject's front (-Y in
Forma's frame): hero = front three-quarter from above, front, side (the subject's
left, +X), rear three-quarter, top, low = front three-quarter from below the belly
line. Works for objects, characters, creatures and vehicles alike.
"""
import argparse
import json
import math
import os
import re
import shutil
import struct
import subprocess
import sys

VIEWS = {  # name: (azimuth deg, elevation deg); az 0 looks from -Y (front), +az orbits counter-clockwise
    "hero": (-35, 22),
    "front": (0, 6),
    "side": (90, 4),
    "rear": (150, 18),
    "top": (0, 88),  # front at the bottom of the image
    "low": (-30, 2),
}
IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def glb_bounds(path):
    """World-space bounds of every mesh in Forma's Z-up frame (glTF Y-up converted back)."""
    data = open(path, "rb").read()
    n = struct.unpack_from("<I", data, 12)[0]
    doc = json.loads(data[20:20 + n])
    nodes = doc.get("nodes", [])

    def qrot(q, v):
        x, y, z, w = q
        vx, vy, vz = v
        tx, ty, tz = 2 * (y * vz - z * vy), 2 * (z * vx - x * vz), 2 * (x * vy - y * vx)
        return (vx + w * tx + y * tz - z * ty, vy + w * ty + z * tx - x * tz, vz + w * tz + x * ty - y * tx)

    lo, hi = [math.inf] * 3, [-math.inf] * 3
    sizes = {}  # node name -> bounding-box volume, to pick the main body

    def visit(i, t, r, s):
        node = nodes[i]
        lt, lr, ls = node.get("translation", [0, 0, 0]), node.get("rotation", [0, 0, 0, 1]), node.get("scale", [1, 1, 1])
        wt = tuple(a + b for a, b in zip(t, qrot(r, [c * s for c in lt])))
        x1, y1, z1, w1 = r
        x2, y2, z2, w2 = lr
        wr = (w1 * x2 + x1 * w2 + y1 * z2 - z1 * y2, w1 * y2 - x1 * z2 + y1 * w2 + z1 * x2,
              w1 * z2 + x1 * y2 - y1 * x2 + z1 * w2, w1 * w2 - x1 * x2 - y1 * y2 - z1 * z2)
        ws = s * ls[0]
        if "mesh" in node:
            nlo, nhi = [math.inf] * 3, [-math.inf] * 3
            for prim in doc["meshes"][node["mesh"]]["primitives"]:
                acc = doc["accessors"][prim["attributes"]["POSITION"]]
                for cx in (acc["min"][0], acc["max"][0]):
                    for cy in (acc["min"][1], acc["max"][1]):
                        for cz in (acc["min"][2], acc["max"][2]):
                            p = [a + b for a, b in zip(wt, qrot(wr, [cx * ws, cy * ws, cz * ws]))]
                            p = (p[0], -p[2], p[1])  # glTF Y-up -> Z-up
                            for k in range(3):
                                nlo[k], nhi[k] = min(nlo[k], p[k]), max(nhi[k], p[k])
            for k in range(3):
                lo[k], hi[k] = min(lo[k], nlo[k]), max(hi[k], nhi[k])
            name = node.get("name", "")
            sizes[name] = sizes.get(name, 0) + math.prod(b - a for a, b in zip(nlo, nhi))
        for c in node.get("children", []):
            visit(c, wt, wr, ws)

    scene = doc["scenes"][doc.get("scene", 0)]
    for i in scene["nodes"]:
        visit(i, (0, 0, 0), (0, 0, 0, 1), 1.0)
    if lo[0] == math.inf:
        raise SystemExit(f"{path}: no meshes")
    return lo, hi, max(sizes, key=sizes.get)


def camera_for(lo, hi, az, el, fov_y, aspect, margin=0.9):
    """Camera position that fits the bounding box corners inside the frame."""
    c = [(a + b) / 2 for a, b in zip(lo, hi)]
    a, e = math.radians(az), math.radians(el)
    d = (math.sin(a) * math.cos(e), -math.cos(a) * math.cos(e), math.sin(e))  # target -> camera
    f = [-v for v in d]
    up = (0, 0, 1)  # Jolteon keeps world Z up, so the top view has the front at the bottom
    right = (f[1] * up[2] - f[2] * up[1], f[2] * up[0] - f[0] * up[2], f[0] * up[1] - f[1] * up[0])
    rn = math.sqrt(sum(v * v for v in right))
    right = [v / rn for v in right]
    upv = (right[1] * f[2] - right[2] * f[1], right[2] * f[0] - right[0] * f[2], right[0] * f[1] - right[1] * f[0])
    ty = math.tan(math.radians(fov_y) / 2) * margin
    tx = ty * aspect
    dist = 0.0
    for x in (lo[0], hi[0]):
        for y in (lo[1], hi[1]):
            for z in (lo[2], hi[2]):
                r = [x - c[0], y - c[1], z - c[2]]
                depth = sum(p * q for p, q in zip(r, d))  # towards the camera
                need = max(abs(sum(p * q for p, q in zip(r, right))) / tx,
                           abs(sum(p * q for p, q in zip(r, upv))) / ty) + depth
                dist = max(dist, need)
    return [c[k] + d[k] * dist for k in range(3)], c, dist


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("glb")
    ap.add_argument("out")
    ap.add_argument("--jolteon", default=os.environ.get("JOLTEON_BIN") or shutil.which("jolteon"))
    ap.add_argument("--gpu", action="store_true", help="use --backend gpu (Vulkan/Metal build)")
    ap.add_argument("--spp", type=int, default=0, help="samples per pixel (default 128 on GPU, 384 on CPU)")
    ap.add_argument("--views", default=",".join(VIEWS))
    ap.add_argument("--env", default="studio_soft")
    ap.add_argument("--res", default="1200x800")
    args = ap.parse_args()
    if not args.jolteon:
        raise SystemExit("set --jolteon or JOLTEON_BIN to the jolteon binary")
    os.makedirs(args.out, exist_ok=True)
    w, h = (int(v) for v in args.res.lower().split("x"))
    spp = args.spp or (128 if args.gpu else 384)
    lo, hi, main_part = glb_bounds(args.glb)
    size = max(b - a for a, b in zip(lo, hi))
    # Strict mode fails a view when any hero part is hidden. Small parts (a lens, a
    # panel inset) are hidden from some angle on every real model, so only the largest
    # part is the hero; the whole model still frames the camera.
    hero = [f"{main_part} | hero(true)"] if IDENT.fullmatch(main_part) else []
    glb = os.path.abspath(args.glb).replace("\\", "/")
    fov = 30.0
    done = []
    for name in args.views.split(","):
        az, el = VIEWS[name]
        pos, target, dist = camera_for(lo, hi, az, el, fov, w / h)
        pos[2] = max(pos[2], lo[2] + 0.05 * size)  # stay above the studio floor
        key_d = dist * 0.9
        script = "\n".join([
            f'subject = import("{glb}", as="subject") | hero({"false" if hero else "true"})',
            *hero,
            f'stage = studio_cyclorama(size={size * 8:.3f}, color=(0.30, 0.31, 0.33), rough=0.85) | hero(false) | move(0, 0, {lo[2]:.4f})',
            f'rig = env("{args.env}", ev=0.5, rot=30) + area_light("key", size=({size * 0.6:.3f}, {size * 0.4:.3f}), ev=5.0, temp=5600) | aim(subject, az={az + 40}, el=45, dist={key_d:.3f})',
            f'cam = camera(fov={fov}, pos=({pos[0]:.4f}, {pos[1]:.4f}, {pos[2]:.4f}), target=({target[0]:.4f}, {target[1]:.4f}, {target[2]:.4f}))',
            f'render(engine="pt", res=({w}, {h}), spp={spp}, tone="agx", denoise="atrous", auto_ev=true, strict=true)',
        ]) + "\n"
        jolt = os.path.join(args.out, f"{name}.jolt")
        open(jolt, "w").write(script)
        cmd = [args.jolteon, "eval", jolt, "--out", os.path.join(args.out, f"{name}.png")]
        if args.gpu:
            cmd += ["--backend", "gpu"]
        r = subprocess.run(cmd, capture_output=True, text=True)
        first = (r.stdout + r.stderr).strip().splitlines()[:1]
        fails = [l.strip() for l in (r.stdout + r.stderr).splitlines() if l.strip().startswith("- ")]
        print(f"{name:<6} {first[0] if first else ''}" + (f"  {'; '.join(fails)}" if fails else ""))
        if os.path.exists(os.path.join(args.out, f"{name}.png")) and r.returncode == 0:
            done.append(name)
    if done:
        try:
            from PIL import Image
        except ImportError:
            print("Pillow not installed: no sheet.png")
            return
        cols = 3 if len(done) > 4 else 2
        rows = math.ceil(len(done) / cols)
        tw, th = w // 2, h // 2
        sheet = Image.new("RGB", (tw * cols, th * rows), (40, 40, 44))
        for k, name in enumerate(done):
            im = Image.open(os.path.join(args.out, f"{name}.png")).convert("RGB").resize((tw, th))
            sheet.paste(im, ((k % cols) * tw, (k // cols) * th))
        sheet.save(os.path.join(args.out, "sheet.png"))
        print(f"sheet: {os.path.join(args.out, 'sheet.png')}")
    sys.exit(0 if len(done) == len(args.views.split(",")) else 1)


if __name__ == "__main__":
    main()
