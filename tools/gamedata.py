#!/usr/bin/env python3
"""Writes src/gamedata/*.txt: what Minecraft itself has, for each version slab builds for.

  tools/gamedata.py [--java PATH]

Run it after adding a version to src/datapack/target.rs. The ids come from each version's official
server: the reports of its data generator (`registries.json`, `blocks.json`) and the names of the
data files in it (enchantments, loot tables, tags, ..). Only names are kept. The servers are
downloaded like tools/verify_pack.py does; by running it you accept the Minecraft EULA.

ids.txt has every id, one line for each registry and set of versions:

  versions 1.21.1 26.1 ..                 the versions, numbered from 0
  mob_effect 01234 absorption bad_omen    ids that versions 0 to 4 have, without `minecraft:`
  mob_effect 4 freezing                   ids that only version 4 has

blocks.txt has the states of blocks, one line for each set of states: the versions, the states with
their values, and the blocks.

  01234 axis=x|y|z acacia_log basalt ..

commands.txt has the commands a function can use, as a tree. A line is a word, or an argument in
`<>` with its type. `!` means that the command can end there, `->` that it goes on like another
one, or like any command when nothing follows.

  01234 effect
   01234 clear!
    01234 <targets>! entity
"""
import argparse
import collections
import io
import itertools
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
# The names of slots, found the same way: how many there are of each kind, and those without a number.
SLOTS = {"container": 54, "enderchest": 27, "horse": 15, "hotbar": 9, "inventory": 27, "player.crafting": 4}
SLOT_NAMES = [
    "armor.body", "armor.chest", "armor.feet", "armor.head", "armor.legs", "contents", "horse.chest", "player.cursor",
    "weapon", "weapon.mainhand", "weapon.offhand",
]


def slots(version):
    """Yields (registry, id) for the slots of a version; a `slot_range` is several of them."""
    old = version == "1.21.1"
    rows = SLOTS | ({"villager": 8} if old else {"mob.inventory": 8})
    for name in [*SLOT_NAMES, "horse.saddle" if old else "saddle"]:
        yield "slot", name
    for row, count in rows.items():
        for n in range(count):
            yield "slot", f"{row}.{n}"
    for row in [*rows, "armor", "weapon"]:
        yield "slot_range", f"{row}.*"


# Commands for level 3 and 4. The report of 1.21.1 has no levels, so they are listed.
ADMIN = {
    "ban", "ban-ip", "banlist", "debug", "deop", "jfr", "kick", "op", "pardon", "pardon-ip", "perf", "publish", "save-all",
    "save-off", "save-on", "setidletimeout", "stop", "tick", "transfer", "unpublish", "whitelist",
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


def short(name):
    return name.removeprefix("minecraft:")


def argument(node):
    """The type of an argument with its settings, in the words of 26.4: `integer min=1 max=64`."""
    if "argument" in node:
        settings = dict(node["argument"])
        kind = short(settings.pop("type"))
    else:
        kind, settings = short(node["parser"]).removeprefix("brigadier:"), dict(node.get("properties", {}))
        if kind == "string":
            kind = {"word": "word", "phrase": "quoted_string", "greedy": "greedy_string"}[settings.pop("type")]
        elif kind == "entity":
            settings = {"players_only": settings["type"] == "players", "single_result": settings["amount"] == "single"}
        elif kind == "score_holder":
            settings = {"multiple": settings["amount"] == "multiple"}
    words = [kind]
    for key, value in sorted(settings.items()):
        # `context` and `auto_center` say nothing about what is allowed
        if value is True:
            words.append(key)
        elif value is not False and key not in ("context", "auto_center"):
            words.append(f"{key}={short(value) if isinstance(value, str) else format(value, '.10g')}")
    return " ".join(w for w in words if w != "auto_center")


def for_functions(name, node):
    """Whether a function (permission level 2, "gamemasters") can use the command."""
    need = node.get("permissions", {}).get("permission", {})
    level = need.get("level", node.get("required_level", 0))
    return level in (0, 1, 2, "all", "moderators", "gamemasters") and name not in ADMIN


def add_commands(tree, node, version):
    """Merges the children of a report's node into `tree`: {line: (versions, children)}."""
    for name, child in node.get("children", {}).items():
        # `datapack create` needs more than `datapack`; the speed rule is part of an experiment
        if not for_functions(None, child) or short(name) in ("minecartMaxSpeed", "max_minecart_speed"):
            continue
        line = name if child["type"] == "literal" else f"<{name}>"
        if child.get("executable"):
            line += "!"
        if child["type"] == "argument":
            line += " " + argument(child)
        if "redirect" in child:
            line += " -> " + child["redirect"][0]
        elif not child.get("children") and not child.get("executable"):
            line += " ->"  # any command: `execute .. run`, `return run`
        versions, children = tree.setdefault(line, (set(), {}))
        versions.add(version)
        add_commands(children, child, version)


def write_commands(tree, depth, out):
    # words before arguments, as the game reads them
    for line, (versions, children) in sorted(tree.items(), key=lambda x: (re.match("<[a-zA-Z]", x[0]) is not None, x[0])):
        out.append(" " * depth + "".join(map(str, sorted(versions))) + " " + line)
        write_commands(children, depth + 1, out)


def ids_of(java, jar, blocks_out, commands_out):
    """Yields (registry, id) for everything a server has. Adds its other reports to the lists."""
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run([java, "-DbundlerMainClass=net.minecraft.data.Main", "-jar", jar, "--reports", "--output", "out"], cwd=tmp, check=True, capture_output=True)
        reports = next(pathlib.Path(tmp).rglob("registries.json")).parent
        registries, blocks, commands = (json.loads((reports / f"{n}.json").read_text()) for n in ("registries", "blocks", "commands"))
    blocks_out.append(blocks)
    commands_out.append(commands)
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
    blocks, commands = [], []
    for i, (name, server) in enumerate(versions):
        for key in itertools.chain(ids_of(java, verify_pack.fetch_jar(server), blocks, commands), slots(name)):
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

    states = collections.defaultdict(set)
    for i, report in enumerate(blocks):
        for name, block in report.items():
            text = ",".join(f"{k}={'|'.join(v)}" for k, v in sorted(block.get("properties", {}).items()))
            states[short(name), text].add(i)
    lines = collections.defaultdict(list)
    for (name, text), have in states.items():
        if text:
            lines["".join(map(str, sorted(have))), text].append(name)
    (OUT.parent / "blocks.txt").write_text("".join(f"{have} {text} {' '.join(sorted(names))}\n" for (have, text), names in sorted(lines.items())))

    tree = {}
    for i, report in enumerate(commands):
        usable = {n: c for n, c in report["children"].items() if for_functions(n, c)}
        add_commands(tree, {"children": usable}, i)
    out = []
    write_commands(tree, 0, out)
    (OUT.parent / "commands.txt").write_text("\n".join(out) + "\n")
    for path in sorted(OUT.parent.glob("*.txt")):
        print(f"wrote {path.relative_to(ROOT)}: {path.stat().st_size // 1024} KB")


if __name__ == "__main__":
    main()
