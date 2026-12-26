//! The coach of the Mayhem card screen: a letter (S, A, B or C) and short reasons for each
//! offered card, and a verdict for the whole screen.
//!
//! The inputs are the reviewed facts of each card (`kiwi_cards`), the reviewed traits of your
//! champion (`kiwi_champs`, or the roles when the table has no row), your items, the cards that
//! you took this game, the pick screen, your allies and, in a game, the enemy team. No rate of any
//! card, item or champion goes in. The weights are Hexsight's own judgement: the tests pin the
//! order of the cards, not the numbers.
//!
//! The module is pure. It reads and writes nothing.

use super::GameContext;
use super::kiwi_cards::{self as cards, CardDmg, CardFacts, need, scale};
use super::kiwi_champs::{self as champs, Traits};
use super::kiwi_fit::{self, FitWhy};
use super::kiwi_profile::{Dmg, Profile, Reach};
use crate::model::{StaticData, cat};

/// The letter of a card, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    S,
    A,
    B,
    C,
}

/// A trait of a champion that a reason names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trait {
    Autos,
    Spells,
    OnHit,
    Crit,
    Haste,
    Tank,
    SelfHeal,
    AllyAid,
    Dash,
    HardCc,
    Dot,
    Poke,
    Ult,
    Stacker,
    /// The champion uses a lot of mana. `Lacks(Mana)` means it uses none.
    Mana,
    /// The champion fights up close. `Lacks(Melee)` means it fights from range.
    Melee,
    /// The champion attacks from range.
    Ranged,
    Burst,
    /// The champion makes terrain (walls, pillars).
    Terrain,
    /// The champion channels or charges spells.
    Channel,
    /// The champion has spin abilities.
    Spin,
    /// The champion slows enemies.
    Slow,
    /// The champion has summoned units (pets, turrets, clones).
    Summons,
    /// The champion deals area damage.
    Area,
}

/// A stat that two cards share ("Pairs with your crit cards").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stat {
    Ap,
    Ad,
    AttackSpeed,
    OnHit,
    Crit,
    Haste,
    Health,
    SelfHeal,
    Shield,
    AllyAid,
    Pen,
}

/// Why a card got its letter. Each value carries only what its line of text needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The card grows with a trait of your champion ("Your spells proc this often").
    Uses(Trait),
    /// The card needs a trait that your champion lacks ("You rarely attack: little value").
    Lacks(Trait),
    /// The card serves the damage type of your champion (`Ap` or `Ad`).
    Damage(Dmg),
    /// The card serves only the other damage type. It carries the type of the card.
    WrongDamage(Dmg),
    /// Your items or cards decide the damage type, and the card fits it ("Your items lean AP").
    Build(Dmg),
    /// The card works only at this range, and your champion has the other one.
    WrongReach(Reach),
    /// A card that grows over time, on the first screen ("Early: time to grow it").
    Early,
    /// A card that grows over time, on a late screen ("Stacks slowly: late for it").
    Late,
    /// The card shares a stat with cards that you took ("Pairs with your crit cards").
    PairsWith(Stat),
    /// The card feeds a card that you took, or the other way round. It carries the id of that card.
    Feeds(i64),
    /// The enemy has this many tanks.
    VsTanks(u8),
    /// The enemy has this many healers.
    VsHealers(u8),
    /// This enemy champion is fed.
    VsFed(i64),
    /// The enemy damage is mostly this type.
    VsOneSided(Dmg),
    /// The enemy has this many poke champions.
    VsPoke(u8),
    /// Your team has this many carries to help.
    AidCarries(u8),
    /// Your team has no front line.
    NoFront,
    /// A random reward: a middling pick.
    Random,
    /// A large effect that works for almost anyone.
    Strong,
    /// Useful for any champion (gold, items or plain stats).
    General,
    /// The card gives gold and item value.
    Econ,
    /// The card has a condition that is hard to meet.
    Hard,
}

impl Why {
    /// What the reason says about the card: 1 for it, -1 against it, 0 neither.
    fn tone(self) -> i32 {
        match self {
            Why::Lacks(_) | Why::WrongDamage(_) | Why::WrongReach(_) | Why::Hard | Why::Late => -1,
            Why::General | Why::Random | Why::Econ => 0,
            Why::Uses(_)
            | Why::Damage(_)
            | Why::Build(_)
            | Why::Early
            | Why::PairsWith(_)
            | Why::Feeds(_)
            | Why::VsTanks(_)
            | Why::VsHealers(_)
            | Why::VsFed(_)
            | Why::VsOneSided(_)
            | Why::VsPoke(_)
            | Why::AidCarries(_)
            | Why::NoFront
            | Why::Strong => 1,
        }
    }

    /// The reason speaks against this letter: a bad one on an S or A, a good one on a C.
    fn contradicts(self, grade: Grade) -> bool {
        match grade {
            Grade::S | Grade::A => self.tone() < 0,
            Grade::B => false,
            Grade::C => self.tone() > 0,
        }
    }
}

/// The coach line of one card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardCoach {
    pub id: i64,
    /// `None` when the card has no row in the table.
    pub grade: Option<Grade>,
    /// At most `MAX_REASONS`. The first one never speaks against the letter, so the list can be empty.
    pub reasons: Vec<Why>,
    /// The points behind the letter. They order the cards. The screen never shows them.
    pub(crate) score: i32,
}

/// What the screen as a whole says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// One card is well ahead of the others.
    ClearBest(i64),
    /// Only this card is good (S or A), and every other card with a letter is weak (C): keep it,
    /// reroll the others. It says nothing about the odds of a reroll or if one is left.
    KeepOne(i64),
    /// The two best cards are close: the first one is a little ahead.
    CloseCall(i64, i64),
    /// Every card with a letter is a C: a reroll may be worth it.
    AllWeak,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coaching {
    /// In the order of the offers.
    pub cards: Vec<CardCoach>,
    /// `None` until every card of the screen is read and has a letter.
    pub verdict: Option<Verdict>,
}

/// What the coach needs to know. Empty slices are fine.
#[derive(Clone, Copy)]
pub struct CoachInput<'a> {
    /// The offered card ids (`StaticData::augments`).
    pub offers: &'a [i64],
    /// How many cards the screen has. With fewer offers, or with a card that has no row in the
    /// table, the best card may be the missing one: then no card is an S and there is no verdict.
    pub cards: usize,
    pub sd: &'a StaticData,
    /// Your champion id.
    pub champion: i64,
    /// The enemy team, in a game.
    pub ctx: Option<&'a GameContext>,
    /// The item ids that you own.
    pub items: &'a [i64],
    /// The card ids that you took this game.
    pub taken: &'a [i64],
    /// The pick screen, 1 to 4. 0 when it is not known.
    pub screen: u8,
    /// The champion ids of your allies, without you.
    pub allies: &'a [i64],
}

pub const MAX_REASONS: usize = 2;

// Letters. S needs the best score of the screen and the lead of a clear best.
const S_MIN: i32 = 12;
const A_MIN: i32 = 7;
const B_MIN: i32 = 2;
/// The best card is a clear best from this lead on. An S needs the same lead.
const CLEAR_LEAD: i32 = 4;
/// A reason needs this many points to show.
const REASON_MIN: i32 = 2;

// Base points.
const POWER: [i32; 3] = [0, 1, 3];
/// The most power points of a card when no fit point names a trait of your champion. Such a card
/// also stays below `A_MIN` before the timing, the cards you took and the teams: power and general
/// stats alone do not make an A.
const POWER_UNNAMED: i32 = 1;
const RANDOM: i32 = 5;

// Base points of a letter of the fit table. The thresholds below turn them back into the same
// letter when no context adds points.
const FIT_S: i32 = 14;
const FIT_A: i32 = 9;
const FIT_B: i32 = 4;
const FIT_C: i32 = -2;
const GENERAL_ONLY: i32 = 3;

// Fit of a scale with a trait of 0 to 3. A specific scale is worth little without the trait. A
// general scale helps anyone a little.
const SPECIFIC: [i32; 4] = [-3, 0, 3, 5];
const GENERAL: [i32; 4] = [2, 2, 3, 5];
const ECON: i32 = 3;
const MANA: [i32; 3] = [-4, 0, 3];

// Fit of a need with a trait of 0 to 3.
const NEED_AUTOS: [i32; 4] = [-9, -4, 2, 4];
const NEED_SPELLS: [i32; 4] = [-8, -2, 2, 4];
const NEED_ULT: [i32; 4] = [-6, -1, 2, 4];
const NEED_DASH: [i32; 4] = [-7, -1, 2, 4];
const NEED_HARD_CC: [i32; 4] = [-7, -1, 2, 3];
const NEED_DOT: [i32; 4] = [-6, -1, 2, 4];
const NEED_STACKS: [i32; 4] = [1, 2, 3, 5];
const NEED_FAR: [i32; 4] = [-2, 0, 2, 4];
const NEED_TERRAIN: [i32; 4] = [-7, -1, 2, 4];
const NEED_CHANNEL: [i32; 4] = [-7, -1, 2, 4];
const NEED_SPIN: [i32; 4] = [-7, -1, 2, 4];
const NEED_SLOW: [i32; 4] = [-7, -1, 2, 4];
const WRONG_REACH: i32 = -12;
const CLOSE_MELEE: i32 = 2;
const CLOSE_TANK: i32 = 3;
const CLOSE_RANGED: i32 = -2;
const CLOSE_POKE: i32 = -4;
/// FAR is often a soft scaling (more damage with distance), not a hard gate.
const FAR_MELEE: i32 = -2;
const DEATH: i32 = -2;
/// Summoner spells are a cost for most cards, not a fit.
const SUMMONER: i32 = -2;
const LOW_HEALTH_OK: i32 = 1;
const LOW_HEALTH_BAD: i32 = -1;

// Damage type.
const KIND_RIGHT: i32 = 5;
const KIND_WRONG: i32 = -10;
const KIND_MIXED: i32 = 2;
const STAT_RIGHT: i32 = 3;
const STAT_WRONG: i32 = -2;
/// Less than one matching stat: a card for both types fits a champion of one type only a little.
const STAT_BOTH: i32 = 2;

// Build direction: gold of damage items, and a taken AP or AD card counts as this much gold.
const BUILD_CARD_GOLD: f32 = 800.0;
const BUILD_MIN_GOLD: f32 = 800.0;
/// A champion with one damage type follows the items only from this gold on.
const BUILD_OVERRIDE_GOLD: f32 = 2500.0;

// Timing.
const STACKS_EARLY: i32 = 2;
const STACKS_LATE: [i32; 2] = [-3, -5];

// Cards already taken.
const PAIR: i32 = 2;
const PAIR_MAX: i32 = 5;
const FEED: i32 = 2;
const FEED_MAX: i32 = 4;

// Enemy team.
const TANKS_MIN: usize = 2;
const PER_TANK: i32 = 2;
const VS_TANKS_MAX: i32 = 6;
const PER_HEALER: i32 = 2;
const VS_HEALERS_MAX: i32 = 6;
/// Your team cuts healing already when this many players own an item for it.
const ANTI_HEAL_OWNED: u8 = 2;
const VS_FED: i32 = 3;
const VS_LEAN: i32 = 2;
/// The enemy damage leans one way when the share of ability power is at most this, or at least
/// 100 minus this.
const LEAN: u8 = 30;
const POKE_MIN: usize = 2;
const VS_POKE: i32 = 2;

// Own team.
const CARRIES_MIN: usize = 2;
const AID_CARRIES: i32 = 2;
const ALLIES_KNOWN: usize = 3;
const NO_FRONT: i32 = 3;

/// The scales that make two cards a pair, with the stat that the reason names.
const PAIRS: [(u32, Stat); 12] = [
    (scale::CRIT, Stat::Crit),
    (scale::ON_HIT, Stat::OnHit),
    (scale::ATTACK_SPEED, Stat::AttackSpeed),
    (scale::HASTE, Stat::Haste),
    (scale::ALLY_AID, Stat::AllyAid),
    (scale::HS_POWER, Stat::AllyAid),
    (scale::PEN, Stat::Pen),
    (scale::HEALTH, Stat::Health),
    (scale::SELF_HEAL, Stat::SelfHeal),
    (scale::SELF_SHIELD, Stat::Shield),
    (scale::AP, Stat::Ap),
    (scale::AD, Stat::Ad),
];

/// A need of one card and a scale of another card that feeds it.
const FEEDS: [(u32, u32); 6] = [
    (need::AUTOS, scale::ATTACK_SPEED),
    (need::SPELLS, scale::HASTE),
    (need::ULT, scale::HASTE),
    (need::HARD_CC, scale::CC),
    (need::CLOSE, scale::HEALTH),
    (need::FAR, scale::RANGE),
];

/// The score of a card, the base points and the reason of the fit table (when it has the pair),
/// and the other reasons with their points.
type Scored = (i32, Option<(i32, Why)>, Vec<(i32, Why)>);

/// Grades the offered cards. The card order of the result is the order of `offers`.
pub fn coach(input: &CoachInput) -> Coaching {
    coach_with(input, &|api| cards::card(api).copied(), &kiwi_fit::fit)
}

/// The lookup of the fit table: your champion (alias) and a card (api).
type FitOf<'a> = &'a dyn Fn(&str, &str) -> Option<(Grade, FitWhy)>;

/// `coach` with given lookups, so a test can use a card that the tables do not hold, or the
/// path of a pair that the fit table does not hold.
fn coach_with(
    input: &CoachInput,
    facts_of: &dyn Fn(&str) -> Option<CardFacts>,
    fit_of: FitOf,
) -> Coaching {
    let sd = input.sd;
    let facts = |id: i64| sd.augments.get(&id).and_then(|a| facts_of(&a.api));
    let taken: Vec<(i64, CardFacts)> = input
        .taken
        .iter()
        .filter_map(|&id| facts(id).map(|f| (id, f)))
        .collect();
    let me = Me::new(input, &taken);
    let team = Team::new(input);
    let foes = Foes::new(input);

    let scored: Vec<(i64, Option<Scored>)> = input
        .offers
        .iter()
        .map(|&id| {
            let fit = sd
                .augments
                .get(&id)
                .and_then(|a| fit_of(me.t.alias, &a.api));
            (
                id,
                facts(id).map(|f| score(&f, &me, &taken, input.screen, &team, &foes, fit)),
            )
        })
        .collect();

    let complete =
        input.offers.len() >= input.cards && scored.iter().all(|(_, score)| score.is_some());

    // The first card with the best score: ties keep the offer order.
    let mut order: Vec<usize> = (0..scored.len())
        .filter(|&i| scored[i].1.is_some())
        .collect();
    let points = |i: usize| scored[i].1.as_ref().map_or(i32::MIN, |s| s.0);
    order.sort_by_key(|&i| std::cmp::Reverse(points(i)));
    let top = order.first().copied();
    let lead = match (order.first(), order.get(1)) {
        (Some(&a), Some(&b)) => Some(points(a) - points(b)),
        _ => None,
    };

    let cards: Vec<CardCoach> = scored
        .iter()
        .enumerate()
        .map(|(i, (id, s))| {
            let Some((points, table, why)) = s else {
                return CardCoach {
                    id: *id,
                    grade: None,
                    reasons: Vec::new(),
                    score: 0,
                };
            };
            let grade = letter(*points, complete && Some(i) == top, lead);
            CardCoach {
                id: *id,
                grade: Some(grade),
                reasons: pick_reasons(*table, why, *points, grade),
                score: *points,
            }
        })
        .collect();
    let verdict = if complete {
        verdict(&cards, &order, lead)
    } else {
        None
    };
    Coaching { cards, verdict }
}

fn letter(points: i32, top: bool, lead: Option<i32>) -> Grade {
    if top && points >= S_MIN && lead.is_none_or(|l| l >= CLEAR_LEAD) {
        Grade::S
    } else if points >= A_MIN {
        Grade::A
    } else if points >= B_MIN {
        Grade::B
    } else {
        Grade::C
    }
}

fn verdict(cards: &[CardCoach], order: &[usize], lead: Option<i32>) -> Option<Verdict> {
    let &first = order.first()?;
    if order.iter().all(|&i| cards[i].grade == Some(Grade::C)) {
        return Some(Verdict::AllWeak);
    }
    // One good card and only weak cards beside it. The good card is first: an A has more points
    // than any C.
    let good = |i: usize| matches!(cards[i].grade, Some(Grade::S | Grade::A));
    if order.len() >= 2
        && good(first)
        && order[1..].iter().all(|&i| cards[i].grade == Some(Grade::C))
    {
        return Some(Verdict::KeepOne(cards[first].id));
    }
    match (order.get(1), lead) {
        (Some(&second), Some(l)) if l < CLEAR_LEAD => {
            Some(Verdict::CloseCall(cards[first].id, cards[second].id))
        }
        _ => Some(Verdict::ClearBest(cards[first].id)),
    }
}

/// Up to two reasons, merged by kind. The reason of the fit table (`table`, with its base points)
/// comes first. When the context moved the card to another letter than that of the table, the
/// strongest reason that moved it goes before. Else a good letter shows its good reasons first, a C
/// its bad ones first, and a B the strongest first. The screen shows only the first reason, so a
/// reason that speaks against the letter never comes first: the next one takes its place.
fn pick_reasons(
    table: Option<(i32, Why)>,
    why: &[(i32, Why)],
    points: i32,
    grade: Grade,
) -> Vec<Why> {
    let mut merged: Vec<(i32, Why)> = Vec::new();
    for &(p, w) in why {
        match merged.iter_mut().find(|(_, m)| *m == w) {
            Some(m) => m.0 += p,
            None => merged.push((p, w)),
        }
    }
    // The way the context moved the letter: 1 up, -1 down, 0 not at all. A table S that only lacks
    // the lead shows as A, and no context moved it.
    let way = table.map_or(0, |(base, _)| {
        let from = letter(base, true, None);
        match (points - base).signum() {
            1 if grade < from => 1,
            -1 if grade > from => -1,
            _ => 0,
        }
    });
    // The strongest reason of that way, also a weak one: many small ones can move a letter.
    let mover = merged
        .iter()
        .filter(|(p, _)| way != 0 && p.signum() == way)
        .min_by_key(|(p, _)| -p.abs())
        .map(|&(_, w)| w);
    merged.retain(|(p, w)| p.abs() >= REASON_MIN || matches!(w, Why::Random | Why::General));
    // A stable sort keeps the first reason of equal strength first.
    match grade {
        Grade::S | Grade::A => merged.sort_by_key(|&(p, _)| (p < 0, -p.abs())),
        Grade::C => merged.sort_by_key(|&(p, _)| (p > 0, -p.abs())),
        Grade::B => merged.sort_by_key(|&(p, _)| -p.abs()),
    }
    let mut out: Vec<Why> = Vec::new();
    for w in mover
        .into_iter()
        .chain(table.map(|(_, w)| w))
        .chain(merged.iter().map(|&(_, w)| w))
    {
        // Points can come without a reason, so the way counts here too.
        let against = w.contradicts(grade) || (way != 0 && w.tone() == -way);
        if !(out.is_empty() && against || out.contains(&w)) {
            out.push(w);
        }
    }
    out.truncate(MAX_REASONS);
    out
}

/// Your champion as the coach sees it.
struct Me {
    t: Traits,
    /// The damage type after the build direction.
    dmg: Dmg,
    /// True when the items or cards decided `dmg`.
    by_build: bool,
    /// The points that your crit items add to a crit card over the crit of your champion.
    crit_gain: i32,
}

impl Me {
    fn new(input: &CoachInput, taken: &[(i64, CardFacts)]) -> Me {
        let mut t = traits_of(input.sd, input.champion);
        let build = build_dmg(input.sd, input.items, taken);
        let (dmg, by_build) = match (t.dmg, build) {
            (Dmg::Mixed, Some((d, _))) => (d, true),
            (own, Some((d, gold))) if d != own && gold >= BUILD_OVERRIDE_GOLD => (d, true),
            (own, _) => (own, false),
        };
        // Critical strike items make crit cards a fit, also on a champion that rarely builds them.
        // Each finished one, up to two, raises the trait by one level. So one item adds 3 points at
        // most and two add 6: never more than one letter.
        let own_crit = t.crit;
        t.crit = own_crit.max(match owned_finished(input.sd, input.items, cat::CRIT) {
            0 => 0,
            1 => (own_crit + 1).min(2),
            _ => (own_crit + 2).min(3),
        });
        let crit_gain = SPECIFIC[usize::from(t.crit)] - SPECIFIC[usize::from(own_crit)];
        Me {
            t,
            dmg,
            by_build,
            crit_gain,
        }
    }
}

/// How many finished items (`FINISHED_GOLD` or more), boots aside, have this tag. A component such as
/// Cloak of Agility says little about the build.
fn owned_finished(sd: &StaticData, items: &[i64], bit: u16) -> usize {
    items
        .iter()
        .filter_map(|id| sd.item_info.get(id))
        .filter(|i| {
            i.total >= super::FINISHED_GOLD && i.cats & bit != 0 && i.cats & cat::BOOTS == 0
        })
        .count()
}

/// The damage type that your items and taken cards lean to, with the gold behind it. `None` when
/// they say little or lean both ways.
fn build_dmg(sd: &StaticData, items: &[i64], taken: &[(i64, CardFacts)]) -> Option<(Dmg, f32)> {
    let (mut ap, mut ad) = super::item_gold(sd, items);
    for (_, f) in taken {
        match f.dmg {
            CardDmg::Ap => ap += BUILD_CARD_GOLD,
            CardDmg::Ad => ad += BUILD_CARD_GOLD,
            CardDmg::Any => {}
        }
    }
    if ap + ad < BUILD_MIN_GOLD {
        return None;
    }
    if ap >= 2.0 * ad {
        Some((Dmg::Ap, ap))
    } else if ad >= 2.0 * ap {
        Some((Dmg::Ad, ad))
    } else {
        None
    }
}

/// The traits of a champion: the table row, or a guess from the roles when the table has none.
pub fn traits_of(sd: &StaticData, champion: i64) -> Traits {
    known_traits(sd, champion).unwrap_or_else(|| fallback(sd, champion))
}

/// The table row of a champion, by alias, then by id.
fn known_traits(sd: &StaticData, champion: i64) -> Option<Traits> {
    sd.champions
        .get(&champion)
        .and_then(|c| champs::by_alias(&c.alias))
        .or_else(|| champs::CHAMPS.iter().find(|c| c.id == champion))
        .copied()
}

/// The traits of a champion from its roles (`Profile`), for a champion without a row.
fn fallback(sd: &StaticData, champion: i64) -> Traits {
    let p = Profile::of(sd, champion, None);
    let mut t = Traits {
        alias: "",
        id: champion,
        dmg: p.dmg,
        reach: p.reach,
        autos: 1,
        spells: 2,
        on_hit: 0,
        crit: 0,
        haste: 1,
        tank: 0,
        self_heal: 0,
        ally_aid: 0,
        dash: 1,
        hard_cc: 1,
        dot: 0,
        poke: 0,
        ult: 2,
        stacker: 0,
        mana: 1,
        burst: 1,
        terrain: 0,
        channel: 0,
        spin: 0,
        // Most champions slow with some spell.
        slow: 1,
    };
    let roles: &[String] = sd.roles.get(&champion).map_or(&[], Vec::as_slice);
    for (i, role) in roles.iter().enumerate() {
        let first = i == 0;
        match role.as_str() {
            "mage" => {
                t.spells = 3;
                t.haste = t.haste.max(2);
                t.poke = t.poke.max(1);
                if first {
                    t.autos = 0;
                    t.mana = 2;
                }
            }
            "marksman" => {
                t.autos = t.autos.max(if first { 3 } else { 2 });
                t.crit = t.crit.max(if first { 3 } else { 1 });
                t.on_hit = t.on_hit.max(1);
                if first {
                    t.spells = 1;
                }
            }
            "fighter" => {
                t.autos = t.autos.max(2);
                t.tank = t.tank.max(1);
                t.self_heal = t.self_heal.max(1);
            }
            "tank" => {
                t.tank = t.tank.max(if first { 3 } else { 2 });
                t.hard_cc = t.hard_cc.max(2);
            }
            "support" => {
                t.ally_aid = t.ally_aid.max(2);
                t.hard_cc = t.hard_cc.max(1);
            }
            "assassin" => {
                t.burst = t.burst.max(if first { 3 } else { 2 });
                t.dash = t.dash.max(2);
            }
            _ => {}
        }
    }
    t
}

/// Your allies as the coach sees them.
struct Team {
    carries: u8,
    /// Enough allies are known and none stands in front.
    no_front: bool,
}

impl Team {
    fn new(input: &CoachInput) -> Team {
        let allies: Vec<Traits> = input
            .allies
            .iter()
            .filter(|&&id| id > 0 && id != input.champion)
            .map(|&id| traits_of(input.sd, id))
            .collect();
        let carries = allies
            .iter()
            .filter(|t| t.tank <= 1 && t.ally_aid <= 1)
            .count();
        Team {
            carries: carries.min(255) as u8,
            no_front: allies.len() >= ALLIES_KNOWN && allies.iter().all(|t| t.tank < 2),
        }
    }
}

/// The enemy team as the coach sees it.
#[derive(Default)]
struct Foes {
    tanks: usize,
    healers: usize,
    poke: usize,
    fed: Option<i64>,
    lean: Option<Dmg>,
    anti_heal: u8,
}

impl Foes {
    fn new(input: &CoachInput) -> Foes {
        let Some(c) = input.ctx else {
            return Foes::default();
        };
        let mut tanks: Vec<i64> = c.tanks.clone();
        let mut healers: Vec<i64> = c.healers.clone();
        let mut poke = 0;
        for f in c.foes.iter().filter(|f| f.champion > 0) {
            let Some(t) = known_traits(input.sd, f.champion) else {
                continue;
            };
            if t.tank >= 3 && !tanks.contains(&f.champion) {
                tanks.push(f.champion);
            }
            if t.self_heal >= 3 && !healers.contains(&f.champion) {
                healers.push(f.champion);
            }
            if t.poke >= 2 {
                poke += 1;
            }
        }
        let lean = c.ap_pct.and_then(|p| {
            if p <= LEAN {
                Some(Dmg::Ad)
            } else if p >= 100 - LEAN {
                Some(Dmg::Ap)
            } else {
                None
            }
        });
        Foes {
            tanks: tanks.len(),
            healers: healers.len(),
            poke,
            fed: c.fed.map(|f| f.champion),
            lean,
            anti_heal: c.anti_heal,
        }
    }
}

/// The score of one card and its reasons with their points.
fn score(
    f: &CardFacts,
    me: &Me,
    taken: &[(i64, CardFacts)],
    screen: u8,
    team: &Team,
    foes: &Foes,
    fit: Option<(Grade, FitWhy)>,
) -> Scored {
    if let Some((grade, why)) = fit {
        return score_fit(f, me, taken, screen, team, foes, grade, why);
    }
    let mut why: Vec<(i32, Why)> = Vec::new();
    if f.random {
        why.push((RANDOM, Why::Random));
        return (RANDOM, None, why);
    }
    let t = &me.t;
    // The fit of the card with the champion. Good points shrink after the second one, so a card
    // with many flags does not win on count alone. Bad points always count in full.
    let mut fit: Vec<(i32, Option<Why>)> = Vec::new();
    damage_fit(f, me, &mut fit);
    scale_fit(f, t, &mut fit);
    need_fit(f, t, &mut fit);
    if f.scales & !(scale::ECON | scale::AP | scale::AD) == 0 && f.needs == 0 && fit.is_empty() {
        fit.push((GENERAL_ONLY, Some(Why::General)));
    }
    let mut good: Vec<i32> = fit.iter().map(|(p, _)| *p).filter(|p| *p > 0).collect();
    good.sort_unstable_by(|a, b| b.cmp(a));
    let bad: i32 = fit.iter().map(|(p, _)| *p).filter(|p| *p < 0).sum();
    let quarters: i32 = good
        .iter()
        .enumerate()
        .map(|(i, p)| {
            p * match i {
                0 | 1 => 4,
                2 | 3 => 2,
                _ => 1,
            }
        })
        .sum();
    let mut total = (quarters + 2) / 4 + bad;
    // A fit point that names a trait of your champion: a trait that it has, or its damage type
    // for a card of one type only.
    let named = names_damage(f, me)
        || fit
            .iter()
            .any(|(p, w)| *p > 0 && matches!(w, Some(Why::Uses(_))));
    why.extend(fit.into_iter().filter_map(|(p, w)| w.map(|w| (p, w))));

    let mut power = POWER[usize::from(f.power.min(2))];
    if !named {
        power = power.min(POWER_UNNAMED);
    }
    total += power;
    if !named {
        total = total.min(A_MIN - 1);
    }
    if f.power >= 2 {
        why.push((power, Why::Strong));
    }

    let mut add = |p: i32, w: Why| {
        total += p;
        why.push((p, w));
    };
    timing(f, screen, &mut add);
    synergy(f, taken, &mut add);
    enemy(f, foes, &mut add);
    own_team(f, t, team, &mut add);
    (total, None, why)
}

/// The score of a card that the fit table has: the letter of the table sets the base points and
/// the first reason. The fit of the card with your champion (scales, needs, power) is not used
/// here, because the table already holds it. The context goes on top: your items, the timing,
/// the cards you took, the enemy team and your team.
#[allow(clippy::too_many_arguments)]
fn score_fit(
    f: &CardFacts,
    me: &Me,
    taken: &[(i64, CardFacts)],
    screen: u8,
    team: &Team,
    foes: &Foes,
    grade: Grade,
    lead: FitWhy,
) -> Scored {
    let mut base = match grade {
        Grade::S => FIT_S,
        Grade::A => FIT_A,
        Grade::B => FIT_B,
        Grade::C => FIT_C,
    };
    // The check of the table: a card whose gate your champion lacks gets no good letter, and the
    // missing gate is the reason that shows first.
    let gate = missing_gate(f, &me.t, lead);
    let lead = match gate {
        Some(tr) => {
            base = base.min(FIT_B);
            FitWhy::Lacks(tr)
        }
        None => lead,
    };
    let mut total = base;
    let mut why: Vec<(i32, Why)> = Vec::new();
    // The build direction: your items and cards lean to a damage type that your champion does
    // not have on its own.
    let mut build = 0;
    if me.by_build {
        let mut fit: Vec<(i32, Option<Why>)> = Vec::new();
        damage_fit(f, me, &mut fit);
        for (p, w) in fit {
            build += p;
            why.extend(w.map(|w| (p, w)));
        }
    }
    total += build;
    let mut add = |p: i32, w: Why| {
        total += p;
        why.push((p, w));
    };
    // Crit items make a crit card a fit, also on a champion that rarely builds them. The same items
    // can set the build direction, so only the points above those of the build count.
    let crit = me.crit_gain - build.max(0);
    if f.scales & scale::CRIT != 0 && crit > 0 {
        add(crit, Why::Uses(Trait::Crit));
    }
    timing(f, screen, &mut add);
    synergy(f, taken, &mut add);
    enemy(f, foes, &mut add);
    own_team(f, &me.t, team, &mut add);
    if gate.is_some() {
        total = total.min(A_MIN - 1);
    }
    (total, Some((base, lead.into())), why)
}

/// The needs that a card cannot work without, with the trait of the champion that meets each.
const GATES: [(u32, Trait); 5] = [
    (need::TERRAIN, Trait::Terrain),
    (need::CHANNEL, Trait::Channel),
    (need::SPIN, Trait::Spin),
    (need::SLOW, Trait::Slow),
    (need::HARD_CC, Trait::HardCc),
];

/// The first gate of the card that your champion lacks fully (trait 0). A table reason that names
/// the same trait wins: the reader saw that trait in the texts of the champion.
fn missing_gate(f: &CardFacts, t: &Traits, lead: FitWhy) -> Option<Trait> {
    let level = |tr: Trait| match tr {
        Trait::Terrain => t.terrain,
        Trait::Channel => t.channel,
        Trait::Spin => t.spin,
        Trait::Slow => t.slow,
        Trait::HardCc => t.hard_cc,
        _ => 1,
    };
    GATES
        .iter()
        .find(|&&(bit, tr)| f.needs & bit != 0 && level(tr) == 0 && lead != FitWhy::Uses(tr))
        .map(|&(_, tr)| tr)
}

impl From<FitWhy> for Why {
    fn from(w: FitWhy) -> Why {
        match w {
            FitWhy::Uses(t) => Why::Uses(t),
            FitWhy::Lacks(t) => Why::Lacks(t),
            FitWhy::Dmg(d) => Why::Damage(d),
            FitWhy::WrongDmg(d) => Why::WrongDamage(d),
            FitWhy::WrongReach(r) => Why::WrongReach(r),
            FitWhy::Cond => Why::Hard,
            FitWhy::Strong => Why::Strong,
            FitWhy::General => Why::General,
            FitWhy::Random => Why::Random,
            FitWhy::Econ => Why::Econ,
        }
    }
}

/// True when the card serves one damage type only, and it is the type of your champion.
fn names_damage(f: &CardFacts, me: &Me) -> bool {
    let card = match f.dmg {
        CardDmg::Ap => Some(Dmg::Ap),
        CardDmg::Ad => Some(Dmg::Ad),
        CardDmg::Any => match (f.scales & scale::AP != 0, f.scales & scale::AD != 0) {
            (true, false) => Some(Dmg::Ap),
            (false, true) => Some(Dmg::Ad),
            _ => None,
        },
    };
    card.is_some_and(|d| d == me.dmg)
}

fn damage_fit(f: &CardFacts, me: &Me, fit: &mut Vec<(i32, Option<Why>)>) {
    let right = |d: Dmg| {
        if me.by_build {
            Why::Build(d)
        } else {
            Why::Damage(d)
        }
    };
    let card = match f.dmg {
        CardDmg::Ap => Some(Dmg::Ap),
        CardDmg::Ad => Some(Dmg::Ad),
        CardDmg::Any => None,
    };
    if let Some(d) = card {
        match me.dmg {
            Dmg::Mixed => fit.push((KIND_MIXED, None)),
            own if own == d => fit.push((KIND_RIGHT, Some(right(d)))),
            _ => fit.push((KIND_WRONG, Some(Why::WrongDamage(d)))),
        }
        return;
    }
    let ap = f.scales & scale::AP != 0;
    let ad = f.scales & scale::AD != 0;
    let stat = match (ap, ad) {
        (true, true) => {
            // A champion with both damage types uses both stats.
            match me.dmg {
                Dmg::Mixed => fit.push((KIND_MIXED, None)),
                own => fit.push((STAT_BOTH, Some(right(own)))),
            }
            return;
        }
        (true, false) => Dmg::Ap,
        (false, true) => Dmg::Ad,
        (false, false) => return,
    };
    match me.dmg {
        Dmg::Mixed => fit.push((KIND_MIXED, None)),
        own if own == stat => fit.push((STAT_RIGHT, Some(right(stat)))),
        _ => fit.push((STAT_WRONG, Some(Why::WrongDamage(stat)))),
    }
}

/// The points of a table for a trait, and the reason: `Uses` for good points, `Lacks` for bad.
fn by_trait(table: &[i32], v: u8, tr: Trait) -> (i32, Option<Why>) {
    let p = table[usize::from(v).min(table.len() - 1)];
    // A reason names a trait only when the champion has it (2 or more) or lacks it (1 or less).
    let w = match p {
        p if p >= REASON_MIN && v >= 2 => Some(Why::Uses(tr)),
        p if p < 0 && v <= 1 => Some(Why::Lacks(tr)),
        _ => None,
    };
    (p, w)
}

/// A general scale: its points, and a reason only when the trait is strong.
fn general(v: u8, tr: Trait) -> (i32, Option<Why>) {
    let p = GENERAL[usize::from(v).min(3)];
    (p, (v >= 2).then_some(Why::Uses(tr)))
}

fn scale_fit(f: &CardFacts, t: &Traits, fit: &mut Vec<(i32, Option<Why>)>) {
    let s = f.scales;
    let has = |bit: u32| s & bit != 0;
    let ranged = t.reach == Reach::Ranged;
    if has(scale::ATTACK_SPEED) {
        fit.push(by_trait(&SPECIFIC, t.autos, Trait::Autos));
    }
    if has(scale::ON_HIT) {
        // Many basic attacks make on-hit effects pay off too.
        let from_autos = t.autos.saturating_sub(1);
        let (v, tr) = if from_autos > t.on_hit {
            (from_autos, Trait::Autos)
        } else {
            (t.on_hit, Trait::OnHit)
        };
        fit.push(by_trait(&SPECIFIC, v, tr));
    }
    if has(scale::CRIT) {
        // A card that lets spells or burns crit pays off for a caster too.
        let (mut v, mut tr) = (t.crit, Trait::Crit);
        if f.needs & need::SPELLS != 0 && t.spells.saturating_sub(1) > v {
            (v, tr) = (t.spells - 1, Trait::Spells);
        }
        if f.needs & need::DOT != 0 && t.dot > v {
            (v, tr) = (t.dot, Trait::Dot);
        }
        fit.push(by_trait(&SPECIFIC, v, tr));
    }
    if has(scale::HASTE) {
        fit.push(by_trait(&SPECIFIC, t.haste, Trait::Haste));
    }
    if has(scale::ALLY_AID) {
        fit.push(by_trait(&SPECIFIC, t.ally_aid, Trait::AllyAid));
    }
    if has(scale::HS_POWER) {
        // Heal and shield power: worth as much as the larger of your heals and your help for allies.
        let (v, tr) = if t.self_heal > t.ally_aid {
            (t.self_heal, Trait::SelfHeal)
        } else {
            (t.ally_aid, Trait::AllyAid)
        };
        fit.push(by_trait(&SPECIFIC, v, tr));
    }
    if has(scale::RANGE) {
        // Range helps a ranged champion that attacks or pokes, and a melee one a little.
        let (v, tr) = match ranged {
            true if t.poke > t.autos => (t.poke, Trait::Poke),
            true => (t.autos, Trait::Autos),
            false => (1, Trait::Ranged),
        };
        fit.push(by_trait(&SPECIFIC, v, tr));
    }
    if has(scale::MANA) {
        fit.push(by_trait(&MANA, t.mana, Trait::Mana));
    }
    if has(scale::HEALTH) {
        fit.push(general(t.tank, Trait::Tank));
    }
    if has(scale::SELF_SHIELD) {
        // A shield helps a tank, and a champion that heals itself keeps it up longer.
        let v = t.tank.max(t.self_heal.min(2));
        let tr = if t.tank >= v {
            Trait::Tank
        } else {
            Trait::SelfHeal
        };
        fit.push(general(v, tr));
    }
    if has(scale::SELF_HEAL) {
        fit.push(general(t.self_heal, Trait::SelfHeal));
    }
    if has(scale::MOVE) {
        // Speed helps a melee champion reach the fight, and a dasher even more.
        let melee = if t.reach == Reach::Melee { 2 } else { 1 };
        let (v, tr) = if t.dash >= melee {
            (t.dash, Trait::Dash)
        } else {
            (melee, Trait::Melee)
        };
        fit.push(general(v, tr));
    }
    if has(scale::PEN) {
        fit.push(general(t.burst.max(1), Trait::Burst));
    }
    if has(scale::CC) {
        fit.push(general(t.hard_cc, Trait::HardCc));
    }
    if has(scale::ANTI_HEAL) {
        fit.push((GENERAL[1], None));
    }
    if has(scale::ECON) {
        fit.push((ECON, Some(Why::General)));
    }
}

fn need_fit(f: &CardFacts, t: &Traits, fit: &mut Vec<(i32, Option<Why>)>) {
    let n = f.needs;
    let has = |bit: u32| n & bit != 0;
    let reach = t.reach;
    if has(need::AUTOS) {
        fit.push(by_trait(&NEED_AUTOS, t.autos, Trait::Autos));
    }
    if has(need::SPELLS) {
        fit.push(by_trait(&NEED_SPELLS, t.spells, Trait::Spells));
    }
    if has(need::ULT) {
        fit.push(by_trait(&NEED_ULT, t.ult, Trait::Ult));
    }
    if has(need::DASH) {
        fit.push(by_trait(&NEED_DASH, t.dash, Trait::Dash));
    }
    if has(need::HARD_CC) {
        fit.push(by_trait(&NEED_HARD_CC, t.hard_cc, Trait::HardCc));
    }
    if has(need::DOT) {
        fit.push(by_trait(&NEED_DOT, t.dot, Trait::Dot));
    }
    if has(need::STACKS) {
        fit.push(by_trait(&NEED_STACKS, t.stacker, Trait::Stacker));
    }
    if has(need::TERRAIN) {
        fit.push(by_trait(&NEED_TERRAIN, t.terrain, Trait::Terrain));
    }
    if has(need::CHANNEL) {
        fit.push(by_trait(&NEED_CHANNEL, t.channel, Trait::Channel));
    }
    if has(need::SPIN) {
        fit.push(by_trait(&NEED_SPIN, t.spin, Trait::Spin));
    }
    if has(need::SLOW) {
        fit.push(by_trait(&NEED_SLOW, t.slow, Trait::Slow));
    }
    if has(need::MELEE_ONLY) && reach == Reach::Ranged {
        fit.push((WRONG_REACH, Some(Why::WrongReach(Reach::Melee))));
    }
    if has(need::RANGED_ONLY) && reach == Reach::Melee {
        fit.push((WRONG_REACH, Some(Why::WrongReach(Reach::Ranged))));
    }
    if has(need::CLOSE) {
        match reach {
            Reach::Melee if t.tank >= 2 => fit.push((CLOSE_TANK, Some(Why::Uses(Trait::Tank)))),
            Reach::Melee => fit.push((CLOSE_MELEE, Some(Why::Uses(Trait::Melee)))),
            Reach::Ranged if t.poke >= 2 => fit.push((CLOSE_POKE, Some(Why::Lacks(Trait::Melee)))),
            Reach::Ranged => fit.push((CLOSE_RANGED, Some(Why::Lacks(Trait::Melee)))),
            Reach::Unknown => {}
        }
    }
    if has(need::FAR) {
        match reach {
            Reach::Melee => fit.push((FAR_MELEE, Some(Why::Lacks(Trait::Ranged)))),
            _ => fit.push(by_trait(&NEED_FAR, t.poke, Trait::Poke)),
        }
    }
    if has(need::SUMMONER) {
        // Every champion has summoner spells: a card that needs them costs a little.
        fit.push((SUMMONER, None));
    }
    if has(need::DEATH) && t.tank < 2 {
        fit.push((DEATH, None));
    }
    if has(need::LOW_HEALTH) {
        let ok = t.tank >= 2 || t.self_heal >= 2;
        fit.push((if ok { LOW_HEALTH_OK } else { LOW_HEALTH_BAD }, None));
    }
}

fn timing(f: &CardFacts, screen: u8, add: &mut dyn FnMut(i32, Why)) {
    let late = match screen {
        3 => Some(0),
        4 => Some(1),
        _ => None,
    };
    // Only a card that grows over time cares about the screen. A takedown trigger that does not
    // stack is worth the same late.
    if f.needs & need::STACKS != 0 {
        match (screen, late) {
            (1, _) => add(STACKS_EARLY, Why::Early),
            (_, Some(i)) => add(STACKS_LATE[i], Why::Late),
            _ => {}
        }
    }
}

fn synergy(f: &CardFacts, taken: &[(i64, CardFacts)], add: &mut dyn FnMut(i32, Why)) {
    // Shared stats: the stat that most taken cards share names the reason.
    let mut best: Option<(i32, Stat)> = None;
    let mut pair = 0;
    for &(bit, stat) in &PAIRS {
        if f.scales & bit == 0 {
            continue;
        }
        let n = taken.iter().filter(|(_, t)| t.scales & bit != 0).count() as i32;
        if n == 0 {
            continue;
        }
        pair += PAIR * n;
        if best.is_none_or(|(b, _)| n > b) {
            best = Some((n, stat));
        }
    }
    if let Some((_, stat)) = best {
        add(pair.min(PAIR_MAX), Why::PairsWith(stat));
    }
    // Feeds: a need of one card that a scale of the other serves.
    let mut feed = 0;
    let mut first: Option<i64> = None;
    for (id, t) in taken {
        let feeds = FEEDS.iter().any(|&(n, s)| {
            (t.needs & n != 0 && f.scales & s != 0) || (f.needs & n != 0 && t.scales & s != 0)
        });
        if feeds {
            feed += FEED;
            first.get_or_insert(*id);
        }
    }
    if let Some(id) = first {
        add(feed.min(FEED_MAX), Why::Feeds(id));
    }
}

fn enemy(f: &CardFacts, foes: &Foes, add: &mut dyn FnMut(i32, Why)) {
    let s = f.scales;
    let n = |v: usize| v.min(255) as u8;
    if s & scale::PEN != 0 && foes.tanks >= TANKS_MIN {
        let p = (PER_TANK * (foes.tanks as i32 - 1)).min(VS_TANKS_MAX);
        add(p, Why::VsTanks(n(foes.tanks)));
    }
    if s & scale::ANTI_HEAL != 0 && foes.healers >= 1 {
        let mut p = (PER_HEALER * (foes.healers as i32 + 1)).min(VS_HEALERS_MAX);
        if foes.anti_heal >= ANTI_HEAL_OWNED {
            p /= 2;
        }
        add(p, Why::VsHealers(n(foes.healers)));
    }
    if s & (scale::HEALTH | scale::SELF_SHIELD) != 0 {
        if let Some(champion) = foes.fed {
            add(VS_FED, Why::VsFed(champion));
        } else if let Some(d) = foes.lean {
            add(VS_LEAN, Why::VsOneSided(d));
        }
    }
    if s & (scale::MOVE | scale::SELF_HEAL) != 0 && foes.poke >= POKE_MIN {
        add(VS_POKE, Why::VsPoke(n(foes.poke)));
    }
}

fn own_team(f: &CardFacts, t: &Traits, team: &Team, add: &mut dyn FnMut(i32, Why)) {
    if f.scales & (scale::ALLY_AID | scale::HS_POWER) != 0
        && t.ally_aid >= 1
        && usize::from(team.carries) >= CARRIES_MIN
    {
        add(AID_CARRIES, Why::AidCarries(team.carries));
    }
    // A champion that stands in front itself fills the gap.
    if f.scales & scale::HEALTH != 0 && team.no_front && t.tank < 2 {
        add(NO_FRONT, Why::NoFront);
    }
}

#[cfg(test)]
#[path = "kiwi_coach_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "kiwi_coach_baseline.rs"]
mod baseline;
