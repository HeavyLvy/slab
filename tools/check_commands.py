#!/usr/bin/env python3
"""Compares slab's verdict on commands with a real server's, for each version.

  tools/check_commands.py [--java PATH] [--minecraft VERSION] [--show N]

It walks the command tree (src/gamedata/commands.txt) and writes each argument in many ways, right
and wrong. Every command becomes a function: the server refuses to load one with a mistake, and
`examples/commands.rs` says what slab thinks. Run it after changing src/command_text.rs or adding a
version. A command that only slab refuses is a bug in slab; one that only the server refuses is a
mistake slab does not find.
"""
import argparse
import collections
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

import verify_pack

ROOT = pathlib.Path(__file__).resolve().parent.parent
DATA = ROOT / "src/gamedata"

# What the server only finds when the command runs, or never says: names that do not exist.
ON_PURPOSE = re.compile("there is no .* in Minecraft$|the .* `.*` is only there")

NBT = ['{a:1b}', '{}', '{a:1b,b:"x",c:[1,2],d:[I;1,2],e:{f:1.5d}}', "{a:'x'}", '{ a : 1 , b : 2 }', '{"a b":1}', '{a:1', '{a}', '{a:}', '{a:1 b:2}', '{a:"x}', 'a', '{a:1,}', '{a:[1,"b"]}', '{a:"x\\ny"}', '{a:1x}', '{a:0x1F}', '{a:tru}', '{a:[]}', '{a:[1,2}', '{a:-5,b:+5}', '{a:.5}', '{a:1e3}', '{a:01}', '{a:1_000}', '{a:"\\q"}']
TEXT_NEW = ['"hi"', '{text:"hi"}', '{text:"hi",color:"red"}', '["a",{text:"b"}]', "'hi'", 'hi', '{text:"hi"', '{"text":"hi"}', '{selector:"@a"}', '{text:"a\\nb"}']
TEXT_OLD = ['"hi"', '{"text":"hi"}', '{"text":"hi","color":"red"}', '["a",{"text":"b"}]', "'hi'", 'hi', '{"text":"hi"', '{text:"hi"}', '{"selector":"@a"}', '{"text":"a\\nb"}']
WORDS = ["abc", "a_b.c-d+e", "a:b", "!", "x" * 40]
SAMPLES = {
    "bool": ["true", "false", "True", "1", "yes"],
    "time": ["10", "10s", "1.5d", "5t", "-1", "5x", "s", "0"],
    "word": WORDS,
    "objective": WORDS,
    "team": WORDS,
    "quoted_string": ["abc", '"a b"', "'a b'", '"a', 'a"b', '"a\\"b"'],
    "message": ["hi", "hello there; it's fine", "hi @a", "@e[type=cow] x"],
    "greedy_string": ["hi", "hello there; it's fine"],
    "entity": ["@a", "@e", "@s", "@p", "@r", "@n", "@x", "@", "Steve", "@e[limit=1]", "@a[limit=1]", "@e[type=cow]", "@e[type=minecraft:cow,distance=..5,sort=nearest,limit=1]", "@e[type=!#minecraft:undead,limit=1]", "@e[type=cwo]", "@e[type=player]", "@e[type=player,limit=1]", "@e[type=!player,limit=1]", "@s[limit=1]", "@s[sort=nearest]", "@e[limit=0]", "@e[distance=-1]", "@e[distance=5..1,limit=1]", "@e[x=1.5,dx=3,limit=1]", "@a[tag=!a,tag=b,team=,team=!x,limit=1]", "@a[scores={a=1..,b=..2,c=5},limit=1]", "@a[scores={a=x}]", "@a[gamemode=!creative,level=1..,limit=1]", "@a[gamemode=creativ]", "@e[nbt={a:1b},limit=1]", "@a[advancements={minecraft:story/root=true},limit=1]", "@e[foo=1]", "@e[name=\"a b\",limit=1]", "@e[name=!x,limit=1]", "@e[ limit = 1 ]", "@e[limit=1", "@e[limit=1,]", "@e[]", "@e[x_rotation=0..90,y_rotation=-45..45,limit=1]", "@e[predicate=a:b,limit=1]", "@e[limit=1,limit=1]", "@e[type=cow,type=pig,limit=1]", "@a[name=a,name=b,limit=1]", "@a[level=-1]", "@e[distance=..5.5,limit=1]", "@a[level=1.5]", "@r[type=cow]", "@p[type=cow]", "@a[type=cow]", "@e[distance=..]"],
    "game_profile": ["@a", "Steve", "@p", "@e", "@e[type=player]"],
    "score_holder": ["@a", "@s", "*", "#fake", "Steve", "a:b/c$%", "@e[limit=1]", "@x"],
    "block_pos": ["0 0 0", "~ ~ ~", "~1 ~-1 ~", "^ ^ ^1", "~ ^ ~", "0.5 0 0", "1 2", "~1.5 0 0", "a 0 0", "~ ~a ~", "-1 -2 -3", "~ ~"],
    "column_pos": ["0 0", "~ ~", "~1 ~-1", "^ ^", "0.5 0", "1", "a 0"],
    "vec3": ["0 0 0", "~ ~ ~", "0.5 -1.5 ~.5", "^ ^ ^1", "~ ^ ~", "1 2", "a 0 0", "1e3 0 0", "^1 ~ 0"],
    "vec2": ["0 0", "~ ~", "0.5 ~1", "^ ^", "^ 0", "1", "a 0"],
    "rotation": ["0 0", "~ ~", "~90 -45.5", "^ ^", "1", "a 0"],
    "angle": ["0", "~", "~90", "^", "a"],
    "block_state": ["stone", "minecraft:stone", "oak_stairs[facing=north,half=top]", "oak_stairs[facing=up]", "oak_stairs[facin=north]", "stone[facing=north]", "stone[]", "chest{Items:[]}", "chest[facing=north]{Items:[]}", "stnoe", "#minecraft:logs", "oak_log[axis=x,axis=y]", "oak_log[ axis = x ]", "oak_log[axis=x", "oak_log[axis]", "oak_log[axis=x,]", "wheat[age=7]", "wheat[age=8]", "Stone", "oak_log[AXIS=x]", "a:b", "stone{a:1"],
    "block_predicate": ["stone", "#minecraft:logs", "#logs", "#nothing", "oak_stairs[facing=north]", "oak_stairs[facing=up]", "#logs[axis=x]", "#logs[foo=x]", "chest{Items:[]}", "stnoe"],
    "item_stack": ["stone", "minecraft:diamond_sword", "diamond_sword[damage=5]", "diamond_sword[minecraft:damage=5,unbreakable={}]", "diamond_sword[damge=5]", "diamond_sword[damage]", "dimond", "stone[]", "stone[!max_stack_size]", "stone[custom_data={a:1}]", "stone[ damage = 5 ]", "#logs", "stone[damage=5", "stone{a:1}", "stone[damage=5,]", "stone[damage=5,damage=6]"],
    "item_predicate": ["*", "stone", "#minecraft:logs", "#nothing", "dimond", "*[damage=5]", "stone[damage~{durability:{min:5}}]", "*[count=5]", "*[count~{min:5}]", "stone[!damage]", "stone[damage=5|damage=6]", "stone[foo=1]", "stone[custom_data~{a:1}]", "*[]", "stone[damage]"],
    "item_slot": ["weapon.mainhand", "weapon", "armor.head", "container.0", "container.53", "container.54", "container.*", "hotbar.9", "armor.hat", "0", "saddle", "horse.saddle", "contents"],
    "nbt_compound_tag": NBT,
    "nbt_tag": [*NBT, "1", "1b", "1.5f", "abc", '"a b"', "[1,2,3]", "[I;1,2]", "[B;1b,2b]", "[I;1.5]", "[a,b]", "true", "5abc", "-", "1.5.2", "uuid(\"0-0-0-0-0\")", "bool(1)", "[{a:1},{b:2}]", "a:b", "'it\\'s'"],
    "nbt_path": ["a", "a.b.c", "a[0]", "a[-1].b", "a[]", "a[{b:1}]", "a[{b:1}].c", "{a:1}", "a{b:1}.c", '"a b".c', "a.", "a[", "a[x]", ".a", "a..b", "[0]", "a[0][1]", "a b", "a:b", "a[1.5]", "{}", "a[0]b"],
    "int_range": ["5", "1..5", "..5", "5..", "..", "5..1", "a", "1.5", "-5..-1", "1...5"],
    "float_range": ["5", "1.5..5", "..5", "5..", "..", "5..1", "a"],
    "particle": ["flame", "minecraft:flame", "dust", "nothing"],
    "dimension": ["overworld", "minecraft:the_nether", "nether", "a:b"],
    "function": ["a:b", "#a:b", "a", "A:b", "a:b/c", "#minecraft:tick", "a b"],
    "resource_location": ["a:b", "minecraft:x", "a/b", "A", "a:b:c", "#a:b"],
    "loot_table": ["minecraft:chests/simple_dungeon", "blocks/stone", "minecraft:nothing", "{pools:[]}"],
    "loot_predicate": ["{condition:\"minecraft:random_chance\",chance:0.5}"],
    "objective_criteria": ["dummy", "deathCount", "minecraft.mined:minecraft.stone", "mined:stone", "minecraft.mined:minecraft.stnoe", "nothing", "teamkill.red", "teamkill.rde", "minecraft.custom:minecraft.jump"],
    "operation": ["=", "+=", "-=", "*=", "/=", "%=", "<", ">", "><", "==", "+", "<="],
    "scoreboard_slot": ["list", "sidebar", "below_name", "belowName", "sidebar.team.red", "sidebar.team.rde", "sidebar.team.reset"],
    "color": ["red", "dark_blue", "reset", "rde", "RED", "#ff0000"],
    "team_color": ["red", "dark_blue", "reset", "rde", "RED", "#ff0000"],
    "gamemode": ["creative", "survival", "adventure", "spectator", "c", "Creative", "0"],
    "entity_anchor": ["eyes", "feet", "head"],
    "heightmap": ["world_surface", "motion_blocking", "motion_blocking_no_leaves", "ocean_floor", "world_surface_wg", "ocean_floor_wg", "surface"],
    "template_mirror": ["none", "front_back", "left_right", "x"],
    "template_rotation": ["none", "clockwise_90", "180", "counterclockwise_90", "90"],
    "swizzle": ["x", "xz", "zyx", "xx", "a", "xyzx"],
    "hex_color": ["ff0000", "f00", "#ff0000", "gggggg", "ff00", "FF0000"],
    "uuid": ["0-0-0-0-0", "dd12be42-52a9-4a91-a8a1-11c01849e498", "x", "0-0-0-0"],
}


def tree():
    """The nodes of commands.txt: (versions, name, is_argument, type, settings, end, goto, children)."""
    root = []
    stack = [(-1, root)]
    for line in (DATA / "commands.txt").read_text().splitlines():
        depth = len(line) - len(line.lstrip(" "))
        text, arrow, goto = line.strip().partition(" ->")
        goto = goto.strip() if arrow else None
        digits, name, *rest = text.split(" ")
        is_argument = re.match("<[a-zA-Z]", name)
        node = {"in": set(map(int, digits)), "end": name.endswith("!"), "name": name.strip("<>!") if is_argument else name.rstrip("!"), "goto": goto, "children": []}
        if is_argument:
            node["type"], node["settings"] = rest[0], dict(s.partition("=")[::2] for s in rest[1:])
        while stack[-1][0] >= depth:
            stack.pop()
        stack[-1][1].append(node)
        stack.append((depth, node["children"]))
    return root


class Writer:
    def __init__(self, version, index):
        self.index = index
        self.old = version == "1.21.1"
        self.root = [n for n in tree() if index in n["in"]]
        self.ids = collections.defaultdict(list)
        for line in (DATA / "ids.txt").read_text().splitlines()[1:]:
            registry, digits, *names = line.split(" ")
            if str(index) in digits:
                self.ids[registry] += names

    def samples(self, node):
        """Ways to write an argument; the first one is right."""
        kind, settings = node["type"], node["settings"]
        if kind in ("integer", "double", "float"):
            low, high = float(settings.get("min", -5)), float(settings.get("max", 1e6))
            whole = [f"{int(x)}" for x in (max(low, min(high, 1)), low, high, low - 1, high + 1)]
            return [*whole, "1.5", "abc", "-", "+5", "1e3", ".5", "5."]
        if kind == "component" or kind == "style":
            all_texts = TEXT_OLD if self.old else TEXT_NEW
            return all_texts if kind == "component" else [t for t in all_texts if t[0] == "{"][1:]
        if kind in ("item_slots", "slot_source"):
            return [*SAMPLES["item_slot"], "armor.*", "weapon.*", "*"]
        if kind == "entity" and "single_result" in settings:
            return ["@s", *SAMPLES[kind]]
        if kind == "entity" and "players_only" not in settings:
            return ["@e", *SAMPLES[kind]]
        if kind == "score_holder" and "multiple" not in settings:
            return ["@s", *SAMPLES[kind]]
        registry = settings.get("registry") or {"loot_modifier": "item_modifier", "dialog": "dialog", "feature": "worldgen/feature", "context_int_provider": "context_int_provider", "context_float_provider": "context_float_provider"}.get(kind)
        if kind == "resource_location":
            registry = {"sound": "sound_event", "recipe": "recipe", "advancement": "advancement"}.get(node["name"])
        if registry:
            names = self.ids.get(registry, [])
            tags = [f"#{t}" for t in self.ids.get(f"tags/{registry}", [])[:2]]
            some = names[:: max(1, len(names) // 4)][:5]
            return [*(some or ["a:b"]), *(f"minecraft:{n}" for n in some[:1]), "minecraft:nothing_like_it", *tags, "#minecraft:nothing", "Bad", "a b"]
        return SAMPLES.get(kind, ["a:b", "{}", "abc"])

    def write(self, node):
        return self.samples(node)[0] if "type" in node else node["name"]

    def finish(self, node, depth=0):
        """The shortest right way to end a command after `node`."""
        if node["end"] and depth > 0 or node["end"]:
            return ""
        if node["goto"] == "":
            return " say hi"
        if node["goto"] == "execute":
            return " run say hi"
        children = next(n for n in self.root if n["name"] == node["goto"])["children"] if node["goto"] else node["children"]
        ways = [f" {self.write(c)}{rest}" for c in children if self.index in c["in"] and depth < 12 for rest in [self.finish(c, depth + 1)] if rest is not None]
        return min(ways, key=len) if ways else None

    def all(self):
        out = []

        def visit(nodes, before):
            for n in nodes:
                if self.index not in n["in"]:
                    continue
                rest = self.finish(n)
                if rest is None:
                    continue
                forms = self.samples(n) if "type" in n else [n["name"]]
                for form in forms:
                    out.append(f"{before}{form}{rest}")
                here = before + self.write(n)
                if "type" not in n:
                    out.extend((f"{here}x{rest}", f"{here} zzz", f"{here} "))
                    if not n["end"]:
                        out.append(here)
                visit(n["children"], here + " ")

        visit(self.root, "")
        extra = ["stop", "op Steve", "/say hi", "say", "execute run say hi", "execute if score a o matches 1", "execute as @a run execute at @s run say hi", "return run return 1", "return run execute if entity @a", "give  @a stone", "execute as @a run", "execute as @a say hi", "execute if entity @a if entity @e", "execute store result score a o run list", "execute store result score a o"]
        return list(dict.fromkeys(c for c in out + extra if len(c) < 1500))


def server_refuses(java, release, fmt, commands):
    """The commands the server does not load a function with."""
    folder = pathlib.Path(tempfile.mkdtemp(prefix="slab-commands-"))
    try:
        (folder / "eula.txt").write_text("eula=true\n")
        (folder / "server.properties").write_text("online-mode=false\nlevel-type=minecraft:flat\ngenerate-structures=false\nview-distance=2\nserver-port=25793\n")
        pack = folder / "world/datapacks/p"
        functions = pack / "data/p/function"
        functions.mkdir(parents=True)
        meta = {"pack_format": fmt[0]} if fmt[0] < 82 else {"min_format": list(fmt), "max_format": fmt[0]}
        (pack / "pack.mcmeta").write_text(json.dumps({"pack": {"description": "x", **meta}}))
        for i, c in enumerate(commands):
            (functions / f"f{i}.mcfunction").write_text(c + "\n")
        server = verify_pack.Server(java, verify_pack.fetch_jar(release), str(folder))
        lines, up = server.wait_for(r"Done \(", 600)
        server.stop()
        if not up:
            sys.exit(f"the server {release} did not start: {lines[-5:]}")
        text = "\n".join(lines)
        why = {}
        for i, reason in re.findall(r"Failed to load function p:f(\d+)\n.*?Whilst parsing command on line 1: ([^\n]*)", text, re.S):
            why.setdefault(int(i), reason)
        return {int(i): why.get(int(i), "?") for i in re.findall(r"Failed to load function p:f(\d+)", text)}
    finally:
        shutil.rmtree(folder)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--java")
    ap.add_argument("--minecraft", help="only this version")
    ap.add_argument("--show", type=int, default=20, help="how many differences to print of each kind")
    args = ap.parse_args()
    java = verify_pack.find_java(args.java)
    targets = re.findall(r'Target \{ name: "([^"]+)", format: \((\d+), (\d+)\), server: "([^"]+)"', (ROOT / "src/datapack/target.rs").read_text())
    subprocess.run(["cargo", "build", "-q", "--example", "commands"], cwd=ROOT, check=True)
    slab = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "debug/examples/commands"
    wrong = 0
    for index, (name, major, minor, release) in enumerate(targets):
        if args.minecraft not in (None, name):
            continue
        commands = Writer(name, index).all()
        verdicts = subprocess.run([slab, name], input="\n".join(commands), capture_output=True, text=True, check=True).stdout.splitlines()
        assert len(verdicts) == len(commands), (len(verdicts), len(commands))
        refused = server_refuses(java, release, (int(major), int(minor)), commands)
        only_slab = [(c, v) for i, (c, v) in enumerate(zip(commands, verdicts)) if v != "ok" and i not in refused and not ON_PURPOSE.match(v)]
        only_server = [(c, refused[i]) for i, (c, v) in enumerate(zip(commands, verdicts)) if v == "ok" and i in refused]
        both = sum(v != "ok" and i in refused for i, v in enumerate(verdicts))
        print(f"== {name}: {len(commands)} commands, {len(refused)} refused by the server; slab finds {both} of them, misses {len(only_server)}, and refuses {len(only_slab)} that are right", flush=True)
        for title, found in (("only slab refuses", only_slab), ("only the server refuses", only_server)):
            for c, why in found[: args.show]:
                print(f"   {title}: {c[:150]}\n      {why[:200]}")
        wrong += len(only_slab)
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
