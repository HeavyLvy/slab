#!/usr/bin/env python3
"""Writes src/gamedata/ids.txt: every id Minecraft itself has, for each version slab builds for.

  tools/gamedata.py [--java PATH]

Run it after adding a version to src/datapack/target.rs. The ids come from each version's official
server: the reports of its data generator (`registries.json`, `blocks.json`) and the names of the
data files in it (enchantments, loot tables, tags, ..). Only names are kept. The servers are
downloaded like tools/verify_pack.py does; by running it you accept the Minecraft EULA.

The format, one line for each registry and set of versions:

  versions 1.21.1 26.1 ..                 the versions, numbered from 0
  mob_effect 01234 absorption bad_omen    ids that versions 0 to 4 have, without `minecraft:`
  mob_effect 4 freezing                   ids that only version 4 has
"""
import argparse
import collections
import io
import json
import pathlib
import re
import subprocess
import tempfile
import zipfile

import verify_pack

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "src/gamedata/ids.txt"
# In no report, and found by trying every id on a server of each version: the dimensions of the
# default world, entities that `summon` refuses, and particles that a command refuses without
# options (some since a later version).
FIXED = {
    "dimension": ["overworld", "the_end", "the_nether"],
    "not_summonable": ["fishing_bobber", "player"],
}
NEED_OPTIONS = {
    "block": 0, "block_crumble": 0, "block_marker": 0, "current_down": "26.4", "dust": 0, "dust_color_transition": 0,
    "dust_pillar": 0, "entity_effect": 0, "falling_dust": 0, "flash": "26.1", "geyser": 0, "geyser_base": 0,
    "geyser_plume": 0, "geyser_poof": 0, "item": 0, "sculk_charge": 0, "shriek": 0, "tinted_leaves": 0, "trail": 0,
    "vibration": 0,
}


def targets():
    text = (ROOT / "src/datapack/target.rs").read_text()
    return re.findall(r'Target \{ name: "([^"]+)", .*server: "([^"]+)"', text)


def registry_and_id(path):
    """`tags/worldgen/biome/is_ocean` -> (`tags/worldgen/biome`, `is_ocean`)"""
    parts = path.split("/")
    n = 1
    if parts[0] == "tags":
        n += 1
    if parts[n - 1] == "worldgen":
        n += 1
    return "/".join(parts[:n]), "/".join(parts[n:])


def ids_of(java, jar):
    """Yields (registry, id) for everything a server has."""
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run([java, "-DbundlerMainClass=net.minecraft.data.Main", "-jar", jar, "--reports", "--output", "out"], cwd=tmp, check=True, capture_output=True)
        registries = json.loads(next(pathlib.Path(tmp).rglob("registries.json")).read_text())
    for registry, content in registries.items():
        for name in content["entries"]:
            yield registry.removeprefix("minecraft:"), name.removeprefix("minecraft:")
    outer = zipfile.ZipFile(jar)
    inner = next(n for n in outer.namelist() if re.match(r"META-INF/versions/.*\.jar$", n))
    for name in zipfile.ZipFile(io.BytesIO(outer.read(inner))).namelist():
        m = re.match(r"data/minecraft/(.+)\.(json|nbt)$", name)
        # `datapacks` are the experiments, which a world has to turn on
        if m and not m.group(1).startswith("datapacks/"):
            yield registry_and_id(m.group(1))
    for registry, names in FIXED.items():
        for name in names:
            yield registry, name


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--java")
    java = verify_pack.find_java(ap.parse_args().java)
    versions = targets()
    names = [name for name, _ in versions]
    found = collections.defaultdict(set)
    for i, (name, server) in enumerate(versions):
        for key in ids_of(java, verify_pack.fetch_jar(server)):
            found[key].add(i)
            since = NEED_OPTIONS.get(key[1]) if key[0] == "particle_type" else None
            if since is not None and (since == 0 or i >= names.index(since)):
                found["particle_with_options", key[1]].add(i)
        print(f"{name}: {sum(i in v for v in found.values())} ids")
    lines = collections.defaultdict(list)
    for (registry, name), have in found.items():
        lines[registry, "".join(map(str, sorted(have)))].append(name)
    OUT.parent.mkdir(exist_ok=True)
    with OUT.open("w") as f:
        f.write("versions " + " ".join(names) + "\n")
        for (registry, have), names in sorted(lines.items()):
            f.write(f"{registry} {have} {' '.join(sorted(names))}\n")
    print(f"wrote {OUT.relative_to(ROOT)}: {len(found)} ids, {OUT.stat().st_size // 1024} KB")


if __name__ == "__main__":
    main()
