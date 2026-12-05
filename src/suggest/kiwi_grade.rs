//! The Hexsight letter of a Mayhem card: S, A, B or C, from Hexsight's own rules.
//!
//! The inputs are your champion (`Profile`), the kind of each card (rarity, kinds and the
//! tags of `kiwi_rules`) and, in a game, the enemy team (`GameContext`). No rate of any
//! card, item or champion goes in, and no letter comes from statistics. The weights are
//! first guesses: the tests pin the order of the cards, not the numbers.
//!
//! The module is pure. It reads and writes nothing.

use super::GameContext;
use super::kiwi_profile::{Dmg, Profile, Reach};
use super::kiwi_rules::{self as rules, AD, AP};
use crate::model::{Kinds, Rarity, StaticData};

/// The letter of a card, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    S,
    A,
    B,
    C,
}

/// Why a card got its letter. The window turns a reason into a line of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradeReason {
    FitAp,
    FitAd,
    WrongAp,
    WrongAd,
    MeleeOnly,
    RangedOnly,
    Front,
    Allies,
    VsFed,
    /// The enemy damage is mostly one type, and nobody is fed.
    VsLean,
    Any,
    Quest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardGrade {
    pub id: i64,
    /// `None` when Hexsight has no rule and no kind for the card.
    pub grade: Option<Grade>,
    /// At most `MAX_REASONS`, the strongest first.
    pub reasons: Vec<GradeReason>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GradeAdvice {
    pub cards: Vec<CardGrade>,
    /// Every card is a C: the screen says that a reroll may be worth it.
    pub reroll_hint: bool,
}

pub struct GradeInput<'a> {
    pub offers: &'a [i64],
    pub sd: &'a StaticData,
    pub profile: &'a Profile,
    pub ctx: Option<&'a GameContext>,
}

const MAX_REASONS: usize = 2;
const BASE_GOLD: i32 = 1;
const BASE_PRISMATIC: i32 = 2;
const DMG_RIGHT: i32 = 8;
const DMG_WRONG: i32 = -10;
const REACH_WRONG: i32 = -8;
const ROLE_FRONT: i32 = 5;
const ROLE_SUPPORT: i32 = 4;
const VS_FED: i32 = 3;
const VS_TANKS: i32 = 2;
const GENERAL: i32 = 2;
const QUEST: i32 = -1;
/// The best card is an S from this score on, and when it leads the next card by `S_LEAD`.
const S_MIN: i32 = 12;
const S_LEAD: i32 = 3;
const A_MIN: i32 = 8;
const B_MIN: i32 = 2;
/// The enemy damage leans one way when the share of ability power is at most this, or at least
/// 100 minus this.
const LEAN: u8 = 30;
/// The enemy has this many tanks or more.
const TANKS_MIN: usize = 2;

/// The reasons of a score with their points. `None` when Hexsight knows nothing of the card.
type Why = Option<Vec<(i32, GradeReason)>>;

/// The score of one card and the reasons behind it. `None` when Hexsight knows nothing of it.
fn score(
    sd: &StaticData,
    profile: &Profile,
    ctx: Option<&GameContext>,
    tags_of: &dyn Fn(&str) -> Option<u32>,
    id: i64,
) -> (i32, Why) {
    let Some(card) = sd.augments.get(&id) else {
        return (0, None);
    };
    let tags = tags_of(&card.api);
    let kinds: Kinds = card.kinds;
    let base = match card.rarity {
        Rarity::Gold => BASE_GOLD,
        Rarity::Prismatic => BASE_PRISMATIC,
        Rarity::Silver | Rarity::Unknown => 0,
    };
    if tags.is_none() && kinds == Kinds::default() {
        return (base, None);
    }
    let t = tags.unwrap_or(0);
    let mut sum = base;
    let mut why: Vec<(i32, GradeReason)> = Vec::new();
    let mut add = |points: i32, reason: Option<GradeReason>| {
        sum += points;
        if let Some(r) = reason {
            why.push((points, r));
        }
    };

    // Damage fit. A card with one type on a champion with the other is a bad pick.
    match (t & AP != 0, t & AD != 0, profile.dmg) {
        (true, false, Dmg::Ap) => add(DMG_RIGHT, Some(GradeReason::FitAp)),
        (false, true, Dmg::Ad) => add(DMG_RIGHT, Some(GradeReason::FitAd)),
        (true, false, Dmg::Ad) => add(DMG_WRONG, Some(GradeReason::WrongAp)),
        (false, true, Dmg::Ap) => add(DMG_WRONG, Some(GradeReason::WrongAd)),
        _ => {}
    }
    // Range fit.
    if t & rules::MELEE_ONLY != 0 && profile.reach == Reach::Ranged {
        add(REACH_WRONG, Some(GradeReason::MeleeOnly));
    }
    if t & rules::RANGED_ONLY != 0 && profile.reach == Reach::Melee {
        add(REACH_WRONG, Some(GradeReason::RangedOnly));
    }
    // Role fit.
    if profile.front && (t & rules::TANK != 0 || kinds.has(Kinds::RESILIENCE)) {
        add(ROLE_FRONT, Some(GradeReason::Front));
    }
    if profile.support && (kinds.has(Kinds::ALLY) || t & (rules::HEAL | rules::SHIELD) != 0) {
        add(ROLE_SUPPORT, Some(GradeReason::Allies));
    }
    // Enemy fit.
    if let Some(c) = ctx {
        let leaning = c.ap_pct.is_some_and(|p| p <= LEAN || p >= 100 - LEAN);
        if kinds.has(Kinds::RESILIENCE) && (c.fed.is_some() || leaning) {
            // Say "fed" only when an enemy is fed. A one-sided damage mix has its own reason.
            let why = if c.fed.is_some() {
                GradeReason::VsFed
            } else {
                GradeReason::VsLean
            };
            add(VS_FED, Some(why));
        }
        if t & rules::ON_HIT != 0 && c.tanks.len() >= TANKS_MIN {
            add(VS_TANKS, None);
        }
    }
    if kinds.has(Kinds::GENERAL) {
        add(GENERAL, Some(GradeReason::Any));
    }
    if kinds.has(Kinds::QUEST) {
        add(QUEST, Some(GradeReason::Quest));
    }
    (sum, Some(why))
}

/// Grades the offered cards. The card order of the result is the order of `offers`.
pub fn grade(input: &GradeInput) -> GradeAdvice {
    grade_with(input, &rules::tags)
}

/// `grade` with a given tag lookup, so a test can use cards that the table does not hold.
fn grade_with(input: &GradeInput, tags_of: &dyn Fn(&str) -> Option<u32>) -> GradeAdvice {
    let scored: Vec<(i64, i32, Why)> = input
        .offers
        .iter()
        .map(|&id| {
            let (s, why) = score(input.sd, input.profile, input.ctx, tags_of, id);
            (id, s, why)
        })
        .collect();

    // The first card with the best score. Ties keep the lead at zero.
    let top = scored
        .iter()
        .enumerate()
        .fold(None::<usize>, |best, (i, c)| match best {
            Some(b) if scored[b].1 >= c.1 => Some(b),
            _ => Some(i),
        });
    let second = top.and_then(|t| {
        scored
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != t)
            .map(|(_, c)| c.1)
            .max()
    });

    let cards: Vec<CardGrade> = scored
        .iter()
        .enumerate()
        .map(|(i, (id, s, why))| {
            let Some(why) = why else {
                return CardGrade {
                    id: *id,
                    grade: None,
                    reasons: Vec::new(),
                };
            };
            let lead = second.is_none_or(|n| *s - n >= S_LEAD);
            let letter = if Some(i) == top && *s >= S_MIN && lead {
                Grade::S
            } else if *s >= A_MIN {
                Grade::A
            } else if *s >= B_MIN {
                Grade::B
            } else {
                Grade::C
            };
            let mut why = why.clone();
            why.sort_by_key(|(p, _)| std::cmp::Reverse(p.abs()));
            CardGrade {
                id: *id,
                grade: Some(letter),
                reasons: why.into_iter().take(MAX_REASONS).map(|(_, r)| r).collect(),
            }
        })
        .collect();
    let reroll_hint = !cards.is_empty() && cards.iter().all(|c| c.grade == Some(Grade::C));
    GradeAdvice { cards, reroll_hint }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Augment;
    use crate::suggest::Fed;
    use crate::suggest::kiwi_rules::{MELEE_ONLY, ON_HIT, RANGED_ONLY, TANK};

    /// A test card. Its `api` is its own tag key in `tags_of` below.
    fn card(sd: &mut StaticData, id: i64, api: &str, rarity: Rarity, kinds: u8) {
        sd.augments.insert(
            id,
            Augment {
                name: api.into(),
                name_en: api.into(),
                icon: String::new(),
                api: api.into(),
                rarity,
                kinds: Kinds(kinds),
            },
        );
    }

    /// Ids: 1 AP, 2 AD, 3 resilience, 4 melee-only, 5 ranged-only, 6 heal, 7 general no rule,
    /// 8 no rule and no kind, 9 on-hit, 10 prismatic AP with a general kind, 11 gold AP quest.
    fn sd() -> StaticData {
        let mut sd = StaticData::default();
        card(&mut sd, 1, "ap", Rarity::Silver, Kinds::DAMAGE);
        card(&mut sd, 2, "ad", Rarity::Silver, Kinds::DAMAGE);
        card(&mut sd, 3, "res", Rarity::Silver, Kinds::RESILIENCE);
        card(&mut sd, 4, "melee", Rarity::Silver, Kinds::DAMAGE);
        card(&mut sd, 5, "ranged", Rarity::Silver, Kinds::DAMAGE);
        card(&mut sd, 6, "heal", Rarity::Silver, Kinds::RESILIENCE);
        card(&mut sd, 7, "unknown", Rarity::Silver, Kinds::GENERAL);
        card(&mut sd, 8, "unknown2", Rarity::Gold, 0);
        card(&mut sd, 9, "onhit", Rarity::Silver, Kinds::DAMAGE);
        card(
            &mut sd,
            10,
            "ap",
            Rarity::Prismatic,
            Kinds::DAMAGE | Kinds::GENERAL,
        );
        card(
            &mut sd,
            11,
            "ap",
            Rarity::Gold,
            Kinds::DAMAGE | Kinds::GENERAL | Kinds::QUEST,
        );
        sd
    }

    fn tags_of(api: &str) -> Option<u32> {
        match api {
            "ap" => Some(AP),
            "ad" => Some(AD),
            "res" => Some(TANK),
            "melee" => Some(MELEE_ONLY),
            "ranged" => Some(RANGED_ONLY),
            "heal" => Some(rules::HEAL),
            "onhit" => Some(ON_HIT),
            _ => None,
        }
    }

    fn profile(dmg: Dmg, reach: Reach) -> Profile {
        Profile {
            dmg,
            reach,
            ..Profile::default()
        }
    }

    fn run(offers: &[i64], p: &Profile, ctx: Option<&GameContext>) -> GradeAdvice {
        let sd = sd();
        grade_with(
            &GradeInput {
                offers,
                sd: &sd,
                profile: p,
                ctx,
            },
            &tags_of,
        )
    }

    fn points(id: i64, p: &Profile, ctx: Option<&GameContext>) -> i32 {
        score(&sd(), p, ctx, &tags_of, id).0
    }

    fn letter(a: &GradeAdvice, id: i64) -> Option<Grade> {
        a.cards.iter().find(|c| c.id == id).unwrap().grade
    }

    #[test]
    fn an_ap_card_beats_an_ad_card_for_a_mage_and_the_reverse() {
        let mage = run(&[2, 1], &profile(Dmg::Ap, Reach::Ranged), None);
        assert!(letter(&mage, 1) < letter(&mage, 2), "{mage:?}");
        assert_eq!(mage.cards[0].reasons, vec![GradeReason::WrongAd]);
        assert_eq!(mage.cards[1].reasons, vec![GradeReason::FitAp]);
        let marksman = run(&[1, 2], &profile(Dmg::Ad, Reach::Ranged), None);
        assert!(letter(&marksman, 2) < letter(&marksman, 1), "{marksman:?}");
        assert_eq!(marksman.cards[0].reasons, vec![GradeReason::WrongAp]);
        assert_eq!(marksman.cards[1].reasons, vec![GradeReason::FitAd]);
        // A mixed champion takes either type the same.
        let mixed = profile(Dmg::Mixed, Reach::Unknown);
        assert_eq!(points(1, &mixed, None), points(2, &mixed, None));
    }

    #[test]
    fn a_melee_only_card_is_c_on_a_ranged_champion_and_the_reverse() {
        let ranged = profile(Dmg::Mixed, Reach::Ranged);
        let a = run(&[4], &ranged, None);
        assert_eq!(a.cards[0].grade, Some(Grade::C));
        assert_eq!(a.cards[0].reasons, vec![GradeReason::MeleeOnly]);
        let melee = profile(Dmg::Mixed, Reach::Melee);
        let b = run(&[5], &melee, None);
        assert_eq!(b.cards[0].grade, Some(Grade::C));
        assert_eq!(b.cards[0].reasons, vec![GradeReason::RangedOnly]);
        // The same cards on the right range have no penalty.
        assert!(points(4, &melee, None) > points(4, &ranged, None));
        assert!(points(5, &ranged, None) > points(5, &melee, None));
        // An unknown range never punishes.
        assert_eq!(
            points(4, &Profile::default(), None),
            points(4, &melee, None)
        );
    }

    #[test]
    fn a_resilience_card_gains_when_an_enemy_is_fed() {
        let p = profile(Dmg::Ad, Reach::Ranged);
        let calm = GameContext::default();
        let fed = GameContext {
            fed: Some(Fed {
                champion: 9,
                kills: 9,
                deaths: 1,
                assists: 2,
                level: 9,
            }),
            ..GameContext::default()
        };
        assert_eq!(
            points(3, &p, Some(&fed)) - points(3, &p, Some(&calm)),
            VS_FED
        );
        assert_eq!(points(3, &p, None), points(3, &p, Some(&calm)));
        // A card of another kind does not gain.
        assert_eq!(points(2, &p, Some(&fed)), points(2, &p, Some(&calm)));
        assert!(
            run(&[3], &p, Some(&fed)).cards[0]
                .reasons
                .contains(&GradeReason::VsFed)
        );
        // Damage that leans one way counts too.
        let lean = GameContext {
            ap_pct: Some(90),
            ..GameContext::default()
        };
        assert_eq!(
            points(3, &p, Some(&lean)) - points(3, &p, Some(&calm)),
            VS_FED
        );
        // No enemy is fed here, so the reason is not "fed".
        let why = &run(&[3], &p, Some(&lean)).cards[0].reasons;
        assert!(why.contains(&GradeReason::VsLean) && !why.contains(&GradeReason::VsFed));
        let even = GameContext {
            ap_pct: Some(50),
            ..GameContext::default()
        };
        assert_eq!(points(3, &p, Some(&even)), points(3, &p, Some(&calm)));
    }

    #[test]
    fn s_needs_the_lead_and_two_equal_top_cards_are_both_a() {
        let p = profile(Dmg::Ap, Reach::Ranged);
        // The prismatic AP card with a general kind scores 2 + 8 + 2 = 12 and leads by a lot.
        let lead = run(&[10, 2], &p, None);
        assert_eq!(lead.cards[0].grade, Some(Grade::S), "{lead:?}");
        assert_eq!(lead.cards[1].grade, Some(Grade::C));
        // The same card twice: no lead, so both are A.
        let tie = run(&[10, 10], &p, None);
        assert_eq!(tie.cards[0].grade, Some(Grade::A));
        assert_eq!(tie.cards[1].grade, Some(Grade::A));
        // A lead of less than 3 points is no S either: 12 against 10.
        let near = run(&[10, 11], &p, None);
        assert_eq!(points(10, &p, None) - points(11, &p, None), 2);
        assert_eq!(near.cards[0].grade, Some(Grade::A));
        let close = run(&[10, 7], &p, None);
        // The unknown general card has 2 points: the lead is 10, so S stands.
        assert_eq!(close.cards[0].grade, Some(Grade::S));
        // A card below the S line is at most A, however far it leads.
        let low = run(&[1, 2], &p, None);
        assert_eq!(low.cards[0].grade, Some(Grade::A));
        // One card alone can be an S.
        assert_eq!(run(&[10], &p, None).cards[0].grade, Some(Grade::S));
    }

    #[test]
    fn all_weak_cards_set_the_reroll_hint() {
        let p = profile(Dmg::Ap, Reach::Ranged);
        // The AD card is wrong for a mage and the melee card is wrong on a ranged champion.
        let weak = run(&[2, 4], &p, None);
        assert!(
            weak.cards.iter().all(|c| c.grade == Some(Grade::C)),
            "{weak:?}"
        );
        assert!(weak.reroll_hint);
        let fine = run(&[2, 1], &p, None);
        assert!(!fine.reroll_hint);
        assert!(!run(&[], &p, None).reroll_hint);
    }

    #[test]
    fn a_card_with_no_rule_and_no_kind_has_no_letter() {
        let p = Profile::default();
        let a = run(&[8, 999, 7], &p, None);
        assert_eq!(a.cards[0].grade, None);
        assert!(a.cards[0].reasons.is_empty());
        assert_eq!(a.cards[1].grade, None);
        // A card with only a kind falls back to the kind.
        assert_eq!(a.cards[2].grade, Some(Grade::B));
        assert_eq!(a.cards[2].reasons, vec![GradeReason::Any]);
        // Cards without a letter are not C, so they never set the hint.
        assert!(!run(&[8, 999], &p, None).reroll_hint);
    }

    #[test]
    fn a_support_likes_allies_and_a_front_line_likes_tank_cards() {
        let sup = Profile {
            support: true,
            ..Profile::default()
        };
        let a = run(&[6, 2], &sup, None);
        assert!(letter(&a, 6) < letter(&a, 2));
        assert_eq!(a.cards[0].reasons, vec![GradeReason::Allies]);
        let front = Profile {
            front: true,
            ..Profile::default()
        };
        let b = run(&[3, 2], &front, None);
        assert!(letter(&b, 3) < letter(&b, 2));
        assert_eq!(b.cards[0].reasons, vec![GradeReason::Front]);
        // Without the role there is no bonus.
        assert!(points(3, &front, None) > points(3, &Profile::default(), None));
    }

    #[test]
    fn a_quest_costs_a_point_and_there_are_at_most_two_reasons() {
        let p = profile(Dmg::Ap, Reach::Ranged);
        assert_eq!(
            points(11, &p, None),
            BASE_GOLD + DMG_RIGHT + GENERAL + QUEST
        );
        let a = run(&[11], &p, None);
        assert_eq!(a.cards[0].reasons.len(), MAX_REASONS);
        assert_eq!(a.cards[0].reasons[0], GradeReason::FitAp);
        assert_eq!(a.cards[0].reasons[1], GradeReason::Any);
    }

    #[test]
    fn on_hit_cards_count_against_two_tanks() {
        let p = Profile::default();
        let two = GameContext {
            tanks: vec![1, 2],
            ..GameContext::default()
        };
        let one = GameContext {
            tanks: vec![1],
            ..GameContext::default()
        };
        assert_eq!(
            points(9, &p, Some(&two)) - points(9, &p, Some(&one)),
            VS_TANKS
        );
    }

    #[test]
    fn the_real_table_grades_a_real_card() {
        let mut sd = StaticData::default();
        card(&mut sd, 1, "ARAM_Eureka", Rarity::Silver, Kinds::DAMAGE);
        let p = profile(Dmg::Ap, Reach::Ranged);
        let a = grade(&GradeInput {
            offers: &[1],
            sd: &sd,
            profile: &p,
            ctx: None,
        });
        assert_eq!(a.cards[0].grade, Some(Grade::A));
    }

    #[test]
    fn the_grade_source_names_no_rate() {
        let src = include_str!("kiwi_grade.rs");
        // The words are built here, so this test does not match itself.
        for word in [
            ["win", "_rate"].concat(),
            ["ti", "er"].concat(),
            ["ga", "mes"].concat(),
        ] {
            assert!(!src.contains(&word), "kiwi_grade.rs names {word}");
        }
    }
}
