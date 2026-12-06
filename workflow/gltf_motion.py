"""Report how far each animated node travels along each axis, in the asset's Z-up frame.

    python gltf_motion.py animated.glb [node ...]

Reads a .glb, samples its first animation at every key time, composes node transforms
down the hierarchy and prints, per node, the world-space range of its origin along
X, Y and Z (glTF Y-up is converted back to Z-up: x, -z, y). Use it to check that a
clip moves parts in the direction you meant (a walk swings feet along the facing axis,
a hinge opens upward) without opening a viewer. Standard library only.
"""
import json
import math
import struct
import sys

COMPONENTS = {"SCALAR": 1, "VEC3": 3, "VEC4": 4}


def read_glb(path):
    data = open(path, "rb").read()
    magic, _version, _length = struct.unpack_from("<III", data, 0)
    if magic != 0x46546C67:
        raise SystemExit(f"{path}: not a .glb")
    off, doc, binary = 12, None, b""
    while off < len(data):
        size, kind = struct.unpack_from("<II", data, off)
        chunk = data[off + 8: off + 8 + size]
        if kind == 0x4E4F534A:
            doc = json.loads(chunk)
        elif kind == 0x004E4942:
            binary = chunk
        off += 8 + size
    return doc, binary


def accessor(doc, binary, index):
    acc = doc["accessors"][index]
    view = doc["bufferViews"][acc["bufferView"]]
    if acc["componentType"] != 5126:
        raise SystemExit("only float accessors are supported")
    n = COMPONENTS[acc["type"]]
    start = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
    stride = view.get("byteStride", 4 * n)
    return [struct.unpack_from(f"<{n}f", binary, start + i * stride) for i in range(acc["count"])]


def qmul(a, b):
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return (aw * bx + ax * bw + ay * bz - az * by, aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw, aw * bw - ax * bx - ay * by - az * bz)


def qrot(q, v):
    x, y, z, w = q
    vx, vy, vz = v
    tx, ty, tz = 2 * (y * vz - z * vy), 2 * (z * vx - x * vz), 2 * (x * vy - y * vx)
    return (vx + w * tx + y * tz - z * ty, vy + w * ty + z * tx - x * tz, vz + w * tz + x * ty - y * tx)


def sample(times, values, t, path):
    if t <= times[0]:
        return values[0]
    for i in range(1, len(times)):
        if t <= times[i]:
            u = (t - times[i - 1]) / max(times[i] - times[i - 1], 1e-12)
            a, b = values[i - 1], values[i]
            if path == "rotation":
                if sum(x * y for x, y in zip(a, b)) < 0:
                    b = tuple(-x for x in b)
                q = tuple(x + (y - x) * u for x, y in zip(a, b))
                m = math.sqrt(sum(x * x for x in q)) or 1
                return tuple(x / m for x in q)
            return tuple(x + (y - x) * u for x, y in zip(a, b))
    return values[-1]


def motion_ranges(path):
    """{node name: (X range, Y range, Z range)} in Z-up metres, for every animated node."""
    doc, binary = read_glb(path)
    nodes = doc["nodes"]
    parent = {c: i for i, n in enumerate(nodes) for c in n.get("children", [])}
    anims = doc.get("animations", [])
    if not anims:
        raise SystemExit("no animation in this file")
    anim = anims[0]
    channels = {}
    times_all = set()
    for ch in anim["channels"]:
        smp = anim["samplers"][ch["sampler"]]
        times = [t[0] for t in accessor(doc, binary, smp["input"])]
        times_all.update(times)
        channels[(ch["target"]["node"], ch["target"]["path"])] = (times, accessor(doc, binary, smp["output"]))

    def local(i, t):
        n = nodes[i]
        tr = n.get("translation", (0, 0, 0))
        rq = n.get("rotation", (0, 0, 0, 1))
        if (i, "translation") in channels:
            tr = sample(*channels[(i, "translation")], t, "translation")
        if (i, "rotation") in channels:
            rq = sample(*channels[(i, "rotation")], t, "rotation")
        return tuple(tr), tuple(rq)

    def world(i, t):
        tr, rq = local(i, t)
        if i in parent:
            ptr, prq = world(parent[i], t)
            return tuple(a + b for a, b in zip(ptr, qrot(prq, tr))), qmul(prq, rq)
        return tr, rq

    out = {}
    for i in sorted({i for i, _ in channels}):
        pts = []
        for t in sorted(times_all):
            p, _ = world(i, t)
            pts.append((p[0], -p[2], p[1]))
        out[nodes[i].get("name", f"node{i}")] = tuple(max(p[k] for p in pts) - min(p[k] for p in pts) for k in range(3))
    return anim, len(times_all), out


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    wanted = set(sys.argv[2:])
    anim, keys, ranges = motion_ranges(sys.argv[1])
    print(f"animation '{anim.get('name', '')}': {len(anim['channels'])} channels, {keys} key times")
    print(f"{'node':<22}{'X range':>10}{'Y range':>10}{'Z range':>10}   (Z-up metres; Forma front is -Y)")
    for name, rng in ranges.items():
        if wanted and name not in wanted:
            continue
        print(f"{name:<22}{rng[0]:>10.3f}{rng[1]:>10.3f}{rng[2]:>10.3f}")


if __name__ == "__main__":
    main()
