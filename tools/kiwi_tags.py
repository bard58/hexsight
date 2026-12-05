#!/usr/bin/env python3
"""Dev tool: a first draft of src/suggest/kiwi_rules.rs from public CDragon files.

It runs offline. Download these files by hand first (the app never does):
  game/en_us/data/menu/en_us/lol.stringtable.json
  cdragon/arena/en_us.json
  plugins/rcp-be-lol-game-data/global/default/v1/cherry-augments.json
  plugins/rcp-be-lol-game-data/global/default/v1/augment-lists.json

Usage: py -3 tools/kiwi_tags.py STRINGTABLE ARENA CHERRY LISTS

It prints Rust lines for RULES. A person must review every line before it goes in
the table. The text only gives a hint: a card that names two damage types stays mixed.
"""
import json
import re
import sys

# (tag, markup names, plain words). A hit on any of them sets the tag.
TAGS = [
    ("AP", ["scaleap", "magicdamage"], ["ability power"]),
    ("AD", ["scalead", "physicaldamage"], ["attack damage"]),
    ("ATTACK_SPEED", ["scaleas", "attackspeed"], ["attack speed"]),
    ("ON_HIT", [], ["on-hit", "on hit"]),
    ("CRIT", ["crit"], ["critical strike"]),
    ("HASTE", ["scaleabilityhaste"], ["ability haste"]),
    ("TANK", ["scalehealth", "scalearmor", "scalemr", "scaletenacity"], ["bonus health", "tenacity"]),
    ("HEAL", ["healing", "lifesteal"], ["omnivamp", "heal "]),
    ("SHIELD", ["shield"], []),
    ("MOVE", ["speed"], ["move speed", "movement speed"]),
    ("MELEE_ONLY", [], ["melee champions", "if you are melee", "melee only"]),
    ("RANGED_ONLY", [], ["ranged champions", "if you are ranged", "ranged only"]),
    ("SNOWBALL", [], ["per takedown", "per kill", "permanently", "stacks"]),
    ("RANDOM", [], ["random"]),
]


def tags_of(text):
    low = text.lower()
    marks = set(m.lower() for m in re.findall(r"<(\w+)", text))
    plain = re.sub(r"<[^>]*>", " ", low)
    out = []
    for name, marked, words in TAGS:
        if any(m in marks for m in marked) or any(w in plain for w in words):
            out.append(name)
    # A card that names both damage types is mixed: drop both.
    if "AP" in out and "AD" in out:
        out.remove("AP")
        out.remove("AD")
    return out


def main(argv):
    if len(argv) != 5:
        print(__doc__)
        return 2
    table = json.load(open(argv[1], encoding="utf8"))
    table = table.get("entries", table)
    arena = {a["apiName"].lower(): a for a in json.load(open(argv[2], encoding="utf8"))["augments"]}
    cherry = {c["augmentNameId"]: c for c in json.load(open(argv[3], encoding="utf8"))}
    lists = json.load(open(argv[4], encoding="utf8"))
    kiwi = next(x for x in lists if x["modeName"] == "KIWI")
    apis = [p.rsplit("/", 1)[1] for p in kiwi["augmentList"]]
    print("// Draft from tools/kiwi_tags.py. Review every line.")
    missing = []
    for api in sorted(apis):
        low = api.lower()
        texts = [
            v
            for k, v in table.items()
            if low in k.lower() and re.search(r"tooltip|desc|summary", k)
        ]
        a = arena.get(low) or arena.get(low.replace("aram_", ""))
        if a:
            texts.append(a.get("desc", "") + " " + a.get("tooltip", ""))
        tags = tags_of(" ".join(texts))
        if not tags:
            missing.append(api)
            continue
        name = cherry.get(api, {}).get("nameTRA", "")
        print(f'    ("{api}", {" | ".join(tags)}), // {name}')
    print(f"// No text or no tag for {len(missing)} of {len(apis)}: " + ", ".join(missing))
    return 0


sys.exit(main(sys.argv))
