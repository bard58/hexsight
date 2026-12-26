//! The tests of the coach: golden order cases on the real tables, the rules that no real card
//! carries yet, and an ignored baseline over the real data.

use super::*;
use crate::model::{Augment, Champion, Kinds, Rarity};
use crate::suggest::{Fed, Foe};

/// Static data with these cards (ids 1, 2, 3 ... in order) and these champions (their table ids).
fn sd_with(cards: &[&str], champions: &[&str]) -> StaticData {
    let mut sd = crate::suggest::testkit::sd();
    sd.augments.clear();
    sd.champions.clear();
    sd.roles.clear();
    for (i, api) in cards.iter().enumerate() {
        sd.augments.insert(
            i as i64 + 1,
            Augment {
                name: api.to_string(),
                name_en: api.to_string(),
                icon: String::new(),
                api: api.to_string(),
                rarity: Rarity::Silver,
                kinds: Kinds::default(),
            },
        );
    }
    for alias in champions {
        let t = champs::by_alias(alias).unwrap_or_else(|| panic!("{alias} has no row"));
        sd.champions.insert(
            t.id,
            Champion {
                id: t.id,
                name: t.alias.into(),
                alias: t.alias.into(),
                icon: String::new(),
            },
        );
    }
    sd
}

fn id_of(alias: &str) -> i64 {
    champs::by_alias(alias).unwrap().id
}

/// A test screen: a champion, the cards (ids 1 ...), and nothing else.
struct Case<'a> {
    cards: Vec<&'a str>,
    champion: &'a str,
    items: Vec<i64>,
    taken: Vec<&'a str>,
    screen: u8,
    allies: Vec<&'a str>,
    ctx: Option<GameContext>,
    /// Use the path of a pair that the fit table does not hold.
    old: bool,
}

impl<'a> Case<'a> {
    fn new(champion: &'a str, cards: &[&'a str]) -> Case<'a> {
        Case {
            cards: cards.to_vec(),
            champion,
            items: Vec::new(),
            taken: Vec::new(),
            screen: 0,
            allies: Vec::new(),
            ctx: None,
            old: false,
        }
    }

    /// A case on the path without the fit table (a new champion or card after a patch).
    fn old(champion: &'a str, cards: &[&'a str]) -> Case<'a> {
        Case {
            old: true,
            ..Case::new(champion, cards)
        }
    }

    /// Runs the coach. Taken cards get ids after the offered ones.
    fn run(&self) -> Coaching {
        let mut all = self.cards.clone();
        all.extend(self.taken.iter());
        let mut names: Vec<&str> = vec![self.champion];
        names.extend(self.allies.iter());
        let sd = sd_with(&all, &names);
        let offers: Vec<i64> = (1..=self.cards.len() as i64).collect();
        let taken: Vec<i64> = (self.cards.len() as i64 + 1..=all.len() as i64).collect();
        let allies: Vec<i64> = self.allies.iter().map(|a| id_of(a)).collect();
        let input = CoachInput {
            offers: &offers,
            cards: offers.len(),
            sd: &sd,
            champion: id_of(self.champion),
            ctx: self.ctx.as_ref(),
            items: &self.items,
            taken: &taken,
            screen: self.screen,
            allies: &allies,
        };
        if self.old {
            coach_old(&input)
        } else {
            coach(&input)
        }
    }

    fn score(&self, api: &str) -> i32 {
        let i = self.cards.iter().position(|c| *c == api).unwrap();
        self.run().cards[i].score
    }

    fn grade(&self, api: &str) -> Grade {
        let i = self.cards.iter().position(|c| *c == api).unwrap();
        self.run().cards[i].grade.unwrap()
    }

    fn reasons(&self, api: &str) -> Vec<Why> {
        let i = self.cards.iter().position(|c| *c == api).unwrap();
        self.run().cards[i].reasons.clone()
    }
}

/// `coach` without the fit table: the path of a champion or card that the table does not hold.
fn coach_old(input: &CoachInput) -> Coaching {
    coach_with(input, &|api| cards::card(api).copied(), &|_, _| None)
}

/// The score of one card alone on a champion, on the old path.
fn old_alone(champion: &str, api: &str) -> i32 {
    Case::old(champion, &[api]).score(api)
}

fn old_grade_alone(champion: &str, api: &str) -> Grade {
    Case::old(champion, &[api]).grade(api)
}

/// `a` scores more than `b` on the champion, on the old path.
fn old_beats(champion: &str, a: &str, b: &str) {
    let (x, y) = (old_alone(champion, a), old_alone(champion, b));
    assert!(x > y, "{champion}: {a} ({x}) should beat {b} ({y})");
}

/// The score of one card alone on a champion.
fn alone(champion: &str, api: &str) -> i32 {
    Case::new(champion, &[api]).score(api)
}

fn grade_alone(champion: &str, api: &str) -> Grade {
    Case::new(champion, &[api]).grade(api)
}

/// `a` scores more than `b` on the champion.
fn beats(champion: &str, a: &str, b: &str) {
    let (x, y) = (alone(champion, a), alone(champion, b));
    assert!(x > y, "{champion}: {a} ({x}) should beat {b} ({y})");
}

// ---------------------------------------------------------------------------
// Golden order cases on the real tables.

#[test]
fn ezreal_takes_a_haste_spell_card_over_a_tank_card_and_a_crit_card() {
    old_beats("Ezreal", "ARAM_BreadAndButter", "Fortified");
    old_beats("Ezreal", "ARAM_BreadAndButter", "ARAM_ItsCritical");
    let why = Case::old("Ezreal", &["ARAM_BreadAndButter"]).reasons("ARAM_BreadAndButter");
    assert!(why.contains(&Why::Uses(Trait::Haste)), "{why:?}");
}

#[test]
fn jinx_takes_crit_and_attack_speed_over_ap_cards() {
    for good in ["ARAM_Zealot", "ARAM_Deft", "ARAM_ItsCritical"] {
        for bad in ["ARAM_WitchfulThinking", "ARAM_ADAPt", "LichBrain"] {
            beats("Jinx", good, bad);
        }
    }
    assert_eq!(grade_alone("Jinx", "ARAM_WitchfulThinking"), Grade::C);
}

#[test]
fn malphite_takes_tank_and_ult_cards_over_crit() {
    for good in ["Fortified", "UltimateRecursion", "ARAM_Goliath"] {
        for bad in ["ARAM_ItsCritical", "ARAM_Zealot"] {
            beats("Malphite", good, bad);
        }
    }
}

#[test]
fn soraka_and_nami_take_ally_aid_over_ad() {
    for healer in ["Soraka", "Nami"] {
        beats(healer, "ARAM_AllForYou", "ARAM_BluntForce");
        beats(healer, "ARAM_DivineIntervention", "ARAM_escAPADe");
        assert!(grade_alone(healer, "ARAM_DivineIntervention") <= Grade::A);
    }
}

#[test]
fn master_yi_takes_on_hit_and_attack_speed_over_a_spell_card() {
    old_beats("MasterYi", "ARAM_DualWield", "Overloaded");
    old_beats("MasterYi", "ARAM_LightemUp", "Overloaded");
    old_beats("MasterYi", "ARAM_Deft", "ARAM_BreadAndButter");
}

#[test]
fn a_stacker_likes_a_stacks_card_more_than_others_do() {
    for card in ["ARAM_StackosaurusRex", "SpecializedEmpowerment"] {
        assert!(
            old_alone("Veigar", card) > old_alone("Jinx", card),
            "{card}"
        );
    }
    assert!(old_grade_alone("Veigar", "SpecializedEmpowerment") <= Grade::A);
}

#[test]
fn an_auto_attack_card_is_c_on_a_champion_that_does_not_attack() {
    for champ in ["Veigar", "Soraka", "Xerath"] {
        let c = Case::new(champ, &["ARAM_Deft"]);
        assert_eq!(c.grade("ARAM_Deft"), Grade::C, "{champ}");
        assert_eq!(
            c.reasons("ARAM_Deft")[0],
            Why::Lacks(Trait::Autos),
            "{champ}"
        );
    }
}

#[test]
fn a_spell_card_is_weak_on_an_auto_attacker() {
    let c = Case::old("MasterYi", &["Overloaded"]);
    assert_eq!(c.grade("Overloaded"), Grade::C);
    assert!(c.reasons("Overloaded").contains(&Why::Lacks(Trait::Spells)));
}

#[test]
fn a_dash_card_needs_dashes() {
    beats("Zed", "ARAM_Dashing", "ARAM_ItsCritical");
    assert!(alone("Zed", "ARAM_Dashing") > alone("Annie", "ARAM_Dashing"));
    let c = Case::new("Annie", &["ARAM_Earthwake"]);
    assert_eq!(c.grade("ARAM_Earthwake"), Grade::C);
    assert_eq!(c.reasons("ARAM_Earthwake")[0], Why::Lacks(Trait::Dash));
}

#[test]
fn a_hard_cc_card_needs_crowd_control() {
    assert!(alone("Leona", "ARAM_Cruelty") > alone("MasterYi", "ARAM_Cruelty"));
    let c = Case::new("MasterYi", &["ARAM_Cruelty"]);
    assert_eq!(c.grade("ARAM_Cruelty"), Grade::C);
    assert_eq!(c.reasons("ARAM_Cruelty")[0], Why::Lacks(Trait::HardCc));
}

#[test]
fn a_burn_card_fits_a_burn_champion() {
    assert!(alone("Brand", "ARAM_InfernalConduit") > alone("Jinx", "ARAM_InfernalConduit"));
    assert!(grade_alone("Brand", "ARAM_InfernalConduit") <= Grade::A);
    assert!(
        Case::new("Brand", &["ARAM_InfernalConduit"])
            .reasons("ARAM_InfernalConduit")
            .contains(&Why::Uses(Trait::Dot))
    );
}

#[test]
fn an_ally_aid_card_is_weak_on_a_champion_with_no_reason_to_aid() {
    beats("Zed", "ARAM_BluntForce", "ARAM_AllForYou");
    let c = Case::new("Zed", &["ARAM_AllForYou"]);
    assert_eq!(c.grade("ARAM_AllForYou"), Grade::C);
    assert_eq!(c.reasons("ARAM_AllForYou")[0], Why::Lacks(Trait::AllyAid));
}

#[test]
fn the_wrong_damage_type_is_c_with_its_reason() {
    let c = Case::new("Lux", &["ARAM_BluntForce"]);
    assert_eq!(c.grade("ARAM_BluntForce"), Grade::C);
    assert_eq!(c.reasons("ARAM_BluntForce")[0], Why::WrongDamage(Dmg::Ad));
    let d = Case::new("Jinx", &["LichBrain"]);
    assert_eq!(d.reasons("LichBrain")[0], Why::WrongDamage(Dmg::Ap));
    beats("Lux", "LichBrain", "ARAM_BluntForce");
}

#[test]
fn a_mana_card_is_bad_without_mana_and_good_when_mana_hungry() {
    assert!(alone("Annie", "ARAM_MindtoMatter") > alone("Garen", "ARAM_MindtoMatter"));
    assert!(
        Case::new("Garen", &["DoubleTime"])
            .reasons("DoubleTime")
            .contains(&Why::Lacks(Trait::Mana))
    );
}

#[test]
fn a_close_range_card_fits_a_melee_champion_more_than_a_poke_mage() {
    assert!(old_alone("Garen", "EndlessDecimation") > old_alone("Xerath", "EndlessDecimation"));
    assert!(
        Case::old("Xerath", &["PressureCooker"])
            .reasons("PressureCooker")
            .contains(&Why::Lacks(Trait::Melee))
    );
}

#[test]
fn a_long_range_card_fits_a_poke_champion_and_not_a_melee_one() {
    assert!(old_alone("Xerath", "ARAM_SkilledSniper") > old_alone("Garen", "ARAM_SkilledSniper"));
    let c = Case::old("Garen", &["ARAM_BangBang"]);
    assert_eq!(c.grade("ARAM_BangBang"), Grade::C);
    assert_eq!(c.reasons("ARAM_BangBang")[0], Why::Lacks(Trait::Ranged));
}

#[test]
fn a_two_form_champion_is_never_punished_for_range() {
    let near = old_alone("Jayce", "EndlessDecimation");
    let ranged = old_alone("Xerath", "EndlessDecimation");
    assert!(near > ranged);
}

#[test]
fn an_ult_card_fits_an_ult_champion() {
    assert!(alone("Malphite", "UltimateRecursion") > alone("MasterYi", "UltimateRecursion"));
    assert!(
        Case::new("Malphite", &["UltimateRecursion"])
            .reasons("UltimateRecursion")
            .contains(&Why::Uses(Trait::Ult))
    );
}

#[test]
fn a_random_card_is_a_middling_pick_with_its_own_reason() {
    for champ in ["Jinx", "Malphite", "Soraka", "Zed"] {
        let c = Case::old(champ, &["KingMe"]);
        assert_eq!(c.grade("KingMe"), Grade::B, "{champ}");
        assert_eq!(c.reasons("KingMe"), vec![Why::Random]);
    }
}

#[test]
fn a_gold_card_is_usable_for_anyone() {
    for champ in ["Jinx", "Malphite", "Soraka"] {
        let c = Case::old(champ, &["ARAM_StatsOnStats"]);
        assert_eq!(c.grade("ARAM_StatsOnStats"), Grade::B, "{champ}");
        assert_eq!(c.reasons("ARAM_StatsOnStats"), vec![Why::General]);
    }
}

#[test]
fn rarity_alone_gives_nothing() {
    let mut sd = sd_with(&["Fortified", "Fortified"], &["Jinx"]);
    sd.augments.get_mut(&2).unwrap().rarity = Rarity::Prismatic;
    let a = coach(&CoachInput {
        offers: &[1, 2],
        cards: 2,
        sd: &sd,
        champion: id_of("Jinx"),
        ctx: None,
        items: &[],
        taken: &[],
        screen: 0,
        allies: &[],
    });
    assert_eq!(a.cards[0].score, a.cards[1].score);
}

// Fixes from the judge test (COACH_JUDGE.md, F1 to F13).

#[test]
fn a_terrain_card_is_weak_on_a_champion_that_makes_no_terrain() {
    let c = Case::new("Rumble", &["Terraind"]);
    assert_eq!(c.grade("Terraind"), Grade::C);
    assert!(c.reasons("Terraind").contains(&Why::Lacks(Trait::Terrain)));
    assert!(alone("Ornn", "Terraind") > alone("Rumble", "Terraind"));
}

#[test]
fn a_channel_card_is_weak_on_a_champion_that_does_not_channel() {
    let c = Case::new("Syndra", &["DontChangeTheChannel"]);
    assert_eq!(c.grade("DontChangeTheChannel"), Grade::C);
    assert!(
        c.reasons("DontChangeTheChannel")
            .contains(&Why::Lacks(Trait::Channel))
    );
    assert!(alone("Karthus", "DontChangeTheChannel") > alone("Syndra", "DontChangeTheChannel"));
}

#[test]
fn a_spin_card_is_weak_on_a_champion_without_spin_abilities() {
    let c = Case::new("Morgana", &["ARAM_SpinToWin"]);
    assert_eq!(c.grade("ARAM_SpinToWin"), Grade::C);
    assert!(
        c.reasons("ARAM_SpinToWin")
            .contains(&Why::Lacks(Trait::Spin))
    );
    assert!(alone("Garen", "ARAM_SpinToWin") > alone("Morgana", "ARAM_SpinToWin"));
}

#[test]
fn a_slow_card_needs_slows() {
    assert!(alone("Ashe", "ARAM_IceCold") > alone("Ahri", "ARAM_IceCold"));
    assert_eq!(grade_alone("Ahri", "ARAM_IceCold"), Grade::C);
}

#[test]
fn heal_and_shield_power_is_not_a_shield_for_a_tank() {
    assert!(grade_alone("Braum", "ARAM_FirstAidKit") > Grade::A);
    beats("Soraka", "ARAM_FirstAidKit", "ARAM_BluntForce");
    let why = Case::new("Soraka", &["ARAM_FirstAidKit"]).reasons("ARAM_FirstAidKit");
    assert!(
        why.iter()
            .any(|w| matches!(w, Why::Uses(Trait::AllyAid | Trait::SelfHeal))),
        "{why:?}"
    );
}

#[test]
fn a_mage_takes_an_ap_card_over_a_strong_card_for_both_types() {
    for mage in ["Lux", "Syndra", "Annie"] {
        let a = Case::old(mage, &["ARAM_Goliath", "ARAM_ADAPt"]).run();
        assert!(a.cards[1].score > a.cards[0].score, "{mage}: {a:?}");
        assert!(a.cards[0].grade > Some(Grade::A), "{mage}: {a:?}");
    }
    // The strong card still fits a champion with a trait that it names.
    assert!(old_grade_alone("Malphite", "ARAM_Goliath") <= Grade::A);
}

#[test]
fn power_and_general_stats_alone_never_make_an_a() {
    let apis: Vec<&str> = cards::CARDS.iter().map(|c| c.api).collect();
    let names: Vec<&str> = champs::CHAMPS.iter().map(|c| c.alias).collect();
    let sd = sd_with(&apis, &names);
    let mut wrong = Vec::new();
    for t in champs::CHAMPS {
        let me = Me {
            t: *t,
            dmg: t.dmg,
            by_build: false,
            crit_gain: 0,
        };
        for (i, f) in cards::CARDS.iter().enumerate() {
            if f.random {
                continue;
            }
            let mut fit = Vec::new();
            damage_fit(f, &me, &mut fit);
            scale_fit(f, t, &mut fit);
            need_fit(f, t, &mut fit);
            let named = names_damage(f, &me)
                || fit
                    .iter()
                    .any(|(p, w)| *p > 0 && matches!(w, Some(Why::Uses(_))));
            if named {
                continue;
            }
            // Screen 2: no timing points. The first screen may still lift a card that grows.
            let a = coach_old(&CoachInput {
                offers: &[i as i64 + 1],
                cards: 1,
                sd: &sd,
                champion: t.id,
                ctx: None,
                items: &[],
                taken: &[],
                screen: 2,
                allies: &[],
            });
            if a.cards[0].grade <= Some(Grade::A) {
                wrong.push(format!("{} {}", t.alias, f.api));
            }
        }
    }
    assert!(wrong.is_empty(), "{} pairs: {:?}", wrong.len(), wrong);
}

#[test]
fn an_s_card_is_always_the_clear_best_of_its_screen() {
    let apis: Vec<&str> = cards::CARDS.iter().map(|c| c.api).collect();
    let names: Vec<&str> = champs::CHAMPS.iter().map(|c| c.alias).collect();
    let sd = sd_with(&apis, &names);
    let n = apis.len() as i64;
    let mut seen_s = 0;
    for t in champs::CHAMPS {
        for start in (1..=n).step_by(3) {
            let offers = [start, (start + 81 - 1) % n + 1, (start + 162 - 1) % n + 1];
            let a = coach(&CoachInput {
                offers: &offers,
                cards: offers.len(),
                sd: &sd,
                champion: t.id,
                ctx: None,
                items: &[],
                taken: &[],
                screen: 2,
                allies: &[],
            });
            if let Some(c) = a.cards.iter().find(|c| c.grade == Some(Grade::S)) {
                seen_s += 1;
                // With only weak cards beside it, the verdict keeps it and rerolls the others.
                assert!(
                    a.verdict == Some(Verdict::ClearBest(c.id))
                        || a.verdict == Some(Verdict::KeepOne(c.id)),
                    "{} {a:?}",
                    t.alias
                );
            }
        }
    }
    assert!(seen_s > 0);
}

// Timing.

#[test]
fn screen_four_lowers_a_stacks_card_against_screen_one() {
    let mut c = Case::new("Veigar", &["SpecializedEmpowerment"]);
    c.screen = 1;
    let early = c.score("SpecializedEmpowerment");
    c.screen = 4;
    let late = c.score("SpecializedEmpowerment");
    assert!(early > late);
    assert!(c.reasons("SpecializedEmpowerment").contains(&Why::Late));
    c.screen = 2;
    let mid = c.score("SpecializedEmpowerment");
    assert!(early > mid && mid > late);
}

#[test]
fn a_takedown_trigger_keeps_its_value_late_and_a_takedown_stacker_does_not() {
    let mut c = Case::new("Ezreal", &["ArcaneAxiom", "ARAM_Upgrade_Collector"]);
    c.screen = 2;
    let (axiom, collector) = (c.score("ArcaneAxiom"), c.score("ARAM_Upgrade_Collector"));
    c.screen = 4;
    assert_eq!(c.score("ArcaneAxiom"), axiom);
    assert!(c.score("ARAM_Upgrade_Collector") < collector);
}

// Enemy team.

fn ctx_with(f: impl FnOnce(&mut GameContext)) -> Option<GameContext> {
    let mut c = GameContext::default();
    f(&mut c);
    Some(c)
}

#[test]
fn three_enemy_tanks_raise_a_pen_card() {
    let mut c = Case::new("Jinx", &["ARAM_Erosion"]);
    let calm = c.score("ARAM_Erosion");
    c.ctx = ctx_with(|g| g.tanks = vec![201, 202, 203]);
    assert!(c.score("ARAM_Erosion") > calm);
    assert!(c.reasons("ARAM_Erosion").contains(&Why::VsTanks(3)));
    // One tank is not enough.
    c.ctx = ctx_with(|g| g.tanks = vec![201]);
    assert_eq!(c.score("ARAM_Erosion"), calm);
}

#[test]
fn enemy_tanks_also_count_from_the_table_in_champ_select() {
    let mut c = Case::new("Jinx", &["ARAM_Erosion"]);
    let calm = c.score("ARAM_Erosion");
    let foes = ["Malphite", "Braum", "Nautilus"]
        .iter()
        .map(|a| Foe {
            champion: id_of(a),
            ..Foe::default()
        })
        .collect();
    c.ctx = ctx_with(|g| g.foes = foes);
    assert!(c.score("ARAM_Erosion") > calm);
}

#[test]
fn a_fed_enemy_raises_a_health_card() {
    let mut c = Case::new("Jinx", &["Fortified", "ARAM_Zealot"]);
    let calm = c.score("Fortified");
    c.ctx = ctx_with(|g| {
        g.fed = Some(Fed {
            champion: 238,
            kills: 9,
            deaths: 1,
            assists: 2,
            level: 12,
        })
    });
    assert!(c.score("Fortified") > calm);
    assert!(c.reasons("Fortified").contains(&Why::VsFed(238)));
}

#[test]
fn one_sided_enemy_damage_raises_a_health_card() {
    let mut c = Case::new("Jinx", &["Fortified"]);
    let calm = c.score("Fortified");
    c.ctx = ctx_with(|g| g.ap_pct = Some(85));
    assert!(c.score("Fortified") > calm);
    assert!(c.reasons("Fortified").contains(&Why::VsOneSided(Dmg::Ap)));
    c.ctx = ctx_with(|g| g.ap_pct = Some(50));
    assert_eq!(c.score("Fortified"), calm);
}

#[test]
fn enemy_poke_raises_a_move_card() {
    let mut c = Case::new("Garen", &["ARAM_LegDay"]);
    let calm = c.score("ARAM_LegDay");
    let foes = ["Xerath", "Ziggs", "Lux"]
        .iter()
        .map(|a| Foe {
            champion: id_of(a),
            ..Foe::default()
        })
        .collect();
    c.ctx = ctx_with(|g| g.foes = foes);
    assert!(c.score("ARAM_LegDay") > calm);
    assert!(c.reasons("ARAM_LegDay").contains(&Why::VsPoke(3)));
}

// Own team.

#[test]
fn ally_aid_is_worth_more_with_carries() {
    let mut c = Case::new("Soraka", &["ARAM_AllForYou"]);
    let alone_score = c.score("ARAM_AllForYou");
    c.allies = vec!["Jinx", "Zed", "Lux"];
    assert!(c.score("ARAM_AllForYou") > alone_score);
    assert!(c.reasons("ARAM_AllForYou").contains(&Why::AidCarries(3)));
}

#[test]
fn health_is_worth_more_when_the_team_has_no_front_line() {
    let mut c = Case::new("Jinx", &["Fortified"]);
    let base = c.score("Fortified");
    c.allies = vec!["Lux", "Zed", "Ezreal", "Soraka"];
    assert!(c.score("Fortified") > base);
    assert!(c.reasons("Fortified").contains(&Why::NoFront));
    c.allies = vec!["Lux", "Zed", "Ezreal", "Malphite"];
    assert_eq!(c.score("Fortified"), base);
}

// Build direction.

const AP_ITEMS: [i64; 2] = [3089, 3003];
const AD_ITEMS: [i64; 2] = [3031, 3072];

#[test]
fn ap_items_make_an_ap_card_beat_an_ad_card_on_ezreal_and_ad_items_the_reverse() {
    let mut c = Case::new("Ezreal", &["ARAM_WitchfulThinking", "ARAM_BluntForce"]);
    c.items = AP_ITEMS.to_vec();
    assert!(c.score("ARAM_WitchfulThinking") > c.score("ARAM_BluntForce"));
    assert!(
        c.reasons("ARAM_WitchfulThinking")
            .contains(&Why::Build(Dmg::Ap))
    );
    c.items = AD_ITEMS.to_vec();
    assert!(c.score("ARAM_BluntForce") > c.score("ARAM_WitchfulThinking"));
    assert!(c.reasons("ARAM_BluntForce").contains(&Why::Build(Dmg::Ad)));
    // Without items, the build adds nothing: the table letter alone decides.
    c.items.clear();
    assert!(!c.reasons("ARAM_BluntForce").contains(&Why::Build(Dmg::Ad)));
}

#[test]
fn taken_ap_cards_lean_a_mixed_champion_to_ap() {
    let mut c = Case::new("Kaisa", &["ARAM_WitchfulThinking", "ARAM_BluntForce"]);
    c.taken = vec!["LichBrain"];
    assert!(c.score("ARAM_WitchfulThinking") > c.score("ARAM_BluntForce"));
}

#[test]
fn a_few_off_type_items_do_not_flip_a_pure_champion() {
    let mut c = Case::new("Jinx", &["ARAM_WitchfulThinking"]);
    let base = c.score("ARAM_WitchfulThinking");
    c.items = vec![1052]; // One Amplifying Tome.
    assert_eq!(c.score("ARAM_WitchfulThinking"), base);
}

#[test]
fn crit_items_make_crit_cards_fit() {
    let mut c = Case::new("Garen", &["ARAM_ItsCritical"]);
    let base = c.score("ARAM_ItsCritical");
    c.items = vec![3031, 3046];
    assert!(c.score("ARAM_ItsCritical") > base);
}

#[test]
fn only_finished_crit_items_raise_crit_cards_and_by_one_letter_at_most() {
    let crit: Vec<&str> = cards::CARDS
        .iter()
        .filter(|c| c.scales & scale::CRIT != 0)
        .map(|c| c.api)
        .collect();
    assert!(crit.len() > 5, "{crit:?}");
    let sd = sd_with(
        &crit,
        &champs::CHAMPS.iter().map(|c| c.alias).collect::<Vec<_>>(),
    );
    let run = |champion: i64, card: i64, items: &[i64]| {
        let c = coach(&CoachInput {
            offers: &[card],
            cards: 1,
            sd: &sd,
            champion,
            ctx: None,
            items,
            taken: &[],
            screen: 2,
            allies: &[],
        })
        .cards
        .remove(0);
        (c.grade.unwrap() as i32, c.score)
    };
    // The letters that one and two finished items raise.
    let mut raised = [0; 2];
    for t in champs::CHAMPS {
        for (i, api) in crit.iter().enumerate() {
            let card = i as i64 + 1;
            let (letter, points) = run(t.id, card, &[]);
            // Cloak of Agility is a component.
            assert_eq!(
                run(t.id, card, &[1018]),
                (letter, points),
                "{} {api}",
                t.alias
            );
            // Infinity Edge alone, and with Phantom Dancer: the build direction (5 points at most) and
            // the crit do not add up.
            for (n, items, most) in [(0, &[3031][..], 5), (1, &[3031, 3046], 6)] {
                let (l, p) = run(t.id, card, items);
                assert!(p - points <= most, "{} {api} {items:?}: {p}", t.alias);
                assert!(letter - l <= 1, "{} {api} {items:?}", t.alias);
                raised[n] += usize::from(l < letter);
            }
        }
    }
    // Two finished crit items still make crit cards a real fit.
    assert!(raised[1] > raised[0] && raised[0] > 0, "{raised:?}");
    // Zeal and Noonquiver are components too: the crit of the champion stays.
    for items in [&[3086][..], &[6670], &[1018, 3086, 6670]] {
        let input = CoachInput {
            offers: &[],
            cards: 0,
            sd: &sd,
            champion: id_of("Garen"),
            ctx: None,
            items,
            taken: &[],
            screen: 0,
            allies: &[],
        };
        assert_eq!(Me::new(&input, &[]).crit_gain, 0, "{items:?}");
    }
}

// Cards already taken.

#[test]
fn two_taken_crit_cards_raise_a_third() {
    let mut c = Case::new("Ezreal", &["ARAM_DoubleTap"]);
    let base = c.score("ARAM_DoubleTap");
    c.taken = vec!["ARAM_Zealot"];
    let one = c.score("ARAM_DoubleTap");
    c.taken = vec!["ARAM_Zealot", "ARAM_JeweledGauntlet"];
    let two = c.score("ARAM_DoubleTap");
    assert!(base < one && one < two, "{base} {one} {two}");
    assert!(
        c.reasons("ARAM_DoubleTap")
            .contains(&Why::PairsWith(Stat::Crit))
    );
}

#[test]
fn a_card_that_feeds_a_taken_card_says_which() {
    let mut c = Case::new("Jinx", &["ARAM_Deft"]);
    let base = c.score("ARAM_Deft");
    c.taken = vec!["ARAM_LightemUp"];
    assert!(c.score("ARAM_Deft") > base);
    // The taken card has the id after the offered one.
    assert!(c.reasons("ARAM_Deft").contains(&Why::Feeds(2)));
}

// Rules that no real card carries yet.

fn synthetic(api: &str) -> Option<CardFacts> {
    let row = |scales, needs| CardFacts {
        api: "x",
        scales,
        needs,
        dmg: CardDmg::Any,
        power: 1,
        random: false,
    };
    match api {
        "melee" => Some(row(scale::AD, need::MELEE_ONLY)),
        "ranged" => Some(row(scale::AD, need::RANGED_ONLY)),
        "antiheal" => Some(row(scale::ANTI_HEAL, 0)),
        _ => None,
    }
}

fn run_synthetic(champion: &str, cards: &[&str], ctx: Option<&GameContext>) -> Coaching {
    let sd = sd_with(cards, &[champion]);
    let offers: Vec<i64> = (1..=cards.len() as i64).collect();
    coach_with(
        &CoachInput {
            offers: &offers,
            cards: offers.len(),
            sd: &sd,
            champion: id_of(champion),
            ctx,
            items: &[],
            taken: &[],
            screen: 0,
            allies: &[],
        },
        &synthetic,
        &|_, _| None,
    )
}

#[test]
fn a_melee_only_card_is_c_on_a_ranged_champion() {
    let a = run_synthetic("Jinx", &["melee"], None);
    assert_eq!(a.cards[0].grade, Some(Grade::C));
    assert_eq!(a.cards[0].reasons[0], Why::WrongReach(Reach::Melee));
    let b = run_synthetic("Garen", &["ranged"], None);
    assert_eq!(b.cards[0].grade, Some(Grade::C));
    assert_eq!(b.cards[0].reasons[0], Why::WrongReach(Reach::Ranged));
    // The right range has no cut.
    let c = run_synthetic("Garen", &["melee"], None);
    assert!(c.cards[0].score > b.cards[0].score);
}

#[test]
fn enemy_healers_raise_an_anti_heal_card() {
    let calm = run_synthetic("Jinx", &["antiheal"], None).cards[0].score;
    let healers = ctx_with(|g| g.healers = vec![101, 102]).unwrap();
    let a = run_synthetic("Jinx", &["antiheal"], Some(&healers));
    assert!(a.cards[0].score > calm);
    assert_eq!(a.cards[0].reasons[0], Why::VsHealers(2));
    // Less when your team cuts healing already.
    let owned = ctx_with(|g| {
        g.healers = vec![101, 102];
        g.anti_heal = 2;
    })
    .unwrap();
    let b = run_synthetic("Jinx", &["antiheal"], Some(&owned));
    assert!(b.cards[0].score < a.cards[0].score && b.cards[0].score > calm);
}

// Fallback and unknown input.

#[test]
fn an_unknown_champion_gets_letters_from_its_roles() {
    let mut sd = sd_with(&["ARAM_Zealot", "ARAM_WitchfulThinking"], &[]);
    sd.champions.insert(
        990_001,
        Champion {
            id: 990_001,
            name: "Newcomer".into(),
            alias: "Newcomer".into(),
            icon: String::new(),
        },
    );
    sd.roles.insert(990_001, vec!["marksman".into()]);
    let a = coach(&CoachInput {
        offers: &[1, 2],
        cards: 2,
        sd: &sd,
        champion: 990_001,
        ctx: None,
        items: &[],
        taken: &[],
        screen: 0,
        allies: &[],
    });
    assert!(a.cards.iter().all(|c| c.grade.is_some()));
    assert!(a.cards[0].score > a.cards[1].score);
    // A champion with no row and no role still gets letters.
    let b = coach(&CoachInput {
        offers: &[1, 2],
        cards: 2,
        sd: &sd,
        champion: 990_002,
        ctx: None,
        items: &[],
        taken: &[],
        screen: 0,
        allies: &[],
    });
    assert!(b.cards.iter().all(|c| c.grade.is_some()));
}

#[test]
fn a_champion_is_found_by_id_when_the_alias_is_missing() {
    let sd = sd_with(&["ARAM_Deft"], &[]);
    let a = coach(&CoachInput {
        offers: &[1],
        cards: 1,
        sd: &sd,
        champion: id_of("Veigar"),
        ctx: None,
        items: &[],
        taken: &[],
        screen: 0,
        allies: &[],
    });
    assert_eq!(a.cards[0].reasons[0], Why::Lacks(Trait::Autos));
}

#[test]
fn a_card_without_a_row_has_no_letter_and_stops_the_verdict() {
    let mut sd = sd_with(&["ARAM_Zealot", "NotACard"], &["Jinx"]);
    sd.augments.remove(&3);
    let a = coach(&CoachInput {
        offers: &[1, 2, 999],
        cards: 3,
        sd: &sd,
        champion: id_of("Jinx"),
        ctx: None,
        items: &[],
        taken: &[],
        screen: 0,
        allies: &[],
    });
    assert_eq!(a.cards.len(), 3);
    assert!(a.cards[0].grade.is_some());
    assert_eq!(a.cards[1].grade, None);
    assert!(a.cards[1].reasons.is_empty());
    assert_eq!(a.cards[2].grade, None);
    // The card without a letter may be the best one.
    assert_eq!(a.verdict, None);
}

// Letters and verdicts.

#[test]
fn a_strong_fit_that_leads_is_s_and_the_same_card_twice_is_not() {
    let c = Case::new("Jinx", &["BigShot", "ARAM_WitchfulThinking", "LichBrain"]);
    assert_eq!(c.grade("BigShot"), Grade::S);
    let twice = sd_with(&["BigShot"], &["Jinx"]);
    let a = coach(&CoachInput {
        offers: &[1, 1],
        cards: 2,
        sd: &twice,
        champion: id_of("Jinx"),
        ctx: None,
        items: &[],
        taken: &[],
        screen: 0,
        allies: &[],
    });
    assert_eq!(a.cards[0].grade, Some(Grade::A));
    assert_eq!(a.cards[1].grade, Some(Grade::A));
    assert_eq!(a.verdict, Some(Verdict::CloseCall(1, 1)));
}

#[test]
fn a_partly_read_screen_has_letters_but_no_s_and_no_verdict() {
    let sd = sd_with(
        &["BigShot", "LichBrain", "ARAM_WitchfulThinking", "NotACard"],
        &["Jinx"],
    );
    let run = |offers: &[i64]| {
        coach(&CoachInput {
            offers,
            cards: 3,
            sd: &sd,
            champion: id_of("Jinx"),
            ctx: None,
            items: &[],
            taken: &[],
            screen: 0,
            allies: &[],
        })
    };
    let letters = |a: &Coaching| a.cards.iter().map(|c| c.grade).collect::<Vec<_>>();
    // Two of three cards: BigShot would be an S and the one to keep.
    let part = run(&[1, 2]);
    assert_eq!(letters(&part), [Some(Grade::A), Some(Grade::C)]);
    assert_eq!(part.verdict, None);
    // Two weak cards say nothing about the third.
    assert_eq!(run(&[2, 3]).verdict, None);
    // The third card is read, but it has no row.
    let unknown = run(&[1, 2, 4]);
    assert_eq!(letters(&unknown), [Some(Grade::A), Some(Grade::C), None]);
    assert_eq!(unknown.verdict, None);
    // The last card is read: all is back.
    let whole = run(&[1, 2, 3]);
    assert_eq!(
        letters(&whole),
        [Some(Grade::S), Some(Grade::C), Some(Grade::C)]
    );
    assert_eq!(whole.verdict, Some(Verdict::KeepOne(1)));
}

#[test]
fn the_verdict_names_a_clear_best() {
    let a = Case::new("Jinx", &["ARAM_WitchfulThinking", "BigShot", "Fortified"]).run();
    assert_eq!(a.cards[2].grade, Some(Grade::B));
    assert_eq!(a.verdict, Some(Verdict::ClearBest(2)));
}

#[test]
fn one_good_card_and_only_weak_others_give_the_keep_verdict() {
    // An S beside two C cards: keep it, reroll the others.
    let a = Case::new("Jinx", &["ARAM_WitchfulThinking", "BigShot", "LichBrain"]).run();
    let grades: Vec<Option<Grade>> = a.cards.iter().map(|c| c.grade).collect();
    assert_eq!(grades, [Some(Grade::C), Some(Grade::S), Some(Grade::C)]);
    assert_eq!(a.verdict, Some(Verdict::KeepOne(2)));
    // An A beside C cards too.
    let b = Case::new(
        "Lux",
        &["ARAM_BluntForce", "ARAM_WitchfulThinking", "ARAM_Deft"],
    )
    .run();
    assert_eq!(b.cards[1].grade, Some(Grade::A));
    assert_eq!(b.verdict, Some(Verdict::KeepOne(2)));
    // Two good cards are no keep verdict.
    let c = Case::new("Jinx", &["ARAM_Zealot", "BigShot", "LichBrain"]).run();
    assert_eq!(c.cards[0].grade, Some(Grade::A));
    assert!(!matches!(c.verdict, Some(Verdict::KeepOne(_))), "{c:?}");
    // One card alone is no keep verdict either.
    let one = Case::new("Jinx", &["BigShot"]).run();
    assert_eq!(one.verdict, Some(Verdict::ClearBest(1)));
}

#[test]
fn the_verdict_names_a_close_call_best_first() {
    let a = Case::old("Ezreal", &["ARAM_BreadAndJam", "ARAM_BreadAndButter"]).run();
    let (s0, s1) = (a.cards[0].score, a.cards[1].score);
    assert!((s0 - s1).abs() < CLEAR_LEAD, "{s0} {s1}");
    let best = if s1 > s0 { 2 } else { 1 };
    let other = 3 - best;
    assert_eq!(a.verdict, Some(Verdict::CloseCall(best, other)));
}

#[test]
fn all_weak_cards_give_the_reroll_verdict() {
    let a = Case::new("Lux", &["ARAM_BluntForce", "ARAM_Deft", "ARAM_Zealot"]).run();
    assert!(a.cards.iter().all(|c| c.grade == Some(Grade::C)), "{a:?}");
    assert_eq!(a.verdict, Some(Verdict::AllWeak));
}

#[test]
fn no_offer_gives_no_verdict_and_one_card_is_a_clear_best_unless_weak() {
    let none = Case::new("Jinx", &[]).run();
    assert!(none.cards.is_empty() && none.verdict.is_none());
    let one = Case::new("Jinx", &["ARAM_Zealot"]).run();
    assert_eq!(one.verdict, Some(Verdict::ClearBest(1)));
    let weak = Case::new("Lux", &["ARAM_BluntForce"]).run();
    assert_eq!(weak.verdict, Some(Verdict::AllWeak));
}

#[test]
fn the_order_of_the_offers_stays_and_reasons_are_at_most_two() {
    let c = Case::new("Jinx", &["LichBrain", "BigShot", "Fortified", "KingMe"]);
    let a = c.run();
    assert_eq!(
        a.cards.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert!(a.cards.iter().all(|c| c.reasons.len() <= MAX_REASONS));
}

#[test]
fn a_good_letter_shows_a_good_reason_first_and_a_c_a_bad_one() {
    let good = Case::new("Jinx", &["BigShot"]).reasons("BigShot");
    assert!(
        matches!(good[0], Why::Uses(_) | Why::Damage(_) | Why::Strong),
        "{good:?}"
    );
    let bad = Case::new("Veigar", &["ARAM_Zealot"]).reasons("ARAM_Zealot");
    assert!(
        matches!(bad[0], Why::Lacks(_) | Why::WrongDamage(_)),
        "{bad:?}"
    );
}

#[test]
fn every_table_champion_gets_a_letter_for_every_card() {
    let apis: Vec<&str> = cards::CARDS.iter().map(|c| c.api).collect();
    let names: Vec<&str> = champs::CHAMPS.iter().map(|c| c.alias).collect();
    let sd = sd_with(&apis, &names);
    let offers: Vec<i64> = (1..=apis.len() as i64).collect();
    for t in champs::CHAMPS {
        for &id in &offers {
            let a = coach(&CoachInput {
                offers: &[id],
                cards: 1,
                sd: &sd,
                champion: t.id,
                ctx: None,
                items: &[],
                taken: &[],
                screen: 2,
                allies: &[],
            });
            assert!(
                a.cards[0].grade.is_some(),
                "{} {}",
                t.alias,
                apis[id as usize - 1]
            );
        }
    }
}

#[test]
fn the_coach_source_names_no_rate() {
    let src = [
        include_str!("kiwi_coach.rs"),
        include_str!("kiwi_cards.rs"),
        include_str!("kiwi_champs.rs"),
    ]
    .concat();
    // The words are built here, so this test does not match itself.
    for word in [
        ["win", "_rate"].concat(),
        ["win", "rate"].concat(),
        ["pick", "_rate"].concat(),
        ["ti", "er"].concat(),
        ["place", "ment"].concat(),
        ["ga", "mes"].concat(),
    ] {
        assert!(
            !src.to_lowercase().contains(&word),
            "the coach names {word}"
        );
    }
}

#[test]
fn a_plain_stacks_card_says_early_on_the_first_screen() {
    let mut c = Case::old("Jinx", &["ARAM_StackosaurusRex"]);
    c.screen = 1;
    assert_eq!(c.reasons("ARAM_StackosaurusRex")[0], Why::Early);
    c.screen = 4;
    assert_eq!(c.reasons("ARAM_StackosaurusRex")[0], Why::Late);
}

#[test]
fn a_tank_is_not_told_that_the_team_has_no_front_line() {
    let mut c = Case::new("Malphite", &["Fortified"]);
    let base = c.score("Fortified");
    c.allies = vec!["Lux", "Zed", "Ezreal", "Soraka"];
    assert_eq!(c.score("Fortified"), base);
    assert!(!c.reasons("Fortified").contains(&Why::NoFront));
}

/// The value of a trait of a champion, 0 to 3. Reach traits are 3 for the matching reach.
fn trait_value(t: &Traits, tr: Trait) -> u8 {
    match tr {
        Trait::Autos => t.autos,
        Trait::Spells => t.spells,
        Trait::OnHit => t.on_hit,
        Trait::Crit => t.crit,
        Trait::Haste => t.haste,
        Trait::Tank => t.tank,
        Trait::SelfHeal => t.self_heal,
        Trait::AllyAid => t.ally_aid,
        Trait::Dash => t.dash,
        Trait::HardCc => t.hard_cc,
        Trait::Dot => t.dot,
        Trait::Poke => t.poke,
        Trait::Ult => t.ult,
        Trait::Stacker => t.stacker,
        // Mana is 0 to 2: "uses" means hungry, "lacks" means none.
        Trait::Mana => [0, 1, 3][usize::from(t.mana.min(2))],
        Trait::Melee => 3 * u8::from(t.reach == Reach::Melee),
        Trait::Ranged => 3 * u8::from(t.reach == Reach::Ranged),
        Trait::Burst => t.burst,
        Trait::Terrain => t.terrain,
        Trait::Channel => t.channel,
        Trait::Spin => t.spin,
        Trait::Slow => t.slow,
        // The traits table has no column for these. Only the fit table names them.
        Trait::Summons | Trait::Area => 0,
    }
}

/// Only the old path: the reasons of the fit table come from the game texts, not from the traits
/// table that this test checks them against.
#[test]
fn a_reason_names_only_a_trait_that_the_champion_has_or_lacks() {
    let apis: Vec<&str> = cards::CARDS.iter().map(|c| c.api).collect();
    let names: Vec<&str> = champs::CHAMPS.iter().map(|c| c.alias).collect();
    let sd = sd_with(&apis, &names);
    for t in champs::CHAMPS {
        for id in 1..=apis.len() as i64 {
            let a = coach_old(&CoachInput {
                offers: &[id],
                cards: 1,
                sd: &sd,
                champion: t.id,
                ctx: None,
                items: &[],
                taken: &[],
                screen: 2,
                allies: &[],
            });
            let card = apis[id as usize - 1];
            for w in &a.cards[0].reasons {
                match *w {
                    Why::Uses(tr) => assert!(trait_value(t, tr) >= 2, "{} {card}: {w:?}", t.alias),
                    Why::Lacks(tr) => assert!(trait_value(t, tr) <= 1, "{} {card}: {w:?}", t.alias),
                    _ => {}
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The fit table.

use super::kiwi_fit;

fn real(champion: &str, cards: &[&str]) -> Vec<(Grade, Vec<Why>)> {
    Case::new(champion, cards)
        .run()
        .cards
        .into_iter()
        .map(|c| (c.grade.unwrap(), c.reasons))
        .collect()
}

#[test]
fn with_no_context_the_letter_is_the_letter_of_the_table() {
    let sample = [
        ("Ezreal", "ARAM_MagicMissile"),
        ("Ezreal", "ARAM_Goliath"),
        ("Malphite", "ARAM_Cruelty"),
        ("Jinx", "ARAM_Erosion"),
        ("Rumble", "Terraind"),
        ("Soraka", "ARAM_BluntForce"),
        ("Garen", "ARAM_BangBang"),
        ("Lux", "ARAM_Archmage"),
    ];
    for (champ, api) in sample {
        let (want, why) = kiwi_fit::fit(champ, api).unwrap_or_else(|| panic!("{champ} {api}"));
        let c = Case::new(champ, &[api]).run();
        let got = c.cards[0].grade.unwrap();
        // One card alone is a clear best: an S stays S. With a rival it could show as A.
        assert_eq!(got, want, "{champ} {api}");
        assert_eq!(c.cards[0].reasons[0], why.into(), "{champ} {api}");
    }
    // An S without the lead shows as A.
    let two = real("Ezreal", &["ARAM_MagicMissile", "ARAM_MagicMissile"]);
    assert!(two.iter().all(|(g, _)| *g != Grade::S));
}

#[test]
fn every_table_letter_comes_back_with_no_context() {
    // Each real pair alone: the letter is the table letter, so a table C is never an A.
    let champs = ["Ezreal", "Malphite", "Jinx", "Rumble", "Soraka"];
    for champ in champs {
        for api in kiwi_fit::APIS {
            let (want, _) = kiwi_fit::fit(champ, api).unwrap();
            let got = Case::new(champ, &[api]).grade(api);
            assert_eq!(got, want, "{champ} {api}");
        }
    }
}

#[test]
fn rumble_with_terraind_is_c() {
    let r = real("Rumble", &["Terraind"]);
    assert_eq!(r[0].0, Grade::C);
}

#[test]
fn a_crit_item_raises_a_crit_card_on_the_table_path() {
    // A champion with no crit of its own and a crit card.
    let card = "ARAM_ItsCritical";
    let mut c = Case::new("Garen", &[card]);
    let calm = c.score(card);
    c.items = vec![3031, 3046];
    assert!(c.score(card) > calm);
    assert!(c.reasons(card).contains(&Why::Uses(Trait::Crit)));
}

#[test]
fn two_enemy_tanks_raise_a_pen_card_on_the_table_path() {
    let mut c = Case::new("Ezreal", &["ARAM_Erosion"]);
    let calm = c.score("ARAM_Erosion");
    c.ctx = ctx_with(|g| g.tanks = vec![201, 202]);
    assert!(c.score("ARAM_Erosion") > calm);
}

#[test]
fn a_card_that_the_table_does_not_hold_uses_the_old_path() {
    // `synthetic` cards have no row in the fit table: the old fit decides.
    let a = run_synthetic("Jinx", &["melee"], None);
    assert_eq!(a.cards[0].grade, Some(Grade::C));
    assert!(a.cards[0].reasons.contains(&Why::WrongReach(Reach::Melee)));
    // A champion without a table row (no alias) uses the old path too.
    assert!(kiwi_fit::fit("", "ARAM_Erosion").is_none());
}

#[test]
fn a_table_s_without_a_clear_lead_shows_as_a() {
    // Two table S cards of one champion: neither leads by CLEAR_LEAD.
    let mut pairs = Vec::new();
    for api in kiwi_fit::APIS {
        if kiwi_fit::fit("Ezreal", api).is_some_and(|(g, _)| g == Grade::S) {
            pairs.push(*api);
        }
    }
    assert!(pairs.len() >= 2, "{pairs:?}");
    let a = Case::new("Ezreal", &pairs[..2]).run();
    assert!(a.cards.iter().all(|c| c.grade == Some(Grade::A)));
}

#[test]
fn the_summoner_need_costs_a_little_on_the_old_path() {
    const { assert!(SUMMONER < 0) };
}

#[test]
fn a_whole_screen_with_no_context_shows_the_table_letters() {
    let letters = |champ: &str, cards: &[&str]| -> Vec<Grade> {
        real(champ, cards).into_iter().map(|c| c.0).collect()
    };
    assert_eq!(
        letters(
            "Ezreal",
            &["ARAM_MagicMissile", "ARAM_Goliath", "ARAM_ItsCritical"]
        ),
        [Grade::S, Grade::A, Grade::B]
    );
    assert_eq!(
        letters(
            "Malphite",
            &["ARAM_Cruelty", "ARAM_Marksmage", "TakeemDownDownDown"]
        ),
        [Grade::S, Grade::B, Grade::B]
    );
}

// The check of the table by the gates of the cards.

fn gate_facts(api: &str) -> Option<CardFacts> {
    let row = |scales, needs| CardFacts {
        api: "x",
        scales,
        needs,
        dmg: CardDmg::Any,
        power: 1,
        random: false,
    };
    match api {
        "terrain" => Some(row(scale::AP, need::TERRAIN)),
        "spin" => Some(row(scale::AP, need::SPIN)),
        "ap" => Some(row(scale::AP, 0)),
        _ => None,
    }
}

/// The coach line of the first card, with this letter and reason of the table for every card.
fn run_gate(champion: &str, cards: &[&str], taken: usize, fit: (Grade, FitWhy)) -> CardCoach {
    let mut all = cards.to_vec();
    all.extend(std::iter::repeat_n("ap", taken));
    let sd = sd_with(&all, &[champion]);
    let offers: Vec<i64> = (1..=cards.len() as i64).collect();
    let taken: Vec<i64> = (cards.len() as i64 + 1..=all.len() as i64).collect();
    coach_with(
        &CoachInput {
            offers: &offers,
            cards: offers.len(),
            sd: &sd,
            champion: id_of(champion),
            ctx: None,
            items: &[],
            taken: &taken,
            screen: 0,
            allies: &[],
        },
        &gate_facts,
        &|_, _| Some(fit),
    )
    .cards[0]
        .clone()
}

#[test]
fn a_table_s_for_a_card_whose_gate_the_champion_lacks_is_at_most_b() {
    // Jinx makes no terrain: the table letter is cut, and the missing gate shows first.
    let jinx = run_gate(
        "Jinx",
        &["terrain"],
        0,
        (Grade::S, FitWhy::Uses(Trait::Spells)),
    );
    assert_eq!(jinx.grade, Some(Grade::B));
    assert_eq!(jinx.reasons[0], Why::Lacks(Trait::Terrain));
    // Ornn makes terrain: the table letter stays.
    let ornn = run_gate(
        "Ornn",
        &["terrain"],
        0,
        (Grade::S, FitWhy::Uses(Trait::Spells)),
    );
    assert_eq!(ornn.grade, Some(Grade::S));
    assert_eq!(ornn.reasons[0], Why::Uses(Trait::Spells));
    // A letter of B or C stays as it is.
    let c = run_gate(
        "Jinx",
        &["terrain"],
        0,
        (Grade::C, FitWhy::Lacks(Trait::Terrain)),
    );
    assert_eq!(c.grade, Some(Grade::C));
}

#[test]
fn a_table_reason_that_names_the_gate_wins_over_the_trait() {
    // The reader saw spin abilities in the texts of the champion, so the letter stays.
    let a = run_gate("Jinx", &["spin"], 0, (Grade::S, FitWhy::Uses(Trait::Spin)));
    assert_eq!(a.grade, Some(Grade::S));
    assert_eq!(a.reasons[0], Why::Uses(Trait::Spin));
}

#[test]
fn the_context_does_not_lift_a_card_with_a_missing_gate_to_a() {
    // Three taken AP cards add pair points, but the card stays below A.
    let a = run_gate("Jinx", &["terrain"], 3, (Grade::A, FitWhy::Dmg(Dmg::Ap)));
    assert_eq!(a.grade, Some(Grade::B));
    assert_eq!(a.score, A_MIN - 1);
    assert_eq!(a.reasons[0], Why::Lacks(Trait::Terrain));
    // Without the gate the same pairs lift it above B.
    let b = run_gate("Jinx", &["ap"], 3, (Grade::A, FitWhy::Dmg(Dmg::Ap)));
    assert!(b.score >= A_MIN, "{b:?}");
}

// The first reason and the letter.

/// 1 for a reason that speaks for a card, -1 for one that speaks against it, 0 for a neutral one.
fn tone_of(w: Why) -> i32 {
    match w {
        Why::Lacks(_) | Why::WrongDamage(_) | Why::WrongReach(_) | Why::Hard | Why::Late => -1,
        Why::General | Why::Random | Why::Econ => 0,
        _ => 1,
    }
}

#[test]
fn the_first_reason_never_argues_against_the_letter() {
    let tanks = ctx_with(|g| {
        g.tanks = vec![201, 202, 203];
        g.healers = vec![101, 102];
    });
    let fed = ctx_with(|g| {
        g.fed = Some(Fed {
            champion: 238,
            kills: 9,
            deaths: 1,
            assists: 2,
            level: 12,
        })
    });
    let one_sided = ctx_with(|g| g.ap_pct = Some(85));
    let poke = ctx_with(|g| {
        g.foes = ["Xerath", "Ziggs", "Lux"]
            .map(|a| Foe {
                champion: id_of(a),
                ..Foe::default()
            })
            .to_vec()
    });
    let squishy = [id_of("Lux"), id_of("Zed"), id_of("Ezreal"), id_of("Jinx")];
    let card_of = |api: &str| kiwi_fit::APIS.binary_search(&api).unwrap() as i64 + 1;
    let taken = ["ARAM_BluntForce", "ARAM_DoubleTap", "ARAM_Firebrand"].map(card_of);
    // The enemies, the items, the screen, the allies, the cards already taken, and if this context moves letters.
    type Context<'a> = (
        &'a Option<GameContext>,
        &'a [i64],
        u8,
        &'a [i64],
        &'a [i64],
        bool,
    );
    let none = None;
    let contexts: [Context; 12] = [
        (&none, &[], 1, &[], &[], false),
        (&none, &[], 3, &[], &[], true),
        (&none, &[], 4, &[], &[], true),
        (&tanks, &[], 2, &[], &[], true),
        (&fed, &[], 2, &[], &[], true),
        (&one_sided, &[], 2, &[], &[], false),
        (&poke, &[], 2, &[], &[], false),
        (&none, &[1018], 2, &[], &[], false),
        (&none, &AD_ITEMS, 2, &[], &[], true),
        (&none, &AP_ITEMS, 2, &[], &[], true),
        (&none, &[], 2, &[], &taken, true),
        (&tanks, &AD_ITEMS, 4, &squishy, &taken, true),
    ];
    let sd = sd_with(
        kiwi_fit::APIS,
        &champs::CHAMPS.iter().map(|c| c.alias).collect::<Vec<_>>(),
    );
    let run = |champion: i64, card: i64, c: &Context| {
        coach(&CoachInput {
            offers: &[card],
            cards: 1,
            sd: &sd,
            champion,
            ctx: c.0.as_ref(),
            items: c.1,
            taken: c.4,
            screen: c.2,
            allies: c.3,
        })
        .cards
        .remove(0)
    };
    let mut moved = [0; 12];
    let mut wrong = Vec::new();
    for t in champs::CHAMPS {
        for (i, api) in kiwi_fit::APIS.iter().enumerate() {
            let card = i as i64 + 1;
            // Screen 2 with nothing around it: the letter of the table.
            let calm = run(t.id, card, &(&none, &[], 2, &[], &[], false));
            let (table, first) = (calm.grade.unwrap(), calm.reasons.first().copied());
            let mut check = |n: usize, c: &CardCoach| {
                let (g, why) = (c.grade.unwrap(), c.reasons.first().copied());
                let tone = why.map_or(0, tone_of);
                let ok = match g {
                    Grade::S | Grade::A => tone >= 0,
                    Grade::B => true,
                    Grade::C => tone <= 0,
                } && if g < table {
                    // The context raised the letter: a good reason.
                    tone > 0
                } else if g > table && g > Grade::A {
                    tone < 0
                } else {
                    g != table || first.is_none() || why == first
                };
                if !ok {
                    wrong.push(format!(
                        "{n}: {} {api} {table:?} to {g:?}: {why:?}",
                        t.alias
                    ));
                }
                g != table
            };
            check(99, &calm);
            for (n, c) in contexts.iter().enumerate() {
                moved[n] += usize::from(check(n, &run(t.id, card, c)));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} lines, for example {:#?}",
        wrong.len(),
        &wrong[..wrong.len().min(12)]
    );
    for (n, c) in contexts.iter().enumerate() {
        assert!(
            !c.5 || moved[n] > 0,
            "context {n} moved no letter: {moved:?}"
        );
    }
}

#[test]
fn small_reasons_that_move_the_letter_go_before_the_table_reason() {
    let weak = [(1, Why::PairsWith(Stat::Haste)), (1, Why::NoFront)];
    let against = Why::WrongDamage(Dmg::Ad);
    // A C that small points raise to a B.
    let up = pick_reasons(Some((1, against)), &weak, 3, Grade::B);
    assert_eq!(up[0], weak[0].1, "{up:?}");
    // The points came without a reason: the row shows no reason and not the one of the C.
    let none = pick_reasons(Some((1, against)), &[], 3, Grade::B);
    assert_eq!(none, []);
    // The same card as a B of the table keeps its reason.
    let same = pick_reasons(Some((4, against)), &[], 4, Grade::B);
    assert_eq!(same, [against]);
}
