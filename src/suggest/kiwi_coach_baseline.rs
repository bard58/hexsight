//! The baseline of the coach: the coach over every champion and every card of
//! the real data. It is ignored, and it skips when `HEXSIGHT_COACH_DATA` is not set. That folder
//! holds `cherry.json` (cherry-augments), `lists.json` (augment-lists) and `champs.json`
//! (champion-summary). Run it with `-- --ignored --nocapture` and read the printed table.

use super::*;
use crate::data;
use std::collections::HashMap;

const OFFERS: usize = 2000;
const SEED: u64 = 0x5eed_c0ac;

/// A small linear congruential generator, so the sample is the same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as usize
    }
}

fn read(dir: &str, name: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(std::path::Path::new(dir).join(name))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    serde_json::from_str(&text).unwrap()
}

fn real_data(dir: &str) -> StaticData {
    let champs = read(dir, "champs.json");
    let lists = read(dir, "lists.json");
    let cherry = read(dir, "cherry.json");
    let names = data::parse_kiwi_names(&lists);
    let mut sd = StaticData {
        champions: data::parse_champions(&champs),
        roles: data::parse_roles(&champs),
        augments: data::parse_augments(&cherry, &cherry, &names),
        ..Default::default()
    };
    sd.kiwi = sd.augments.keys().copied().collect();
    sd
}

/// The same champions under new ids and new aliases, so the table misses them and the coach
/// falls back to the roles.
fn without_table(sd: &StaticData) -> StaticData {
    let mut out = StaticData {
        augments: sd.augments.clone(),
        kiwi: sd.kiwi.clone(),
        ..Default::default()
    };
    for (id, c) in &sd.champions {
        let new = id + 900_000;
        let mut c = c.clone();
        c.id = new;
        c.alias = format!("Unknown{}", c.alias);
        out.champions.insert(new, c);
        if let Some(r) = sd.roles.get(id) {
            out.roles.insert(new, r.clone());
        }
    }
    out
}

type Grader<'a> = dyn Fn(&StaticData, i64, &[i64], u8) -> Coaching + 'a;

fn new_engine(sd: &StaticData, champion: i64, offers: &[i64], screen: u8) -> Coaching {
    coach(&CoachInput {
        offers,
        cards: offers.len(),
        sd,
        champion,
        ctx: None,
        items: &[],
        taken: &[],
        screen,
        allies: &[],
    })
}

/// The letter of a card offered alone.
fn alone(grade: &Grader, sd: &StaticData, champion: i64, card: i64) -> Option<Grade> {
    grade(sd, champion, &[card], 2).cards[0].grade
}

fn idx(g: Option<Grade>) -> usize {
    match g {
        Some(Grade::S) => 0,
        Some(Grade::A) => 1,
        Some(Grade::B) => 2,
        Some(Grade::C) => 3,
        None => 4,
    }
}

fn spread(counts: &[usize; 5]) -> String {
    let total: usize = counts.iter().sum::<usize>().max(1);
    let share = |n: usize| 100.0 * n as f64 / total as f64;
    format!(
        "S {:5.1}%  A {:5.1}%  B {:5.1}%  C {:5.1}%  none {:4.1}%",
        share(counts[0]),
        share(counts[1]),
        share(counts[2]),
        share(counts[3]),
        share(counts[4])
    )
}

fn report(name: &str, sd: &StaticData, grade: &Grader) {
    let mut champions: Vec<i64> = sd.champions.keys().copied().collect();
    champions.sort_unstable();
    let mut cards: Vec<i64> = sd.augments.keys().copied().collect();
    cards.sort_unstable();
    let alias = |id: i64| sd.champions[&id].alias.clone();
    let api = |id: i64| sd.augments[&id].api.clone();
    println!(
        "=== {name}: {} champions x {} cards",
        champions.len(),
        cards.len()
    );

    // Every champion with every card alone, on screen 2 (no timing bonus or cut).
    let mut all = [0usize; 5];
    let mut per_champ: Vec<(f64, f64, String)> = Vec::new();
    let mut per_card: HashMap<i64, [usize; 5]> = HashMap::new();
    for &ch in &champions {
        let mut mine = [0usize; 5];
        for &c in &cards {
            let g = alone(grade, sd, ch, c);
            mine[idx(g)] += 1;
            all[idx(g)] += 1;
            per_card.entry(c).or_default()[idx(g)] += 1;
        }
        let n = cards.len() as f64;
        per_champ.push((
            100.0 * mine[3] as f64 / n,
            100.0 * (mine[0] + mine[1]) as f64 / n,
            alias(ch),
        ));
    }
    println!("single cards:   {}", spread(&all));

    // A fixed sample of 3-card screens.
    let mut rng = Lcg(SEED);
    let mut offer_letters = [0usize; 5];
    let mut all_c = 0;
    let mut has_s = 0;
    let mut all_equal = 0;
    // ClearBest, CloseCall, AllWeak, None, KeepOne.
    let mut verdicts = [0usize; 5];
    for _ in 0..OFFERS {
        let ch = champions[rng.next(champions.len())];
        let mut offer: Vec<i64> = Vec::new();
        while offer.len() < 3 {
            let c = cards[rng.next(cards.len())];
            if !offer.contains(&c) {
                offer.push(c);
            }
        }
        let screen = rng.next(4) as u8 + 1;
        let coaching = grade(sd, ch, &offer, screen);
        let gs: Vec<Option<Grade>> = coaching.cards.iter().map(|c| c.grade).collect();
        if gs.iter().all(|g| *g == gs[0]) {
            all_equal += 1;
        }
        verdicts[match coaching.verdict {
            Some(Verdict::ClearBest(_)) => 0,
            Some(Verdict::CloseCall(..)) => 1,
            Some(Verdict::AllWeak) => 2,
            None => 3,
            Some(Verdict::KeepOne(_)) => 4,
        }] += 1;
        for g in &gs {
            offer_letters[idx(*g)] += 1;
        }
        if gs.iter().all(|g| *g == Some(Grade::C)) {
            all_c += 1;
        }
        if gs.contains(&Some(Grade::S)) {
            has_s += 1;
        }
    }
    println!("3-card screens: {}", spread(&offer_letters));
    println!(
        "all-C screens: {:.1}% of {OFFERS}, screens with an S: {:.1}%",
        100.0 * all_c as f64 / OFFERS as f64,
        100.0 * has_s as f64 / OFFERS as f64
    );
    let share = |n: usize| 100.0 * n as f64 / OFFERS as f64;
    println!(
        "screens with three equal letters: {:.1}% of {OFFERS}",
        share(all_equal)
    );
    println!(
        "verdicts: ClearBest {:.1}%  KeepOne {:.1}%  CloseCall {:.1}%  AllWeak {:.1}%  None {:.1}%",
        share(verdicts[0]),
        share(verdicts[4]),
        share(verdicts[1]),
        share(verdicts[2]),
        share(verdicts[3])
    );

    per_champ.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.2.cmp(&b.2)));
    println!("champions with the most C (C share, A+S share):");
    for (c, good, a) in per_champ.iter().take(12) {
        println!("  {a:<14} C {c:5.1}%  A+S {good:5.1}%");
    }
    per_champ.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.2.cmp(&b.2)));
    println!("champions with the fewest A or S:");
    for (c, good, a) in per_champ.iter().take(8) {
        println!("  {a:<14} A+S {good:5.1}%  C {c:5.1}%");
    }

    let n = champions.len() as f64;
    let mut always_c: Vec<(f64, String)> = Vec::new();
    let mut always_good: Vec<(f64, String)> = Vec::new();
    let mut always_s: Vec<(f64, String)> = Vec::new();
    for &c in &cards {
        let k = per_card[&c];
        let c_share = 100.0 * k[3] as f64 / n;
        let good = 100.0 * (k[0] + k[1]) as f64 / n;
        let s = 100.0 * k[0] as f64 / n;
        if c_share >= 90.0 {
            always_c.push((c_share, api(c)));
        }
        if good >= 90.0 {
            always_good.push((good, api(c)));
        }
        if s >= 50.0 {
            always_s.push((s, api(c)));
        }
    }
    for (title, list) in [
        (
            "cards that are C for 90% or more of the champions",
            &mut always_c,
        ),
        ("cards that are A or S for 90% or more", &mut always_good),
        ("cards that are S (alone) for 50% or more", &mut always_s),
    ] {
        list.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        println!("{title}: {}", list.len());
        let line: Vec<String> = list.iter().map(|(p, a)| format!("{a} {p:.0}%")).collect();
        for chunk in line.chunks(6) {
            println!("  {}", chunk.join(", "));
        }
    }
    // The letters of a few champions, to read by eye.
    for name in ["Jinx", "Ezreal", "Malphite", "Soraka"] {
        let Some(&ch) = champions
            .iter()
            .find(|&&c| sd.champions[&c].alias.ends_with(name))
        else {
            continue;
        };
        for (title, want) in [("S/A", [0, 1]), ("C", [3, 3])] {
            let mut list: Vec<String> = cards
                .iter()
                .filter(|&&c| want.contains(&idx(alone(grade, sd, ch, c))))
                .map(|&c| api(c))
                .collect();
            list.sort();
            println!("{name} {title} ({}): {}", list.len(), list.join(" "));
        }
    }
    println!();
}

#[test]
#[ignore = "needs HEXSIGHT_COACH_DATA, a folder with the real data files"]
fn baseline_of_the_coach() {
    let Ok(dir) = std::env::var("HEXSIGHT_COACH_DATA") else {
        println!("HEXSIGHT_COACH_DATA is not set: skipped");
        return;
    };
    let sd = real_data(&dir);
    assert!(sd.augments.len() >= 240, "{} cards", sd.augments.len());
    let missing: Vec<&str> = sd
        .augments
        .values()
        .map(|a| a.api.as_str())
        .filter(|a| cards::card(a).is_none())
        .collect();
    println!("cards without a row: {missing:?}");
    let no_row: Vec<&str> = sd
        .champions
        .values()
        .filter(|c| champs::by_alias(&c.alias).is_none())
        .map(|c| c.alias.as_str())
        .collect();
    println!("champions without a row: {no_row:?}");
    println!();
    report("NEW coach (kiwi_coach)", &sd, &new_engine);
    report(
        "NEW coach, role fallback only",
        &without_table(&sd),
        &new_engine,
    );
}

/// The coach over the screens of the judge test. `HEXSIGHT_COACH_SCREENS` is the path of
/// `screens.json`: `[{n, champion, cards: [api, api, api], screen}]`. The test writes
/// `engine.json` in the same folder: `[{n, cards: [{api, grade, points, reasons}], verdict}]`.
/// Set `HEXSIGHT_COACH_OUT` to write the output to a different path.
#[test]
#[ignore = "needs HEXSIGHT_COACH_DATA and HEXSIGHT_COACH_SCREENS"]
fn judge_screens() {
    let (Ok(dir), Ok(path)) = (
        std::env::var("HEXSIGHT_COACH_DATA"),
        std::env::var("HEXSIGHT_COACH_SCREENS"),
    ) else {
        println!("HEXSIGHT_COACH_DATA or HEXSIGHT_COACH_SCREENS is not set: skipped");
        return;
    };
    let sd = real_data(&dir);
    let path = std::path::Path::new(&path);
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let screens: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    let champion_id = |alias: &str| -> i64 {
        sd.champions
            .values()
            .find(|c| c.alias == alias)
            .unwrap_or_else(|| panic!("no champion {alias}"))
            .id
    };
    let card_id = |api: &str| -> i64 {
        *sd.augments
            .iter()
            .find(|(_, a)| a.api == api)
            .unwrap_or_else(|| panic!("no card {api}"))
            .0
    };
    let ctx = GameContext::default();
    let mut rows = Vec::new();
    for s in &screens {
        let champion = champion_id(s["champion"].as_str().unwrap());
        let offers: Vec<i64> = s["cards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| card_id(a.as_str().unwrap()))
            .collect();
        let screen = s["screen"].as_u64().unwrap() as u8;
        let coaching = coach(&CoachInput {
            offers: &offers,
            cards: offers.len(),
            sd: &sd,
            champion,
            ctx: Some(&ctx),
            items: &[],
            taken: &[],
            screen,
            allies: &[],
        });
        let cards: Vec<serde_json::Value> = coaching
            .cards
            .iter()
            .map(|c| {
                serde_json::json!({
                    "api": sd.augments[&c.id].api,
                    "grade": c.grade.map(|g| format!("{g:?}")),
                    "points": c.score,
                    "reasons": c.reasons.iter().map(|r| format!("{r:?}")).collect::<Vec<_>>(),
                })
            })
            .collect();
        rows.push(serde_json::json!({
            "n": s["n"],
            "cards": cards,
            "verdict": coaching.verdict.map(|v| format!("{v:?}")),
        }));
    }
    let out = std::env::var_os("HEXSIGHT_COACH_OUT").map_or_else(
        || path.with_file_name("engine.json"),
        std::path::PathBuf::from,
    );
    std::fs::write(&out, serde_json::to_string_pretty(&rows).unwrap()).unwrap();
    println!("{} screens written to {}", rows.len(), out.display());
    assert_eq!(rows.len(), screens.len());
}
