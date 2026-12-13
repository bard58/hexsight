#!/usr/bin/env python3
"""Dev tool: makes the fit table (champion by card) of the Mayhem coach.

Inputs:
  ../coach-data/fit/final/<alias>.json   one file for each champion (the reviewed letters),
                                         each {"alias": ..., "cards": {api: {"g": letter, "r": code}}}
  tools/coach/card_facts.json            the card list (the apis must match)
  tools/coach/champ_traits.json          the champion list (the aliases must match)

Outputs:
  tools/coach/fit.json                   compact copy of the table
  src/suggest/kiwi_fit.rs                the table as Rust

Usage:
  py -3 tools/coach_fit.py [--src DIR]   read DIR (default ../coach-data/fit/final) and write both files
  py -3 tools/coach_fit.py --json        make the Rust file from tools/coach/fit.json only

Run `cargo fmt` after the tool: the tables skip it, the rest of the file does not.
The tool runs offline. It stops on an unknown api, an unknown alias or a bad letter. A reason
code that it does not know becomes "general", and the tool prints how many did.
No rate of any kind goes into the table.
"""
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
DATA = os.path.join(HERE, "coach")
OUT = os.path.join(ROOT, "src", "suggest", "kiwi_fit.rs")
FIT_JSON = os.path.join(DATA, "fit.json")
DEFAULT_SRC = os.path.join(os.path.dirname(ROOT), "coach-data", "fit", "final")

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
        for (alias, row) in ROWS {{
            assert_eq!(champs[*alias].as_str(), Some(*row), "{{alias}}");
        }}
    }}
}}
'''


def main():
    args = sys.argv[1:]
    if args == ["--json"]:
        t = load_json(FIT_JSON)
    elif not args or (len(args) == 2 and args[0] == "--src"):
        src = args[1] if args else DEFAULT_SRC
        if not os.path.isdir(src):
            fail(f"no source folder {src}")
        t = read_sources(src)
        write_json(t)
    else:
        fail("unknown arguments: " + " ".join(args))
    with open(OUT, "w", encoding="utf-8", newline="\n") as f:
        f.write(rust(t))
    print("wrote", os.path.relpath(OUT, ROOT))


if __name__ == "__main__":
    main()
