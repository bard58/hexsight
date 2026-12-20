#!/usr/bin/env python3
"""Dev tool: makes the fit table (champion by card) of the Mayhem coach.

Inputs:
  ../coach-data/fit/final/<alias>.json   one file for each champion (the reviewed letters),
                                         each {"alias": ..., "cards": {api: {"g": letter, "r": code}}}
  tools/coach/card_facts.json            the card list (the apis must match)
  tools/coach/champ_traits.json          the champion list (the aliases must match)

  TEXTS/cards.json, TEXTS/champions.json the game texts that the letters were read from
                                         (default TEXTS: ../coach-data). The tool keeps a hash of
                                         the text of each card and each champion in fit.json.
  tools/coach/fit_overrides.json         corrections from real games, applied on top of the table

Outputs:
  tools/coach/fit.json                   compact copy of the table (without the overrides)
  src/suggest/kiwi_fit.rs                the table as Rust (with the overrides)

Usage:
  py -3 tools/coach_fit.py [--src DIR] [--texts DIR]
                                         read the letters and the texts and write both files
  py -3 tools/coach_fit.py --json        make the Rust file from fit.json and the overrides only
  py -3 tools/coach_fit.py --stale [--texts DIR]
                                         compare the hashes in fit.json with fresh texts, list the
                                         cards (columns) and champions (rows) to read again, and
                                         exit with 1 when there are any. It writes nothing.

Run `cargo fmt` after the tool: the tables skip it, the rest of the file does not.
The tool runs offline. It stops on an unknown api, an unknown alias, a bad letter or a bad
override. A reason code that it does not know becomes "general", and the tool prints how many did.
No rate of any kind goes into the table.

The text of a card is its api, name and rarity, and its texts without tags (kiwi texts first,
cherry texts last, repeats left out). The text of a champion is its name, roles, tactical and
playstyle values, passive and spells. They are the texts of coach-data/fit/cards.md and
coach-data/fit/champ/<alias>.md that the readers used.

An override is {"champion": alias, "card": api, "letter": "S"|"A"|"B"|"C",
"reason": code (optional, the table reason stays when it is missing), "note": why (required)}.
"""
import hashlib
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
DATA = os.path.join(HERE, "coach")
OUT = os.path.join(ROOT, "src", "suggest", "kiwi_fit.rs")
FIT_JSON = os.path.join(DATA, "fit.json")
OVERRIDES = os.path.join(DATA, "fit_overrides.json")
DEFAULT_SRC = os.path.join(os.path.dirname(ROOT), "coach-data", "fit", "final")
DEFAULT_TEXTS = os.path.join(os.path.dirname(ROOT), "coach-data")
OVERRIDE_KEYS = {"champion", "card", "letter", "reason", "note"}

TRAITS = [
    "autos", "spells", "on_hit", "crit", "haste", "tank", "self_heal", "ally_aid", "dash",
    "hard_cc", "dot", "poke", "ult", "stacker", "mana", "melee", "ranged", "burst", "terrain",
    "channel", "spin", "slow", "summons", "area",
]
REASONS = (
    [f"uses:{t}" for t in TRAITS]
    + [f"lacks:{t}" for t in TRAITS]
    + ["dmg:ap", "dmg:ad", "wrongdmg:ap", "wrongdmg:ad", "wrongreach:melee",
       "wrongreach:ranged", "cond", "strong", "general", "random", "econ"]
)
LETTERS = "SABC"
BASE = 48  # the reason index plus this is the second byte of a pair


def fail(msg):
    sys.exit("coach_fit: " + msg)


def pascal(word):
    return "".join(p.capitalize() for p in word.split("_"))


def rust_reason(code):
    kind, _, arg = code.partition(":")
    if kind in ("uses", "lacks"):
        return f"FitWhy::{kind.capitalize()}(Trait::{pascal(arg)})"
    if kind in ("dmg", "wrongdmg"):
        name = "Dmg" if kind == "dmg" else "WrongDmg"
        return f"FitWhy::{name}(Dmg::{arg.capitalize()})"
    if kind == "wrongreach":
        return f"FitWhy::WrongReach(Reach::{arg.capitalize()})"
    return "FitWhy::" + pascal(code)


def load_json(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


TAG = re.compile(r"<[^>]+>")


def clean(s):
    return re.sub(r"\s+", " ", TAG.sub("", str(s))).strip()


def text_order(key):
    return 0 if key.startswith("kiwi_") else (2 if key.startswith("cherry_") else 1)


def card_text(c):
    """The text of a card, as coach-data/fit/cards.md holds it."""
    lines = [f"### {c['api']} | {c.get('name') or '(no name in the data)'} | {c.get('rarity')}"]
    seen = set()
    texts = c.get("texts") or {}
    for k in sorted(texts, key=text_order):
        t = clean(texts[k])
        if not t or t in seen:
            continue
        # A cherry text that repeats a part of an earlier text adds nothing.
        if text_order(k) == 2 and any(t in s or s in t for s in seen):
            continue
        seen.add(t)
        lines.append(t)
    return "\n".join(lines)


def champ_text(h):
    """The text of a champion, as coach-data/fit/champ/<alias>.md holds it."""
    t = h.get("tactical") or {}
    p = h.get("playstyle") or {}
    pa = h.get("passive") or {}
    lines = [
        f"# {h['name']} ({h['alias']})",
        f"Roles: {', '.join(h.get('roles') or [])}",
        f"Damage type: {t.get('damageType')}; attack type: {t.get('attackType')}; "
        f"style {t.get('style')}, difficulty {t.get('difficulty')}",
        "Playstyle: " + ", ".join(f"{k} {v}" for k, v in p.items()),
        "",
        f"Passive - {pa.get('name')}: {clean(pa.get('desc', ''))}",
    ]
    for s in h.get("spells") or []:
        r = s.get("range")
        head = f"{s['key'].upper()} - {s.get('name')}"
        if isinstance(r, (int, float)):
            head += f" (range {r:g})"
        lines.append(f"{head}: {clean(s.get('desc', ''))}")
    return "\n".join(lines) + "\n"


def text_hash(text):
    text = text.replace("\r\n", "\n").strip()
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:16]


def read_texts(texts):
    """The hash of the text of each card (by api) and each champion (by alias)."""
    paths = [os.path.join(texts, n) for n in ("cards.json", "champions.json")]
    for p in paths:
        if not os.path.isfile(p):
            fail(f"no text file {p}")
    cards = {c["api"]: text_hash(card_text(c)) for c in load_json(paths[0])}
    champs = {h["alias"]: text_hash(champ_text(h)) for h in load_json(paths[1])}
    return {"cards": dict(sorted(cards.items())), "champs": dict(sorted(champs.items()))}


def stale(t, fresh):
    """Print the cards and champions whose text changed, came or went. Return their count."""
    old = t.get("texts")
    if not old:
        fail("fit.json has no text hashes: run the tool without --json first")
    n = 0
    for kind, what in (("cards", "card (column)"), ("champs", "champion (row)")):
        a, b = old[kind], fresh[kind]
        changed = sorted(k for k in a if k in b and a[k] != b[k])
        new = sorted(k for k in b if k not in a)
        gone = sorted(k for k in a if k not in b)
        for label, keys in (("changed", changed), ("new", new), ("gone", gone)):
            for k in keys:
                print(f"{label} {what}: {k}")
        n += len(changed) + len(new) + len(gone)
    print(f"coach_fit: {n} stale" if n else "coach_fit: nothing stale")
    return n


def read_overrides(t, path=OVERRIDES):
    """The checked overrides: a list of (alias, api, letter, reason or None)."""
    if not os.path.isfile(path):
        return []
    d = load_json(path)
    if not isinstance(d, dict) or set(d) != {"overrides"} or not isinstance(d["overrides"], list):
        fail('fit_overrides.json must be {"overrides": [...]}')
    apis, champs = set(t["apis"]), t["champs"]
    seen = set()
    out = []
    for i, o in enumerate(d["overrides"]):
        where = f"override {i + 1}"
        if not isinstance(o, dict):
            fail(f"{where}: not an object")
        extra = set(o) - OVERRIDE_KEYS
        if extra:
            fail(f"{where}: unknown keys {sorted(extra)}")
        alias, api, g = o.get("champion"), o.get("card"), o.get("letter")
        r, note = o.get("reason"), o.get("note")
        if alias not in champs:
            fail(f"{where}: unknown champion {alias!r}")
        if api not in apis:
            fail(f"{where}: unknown card {api!r}")
        if not isinstance(g, str) or g not in LETTERS or len(g) != 1:
            fail(f"{where}: bad letter {g!r}")
        if r is not None and r not in REASONS:
            fail(f"{where}: unknown reason {r!r}")
        if not isinstance(note, str) or not note.strip():
            fail(f"{where}: a note is required")
        if (alias, api) in seen:
            fail(f"{where}: {alias} {api} appears twice")
        seen.add((alias, api))
        out.append((alias, api, g, r))
    return out


def apply_overrides(t, overrides):
    """A copy of the table with the overrides on top."""
    champs = dict(t["champs"])
    for alias, api, g, r in overrides:
        i = t["apis"].index(api)
        row = champs[alias]
        why = chr(BASE + REASONS.index(r)) if r is not None else row[2 * i + 1]
        champs[alias] = row[: 2 * i] + g + why + row[2 * i + 2:]
    return {**t, "champs": champs}


def read_sources(src):
    apis = sorted(r["api"] for r in load_json(os.path.join(DATA, "card_facts.json")))
    aliases = sorted(r["alias"] for r in load_json(os.path.join(DATA, "champ_traits.json")))
    known_api, known_alias = set(apis), set(aliases)
    unknown = {}
    champs = {}
    for name in sorted(os.listdir(src)):
        if not name.endswith(".json"):
            continue
        d = load_json(os.path.join(src, name))
        alias = d["alias"]
        if alias not in known_alias:
            fail(f"{name}: unknown alias {alias}")
        if alias in champs:
            fail(f"{name}: alias {alias} appears twice")
        cards = d["cards"]
        for api in cards:
            if api not in known_api:
                fail(f"{alias}: unknown api {api}")
        for api in apis:
            if api not in cards:
                fail(f"{alias}: no row for {api}")
        row = []
        for api in apis:
            g, r = cards[api]["g"], cards[api]["r"]
            if g not in LETTERS:
                fail(f"{alias} {api}: bad letter {g!r}")
            if r not in REASONS:
                unknown[r] = unknown.get(r, 0) + 1
                r = "general"
            row.append(g + chr(BASE + REASONS.index(r)))
        champs[alias] = "".join(row)
    for alias in aliases:
        if alias not in champs:
            fail(f"no table file for {alias}")
    n = sum(unknown.values())
    print(f"coach_fit: {n} unknown reason codes became general {unknown if n else ''}".rstrip())
    return {"apis": apis, "reasons": REASONS, "champs": champs}


def write_json(t):
    lines = ["{", ' "apis": ' + json.dumps(t["apis"], separators=(",", ":")) + ",",
             ' "reasons": ' + json.dumps(t["reasons"], separators=(",", ":")) + ",",
             ' "champs": {']
    items = [f'  {json.dumps(a)}: {json.dumps(r)}' for a, r in sorted(t["champs"].items())]
    lines.append(",\n".join(items))
    lines += [" },", ' "texts": {']
    for kind in ("cards", "champs"):
        lines.append(f'  {json.dumps(kind)}: {{')
        items = [f'   {json.dumps(k)}: {json.dumps(v)}' for k, v in sorted(t["texts"][kind].items())]
        lines.append(",\n".join(items))
        lines.append("  }," if kind == "cards" else "  }")
    lines += [" }", "}", ""]
    with open(FIT_JSON, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines))
    print("wrote", os.path.relpath(FIT_JSON, ROOT))


def lit(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def rust(t):
    if t["reasons"] != REASONS:
        fail("fit.json has other reasons than this tool")
    reasons = ",\n".join("    " + rust_reason(r) for r in REASONS)
    apis = ",\n".join("    " + lit(a) for a in t["apis"])
    rows = ",\n".join(f"    ({lit(a)}, {lit(r)})" for a, r in sorted(t["champs"].items()))
    return f'''//! Hexsight's own fit letters of every champion and card.
//!
//! Generated by `tools/coach_fit.py` from `tools/coach/fit.json`. Do not edit this file by hand:
//! change the JSON and run the tool again. The letters come from the game texts of the champions
//! and the cards. No rate of any kind is here.
//!
//! A row holds 2 bytes for each card, in the order of `APIS`: the letter (S, A, B or C) and the
//! reason (`REASONS` index plus `{BASE}`).

use super::kiwi_coach::{{Grade, Trait}};
use super::kiwi_profile::{{Dmg, Reach}};

/// The reason that the table gives for a letter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitWhy {{
    /// The card uses a trait of the champion.
    Uses(Trait),
    /// The card needs a trait that the champion lacks.
    Lacks(Trait),
    /// The card serves the damage type of the champion.
    Dmg(Dmg),
    /// The card serves only the other damage type. It carries the type of the card.
    WrongDmg(Dmg),
    /// The card works only at this range, and the champion has the other one.
    WrongReach(Reach),
    /// The condition of the card is hard to meet.
    Cond,
    /// A large effect that works for almost anyone.
    Strong,
    /// Useful for any champion.
    General,
    /// A random reward.
    Random,
    /// Gold and item value.
    Econ,
}}

#[rustfmt::skip]
const REASONS: [FitWhy; {len(REASONS)}] = [
{reasons},
];

/// The card list of the table, sorted. It is the list of `kiwi_cards`.
#[rustfmt::skip]
pub const APIS: &[&str] = &[
{apis},
];

/// The rows, sorted by alias.
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
{rows},
];

/// The letter and the reason of a card for a champion. The alias can be in any case. `None` when
/// the table has no row for the champion or the card.
pub fn fit(alias: &str, api: &str) -> Option<(Grade, FitWhy)> {{
    let row = ROWS
        .iter()
        .find(|(a, _)| a.eq_ignore_ascii_case(alias))?
        .1
        .as_bytes();
    let i = APIS.binary_search(&api).ok()?;
    let grade = match *row.get(2 * i)? {{
        b'S' => Grade::S,
        b'A' => Grade::A,
        b'B' => Grade::B,
        b'C' => Grade::C,
        _ => return None,
    }};
    let why = *REASONS.get(usize::from(row.get(2 * i + 1)?.checked_sub({BASE})?))?;
    Some((grade, why))
}}

#[cfg(test)]
mod tests {{
    use super::*;
    use crate::suggest::{{kiwi_cards, kiwi_champs}};

    const JSON: &str = include_str!("../../tools/coach/fit.json");
    const OVERRIDES: &str = include_str!("../../tools/coach/fit_overrides.json");

    /// The overrides as (alias, api, letter, reason code or none), after the checks of the tool.
    fn overrides() -> Vec<(String, String, char, Option<String>)> {{
        let j: serde_json::Value = serde_json::from_str(OVERRIDES).unwrap();
        let obj = j.as_object().expect("an object");
        assert_eq!(obj.len(), 1, "only the key overrides");
        let list = obj["overrides"].as_array().expect("a list");
        let codes: Vec<String> = REASONS.iter().map(|&w| code(w)).collect();
        let mut out: Vec<(String, String, char, Option<String>)> = Vec::new();
        for o in list {{
            let o = o.as_object().expect("an override is an object");
            for k in o.keys() {{
                assert!(
                    ["champion", "card", "letter", "reason", "note"].contains(&k.as_str()),
                    "unknown key {{k}}"
                );
            }}
            let alias = o["champion"].as_str().unwrap().to_string();
            let api = o["card"].as_str().unwrap().to_string();
            assert!(ROWS.iter().any(|(a, _)| *a == alias), "unknown champion {{alias}}");
            assert!(APIS.contains(&api.as_str()), "unknown card {{api}}");
            let letter = o["letter"].as_str().unwrap();
            assert!(["S", "A", "B", "C"].contains(&letter), "bad letter {{letter}}");
            let reason = o.get("reason").map(|r| r.as_str().unwrap().to_string());
            if let Some(r) = &reason {{
                assert!(codes.contains(r), "unknown reason {{r}}");
            }}
            assert!(!o["note"].as_str().unwrap().trim().is_empty(), "no note");
            assert!(
                !out.iter().any(|(a, c, ..)| *a == alias && *c == api),
                "{{alias}} {{api}} twice"
            );
            out.push((alias, api, letter.chars().next().unwrap(), reason));
        }}
        out
    }}

    /// The code of a reason, as `fit.json` writes it.
    fn code(w: FitWhy) -> String {{
        let name = |s: String| s.to_lowercase();
        let tr = |t: Trait| {{
            let s = format!("{{t:?}}");
            let mut out = String::new();
            for (i, c) in s.chars().enumerate() {{
                if c.is_uppercase() && i > 0 {{
                    out.push('_');
                }}
                out.push(c.to_ascii_lowercase());
            }}
            out
        }};
        match w {{
            FitWhy::Uses(t) => format!("uses:{{}}", tr(t)),
            FitWhy::Lacks(t) => format!("lacks:{{}}", tr(t)),
            FitWhy::Dmg(d) => name(format!("dmg:{{d:?}}")),
            FitWhy::WrongDmg(d) => name(format!("wrongdmg:{{d:?}}")),
            FitWhy::WrongReach(r) => name(format!("wrongreach:{{r:?}}")),
            FitWhy::Cond => "cond".into(),
            FitWhy::Strong => "strong".into(),
            FitWhy::General => "general".into(),
            FitWhy::Random => "random".into(),
            FitWhy::Econ => "econ".into(),
        }}
    }}

    #[test]
    fn the_tables_are_sorted_and_the_rows_are_whole() {{
        for w in APIS.windows(2) {{
            assert!(w[0] < w[1], "{{}} and {{}}", w[0], w[1]);
        }}
        for w in ROWS.windows(2) {{
            assert!(w[0].0 < w[1].0, "{{}} and {{}}", w[0].0, w[1].0);
        }}
        for (alias, row) in ROWS {{
            assert_eq!(row.len(), 2 * APIS.len(), "{{alias}}");
            for api in APIS {{
                assert!(fit(alias, api).is_some(), "{{alias}} {{api}}");
            }}
        }}
    }}

    #[test]
    fn the_card_list_is_the_list_of_kiwi_cards() {{
        let cards: Vec<&str> = kiwi_cards::CARDS.iter().map(|c| c.api).collect();
        assert_eq!(cards, APIS);
    }}

    #[test]
    fn every_champion_of_kiwi_champs_has_a_row_and_no_other_does() {{
        for c in kiwi_champs::CHAMPS {{
            assert!(fit(c.alias, APIS[0]).is_some(), "{{}} has no row", c.alias);
        }}
        assert_eq!(ROWS.len(), kiwi_champs::CHAMPS.len());
    }}

    #[test]
    fn the_lookup_ignores_the_case_and_misses_unknown_names() {{
        assert_eq!(fit("ezreal", APIS[0]), fit("Ezreal", APIS[0]));
        assert_eq!(fit("EZREAL", APIS[0]), fit("Ezreal", APIS[0]));
        assert!(fit("Nobody", APIS[0]).is_none());
        assert!(fit("Ezreal", "NoSuchCard").is_none());
        assert!(fit("", "").is_none());
    }}

    #[test]
    fn the_generated_table_matches_fit_json() {{
        let j: serde_json::Value = serde_json::from_str(JSON).unwrap();
        let apis: Vec<&str> = j["apis"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(apis, APIS);
        let reasons: Vec<String> = j["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let ours: Vec<String> = REASONS.iter().map(|&w| code(w)).collect();
        assert_eq!(reasons, ours);
        let champs = j["champs"].as_object().unwrap();
        assert_eq!(champs.len(), ROWS.len());
        // The table is fit.json with the overrides on top.
        let overrides = overrides();
        for (alias, row) in ROWS {{
            let mut want: Vec<u8> = champs[*alias].as_str().unwrap().as_bytes().to_vec();
            for (a, api, letter, reason) in &overrides {{
                if a != alias {{
                    continue;
                }}
                let i = APIS.binary_search(&api.as_str()).unwrap();
                want[2 * i] = *letter as u8;
                if let Some(r) = reason {{
                    let k = reasons.iter().position(|c| c == r).unwrap();
                    want[2 * i + 1] = {BASE} + k as u8;
                }}
            }}
            assert_eq!(row.as_bytes(), want.as_slice(), "{{alias}}");
        }}
    }}

    #[test]
    fn every_override_shows_in_the_table() {{
        for (alias, api, letter, reason) in overrides() {{
            let (grade, why) = fit(&alias, &api).unwrap();
            assert_eq!(format!("{{grade:?}}"), letter.to_string(), "{{alias}} {{api}}");
            if let Some(r) = reason {{
                assert_eq!(code(why), r, "{{alias}} {{api}}");
            }}
        }}
    }}

    #[test]
    fn fit_json_has_a_text_hash_for_every_card_and_champion() {{
        let j: serde_json::Value = serde_json::from_str(JSON).unwrap();
        let cards: Vec<&str> = j["texts"]["cards"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(cards, APIS);
        let champs: Vec<&str> = j["texts"]["champs"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let rows: Vec<&str> = ROWS.iter().map(|(a, _)| *a).collect();
        assert_eq!(champs, rows);
        for h in j["texts"]["cards"]
            .as_object()
            .unwrap()
            .values()
            .chain(j["texts"]["champs"].as_object().unwrap().values())
        {{
            let h = h.as_str().unwrap();
            assert!(h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()), "{{h}}");
        }}
    }}
}}
'''


def parse_args(args):
    opts = {"mode": "read", "src": DEFAULT_SRC, "texts": DEFAULT_TEXTS}
    i = 0
    while i < len(args):
        a = args[i]
        if a in ("--json", "--stale"):
            opts["mode"] = a[2:]
            i += 1
        elif a in ("--src", "--texts") and i + 1 < len(args):
            opts[a[2:]] = args[i + 1]
            i += 2
        else:
            fail("unknown arguments: " + " ".join(args))
    if opts["mode"] == "json" and len(args) != 1:
        fail("--json takes no other argument")
    if opts["mode"] == "stale" and "--src" in args:
        fail("--stale takes no --src")
    return opts


def main():
    opts = parse_args(sys.argv[1:])
    if opts["mode"] == "stale":
        sys.exit(1 if stale(load_json(FIT_JSON), read_texts(opts["texts"])) else 0)
    if opts["mode"] == "json":
        t = load_json(FIT_JSON)
        if "texts" not in t:
            fail("fit.json has no text hashes: run the tool without --json first")
    else:
        if not os.path.isdir(opts["src"]):
            fail(f"no source folder {opts['src']}")
        t = read_sources(opts["src"])
        t["texts"] = read_texts(opts["texts"])
        for kind, keys in (("cards", t["apis"]), ("champs", t["champs"])):
            missing = sorted(set(keys) - set(t["texts"][kind]))
            if missing:
                fail(f"no text for {kind} {missing}")
            # Keep only the hashes of the table.
            t["texts"][kind] = {k: v for k, v in t["texts"][kind].items() if k in set(keys)}
        write_json(t)
    overrides = read_overrides(t)
    print(f"coach_fit: {len(overrides)} overrides")
    with open(OUT, "w", encoding="utf-8", newline="\n") as f:
        f.write(rust(apply_overrides(t, overrides)))
    print("wrote", os.path.relpath(OUT, ROOT))


if __name__ == "__main__":
    main()
