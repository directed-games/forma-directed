"""Turn a whole .glb about the vertical axis.

    python glb_yaw.py in.glb out.glb DEGREES [--bake] [--name NAME]

DEGREES is counter-clockwise seen from above (glTF +Y up, which is Forma's +Z).

Default: every scene's top-level nodes become children of one new node with that
rotation. Meshes, skins, animations and materials are untouched, so this is exact
and works on skinned, animated files.

--bake: rotate the vertex data instead (POSITION, NORMAL, TANGENT and every node's
translation and rotation), leaving no extra node. Use this on a static model that a
tool will read vertex by vertex: BoneDry's load() ignores node transforms above
the meshes, so a root node alone does not turn the mesh it rigs. Refuses files with
skins or animations.

Used at the rigging boundary. Forma assets face -Y (glTF +Z, what Godot, Unity and
Unreal importers expect); BoneDry's procedural cycles (walk_cycle, run_cycle,
quadruped_gait) and its foot-slide lint assume the subject faces +X. So:
    glb_yaw.py asset.glb rig_in.glb 90 --bake     (asset into BoneDry's frame)
    bonedry eval --in rig_in.glb ... --out rigged.glb
    glb_yaw.py rigged.glb final.glb -90           (result back to the asset frame)
Bone coordinates in the .bd script are then written in BoneDry's frame:
a point (x, y, z) of the Forma asset is (-y, x, z) there. Standard library only.
"""
import json
import math
import struct
import sys

FLOAT = 5126
WIDTH = {"VEC3": 3, "VEC4": 4}


def read_glb(path):
    data = open(path, "rb").read()
    magic, version, _ = struct.unpack_from("<III", data, 0)
    if magic != 0x46546C67 or version != 2:
        raise SystemExit(f"{path}: not a glTF 2.0 .glb")
    off, chunks = 12, []
    while off < len(data):
        size, kind = struct.unpack_from("<II", data, off)
        chunks.append([kind, bytearray(data[off + 8: off + 8 + size])])
        off += 8 + size
    doc = json.loads(next(c for k, c in chunks if k == 0x4E4F534A))
    rest = [c for c in chunks if c[0] != 0x4E4F534A]
    return doc, rest


def write_glb(path, doc, rest):
    js = json.dumps(doc, separators=(",", ":")).encode()
    js += b" " * (-len(js) % 4)
    body = struct.pack("<II", len(js), 0x4E4F534A) + js
    for kind, chunk in rest:
        chunk = bytes(chunk) + b"\0" * (-len(chunk) % 4)
        body += struct.pack("<II", len(chunk), kind) + chunk
    open(path, "wb").write(struct.pack("<III", 0x46546C67, 2, 12 + len(body)) + body)


def quat_y(degrees):
    half = math.radians(degrees) / 2
    return [0.0, math.sin(half), 0.0, math.cos(half)]


def qmul(a, b):
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return [aw * bx + ax * bw + ay * bz - az * by, aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw, aw * bw - ax * bx - ay * by - az * bz]


def turn(v, c, s):
    # Rotation about glTF +Y: x' = x cos + z sin, z' = -x sin + z cos.
    x, y, z = v
    return [x * c + z * s, y, -x * s + z * c]


def add_root(doc, degrees, name):
    nodes = doc.setdefault("nodes", [])
    for scene in doc.get("scenes", []):
        nodes.append({"name": name, "rotation": quat_y(degrees), "children": scene.get("nodes", [])})
        scene["nodes"] = [len(nodes) - 1]


def bake(doc, binary, degrees):
    if doc.get("skins") or doc.get("animations"):
        raise SystemExit("--bake is for static models; this file has skins or animations (use the default mode)")
    c, s = math.cos(math.radians(degrees)), math.sin(math.radians(degrees))
    done = set()
    for mesh in doc.get("meshes", []):
        for prim in mesh["primitives"]:
            targets = [prim["attributes"]] + prim.get("targets", [])
            for attrs in targets:
                for key in ("POSITION", "NORMAL", "TANGENT"):
                    if key not in attrs or attrs[key] in done:
                        continue
                    index = attrs[key]
                    done.add(index)
                    acc = doc["accessors"][index]
                    if acc["componentType"] != FLOAT or acc.get("sparse"):
                        raise SystemExit(f"accessor {index}: only plain float data can be baked")
                    view = doc["bufferViews"][acc["bufferView"]]
                    n = WIDTH[acc["type"]]
                    stride = view.get("byteStride", 4 * n)
                    start = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
                    lo, hi = [math.inf] * 3, [-math.inf] * 3
                    for i in range(acc["count"]):
                        at = start + i * stride
                        v = list(struct.unpack_from("<3f", binary, at))
                        v = turn(v, c, s)
                        struct.pack_into("<3f", binary, at, *v)
                        lo = [min(a, b) for a, b in zip(lo, v)]
                        hi = [max(a, b) for a, b in zip(hi, v)]
                    if key == "POSITION" and "min" in acc:
                        acc["min"], acc["max"] = lo, hi
    # A node N becomes R N R^-1 so that world transforms are R times the old ones.
    q, qi = quat_y(degrees), quat_y(-degrees)
    for node in doc.get("nodes", []):
        if "matrix" in node:
            raise SystemExit(f"node '{node.get('name', '')}': matrix transforms are not supported")
        if "translation" in node:
            node["translation"] = turn(node["translation"], c, s)
        if "rotation" in node:
            node["rotation"] = qmul(qmul(q, node["rotation"]), qi)


def main():
    args = sys.argv[1:]
    name, baking = "yaw_root", False
    if "--name" in args:
        i = args.index("--name")
        name = args[i + 1]
        del args[i: i + 2]
    if "--bake" in args:
        args.remove("--bake")
        baking = True
    if len(args) != 3:
        raise SystemExit(__doc__)
    src, dst, degrees = args[0], args[1], float(args[2])
    doc, rest = read_glb(src)
    if baking:
        binary = next((c for k, c in rest if k == 0x004E4942), bytearray())
        bake(doc, binary, degrees)
    else:
        add_root(doc, degrees, name)
    write_glb(dst, doc, rest)
    print(f"{dst}: turned {degrees:g} degrees about the vertical axis{' (baked)' if baking else ''}")


if __name__ == "__main__":
    main()
