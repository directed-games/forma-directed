"""Merge a Forma scene .glb into one node per component, one primitive per material.

    python glb_components.py in.glb out.glb [--map components.json] [--rest NAME]

A Forma part has one material, so a moving thing with three materials is three parts.
Riggers, physics and game engines want the opposite: one object per thing that moves
(a door, a canopy, a wheel), carrying several material slots. This tool regroups:

  * by name: a part named COMPONENT__MATERIAL (two underscores) joins COMPONENT;
  * by map: components.json is {"component": ["part", ...], ...};
  * --rest NAME puts every part not claimed by the map or a name into component NAME
    (without it, such parts stay their own components).

Each component becomes one node named after it, holding one mesh whose primitives are
the parts' primitives, materials untouched. Component nodes sit at the origin (identity
transform); part node transforms are baked into the vertices first. Vertex data is
copied as is, so the geometry and materials are exactly those of the input.
Standard library only.
"""
import json
import struct
import sys

FLOAT = 5126


def read_glb(path):
    data = open(path, "rb").read()
    magic, version, _ = struct.unpack_from("<III", data, 0)
    if magic != 0x46546C67 or version != 2:
        raise SystemExit(f"{path}: not a glTF 2.0 .glb")
    off, doc, binary = 12, None, b""
    while off < len(data):
        size, kind = struct.unpack_from("<II", data, off)
        chunk = data[off + 8: off + 8 + size]
        if kind == 0x4E4F534A:
            doc = json.loads(chunk)
        elif kind == 0x004E4942:
            binary = chunk
        off += 8 + size
    return doc, bytearray(binary)


def write_glb(path, doc, binary):
    doc["buffers"] = [{"byteLength": len(binary)}]
    js = json.dumps(doc, separators=(",", ":")).encode()
    js += b" " * (-len(js) % 4)
    binary = bytes(binary) + b"\0" * (-len(binary) % 4)
    body = struct.pack("<II", len(js), 0x4E4F534A) + js + struct.pack("<II", len(binary), 0x004E4942) + binary
    open(path, "wb").write(struct.pack("<III", 0x46546C67, 2, 12 + len(body)) + body)


def qrot(q, v):
    x, y, z, w = q
    vx, vy, vz = v
    tx, ty, tz = 2 * (y * vz - z * vy), 2 * (z * vx - x * vz), 2 * (x * vy - y * vx)
    return [vx + w * tx + y * tz - z * ty, vy + w * ty + z * tx - x * tz, vz + w * tz + x * ty - y * tx]


def bake_node(doc, binary, node, done):
    """Apply a part node's translation/rotation/scale to its own vertex data."""
    t = node.pop("translation", [0, 0, 0])
    r = node.pop("rotation", [0, 0, 0, 1])
    s = node.pop("scale", [1, 1, 1])
    if "matrix" in node:
        raise SystemExit(f"node '{node.get('name', '')}': matrix transforms are not supported")
    if t == [0, 0, 0] and r == [0, 0, 0, 1] and s == [1, 1, 1]:
        return
    if len(set(s)) != 1:
        raise SystemExit(f"node '{node.get('name', '')}': non-uniform scale is not supported")
    for prim in doc["meshes"][node["mesh"]]["primitives"]:
        for key in ("POSITION", "NORMAL", "TANGENT"):
            index = prim["attributes"].get(key)
            if index is None:
                continue
            if index in done:
                raise SystemExit(f"accessor {index} is shared between transformed parts; cannot bake")
            done.add(index)
            acc = doc["accessors"][index]
            if acc["componentType"] != FLOAT:
                raise SystemExit(f"accessor {index}: only float data can be baked")
            view = doc["bufferViews"][acc["bufferView"]]
            n = 3 if acc["type"] == "VEC3" else 4
            stride = view.get("byteStride", 4 * n)
            start = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
            lo, hi = [float("inf")] * 3, [float("-inf")] * 3
            for i in range(acc["count"]):
                at = start + i * stride
                v = list(struct.unpack_from("<3f", binary, at))
                if key == "POSITION":
                    v = [a + b for a, b in zip(qrot(r, [c * s[0] for c in v]), t)]
                    lo = [min(a, b) for a, b in zip(lo, v)]
                    hi = [max(a, b) for a, b in zip(hi, v)]
                else:
                    v = qrot(r, v)
                struct.pack_into("<3f", binary, at, *v)
            if key == "POSITION":
                acc["min"], acc["max"] = lo, hi


def main():
    args = sys.argv[1:]
    mapping, rest = {}, None
    if "--map" in args:
        i = args.index("--map")
        mapping = json.load(open(args[i + 1]))
        del args[i: i + 2]
    if "--rest" in args:
        i = args.index("--rest")
        rest = args[i + 1]
        del args[i: i + 2]
    if len(args) != 2:
        raise SystemExit(__doc__)
    doc, binary = read_glb(args[0])
    if doc.get("skins") or doc.get("animations"):
        raise SystemExit("this tool regroups static models; the input has skins or animations")
    nodes = doc["nodes"]
    scene = doc["scenes"][doc.get("scene", 0)]
    owner = {p: c for c, parts in mapping.items() for p in parts}
    order, groups, done = [], {}, set()
    for i in scene["nodes"]:
        node = nodes[i]
        if node.get("children"):
            raise SystemExit(f"node '{node.get('name', '')}' has children; expected a flat Forma scene")
        name = node.get("name", f"node{i}")
        if "mesh" not in node:
            continue
        comp = owner.get(name) or (name.split("__")[0] if "__" in name else None) or rest or name
        bake_node(doc, binary, node, done)
        if comp not in groups:
            groups[comp] = []
            order.append(comp)
        groups[comp].append(node["mesh"])
    unknown = sorted(set(owner) - {nodes[i].get("name") for i in scene["nodes"]})
    if unknown:
        raise SystemExit(f"map names parts that are not in the file: {', '.join(unknown)}")
    meshes, new_nodes = [], []
    for comp in order:
        prims = [p for m in groups[comp] for p in doc["meshes"][m]["primitives"]]
        meshes.append({"name": comp, "primitives": prims})
        new_nodes.append({"name": comp, "mesh": len(meshes) - 1})
    doc["meshes"], doc["nodes"] = meshes, new_nodes
    doc["scenes"] = [{"nodes": list(range(len(new_nodes)))}]
    doc["scene"] = 0
    write_glb(args[1], doc, binary)
    for comp, mesh in zip(order, meshes):
        print(f"{comp}: {len(groups[comp])} part(s), {len(mesh['primitives'])} primitive(s)")


if __name__ == "__main__":
    main()
