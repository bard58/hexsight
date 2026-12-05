//! Hexsight's own tags for Mayhem cards, by `augmentNameId`.
//!
//! This is a hand-checked table, not statistics. `tools/kiwi_tags.py` makes the first
//! draft from the public text of the cards, and a person reviews every line. A card
//! that is not here falls back to its kinds (`Kinds` of the static data).
//!
//! A tag says what the card works with. `AP` and `AD` mean the card pays off for that
//! damage type only. A card that serves both types has neither tag.

pub const AP: u32 = 1 << 0;
pub const AD: u32 = 1 << 1;
pub const ATTACK_SPEED: u32 = 1 << 2;
pub const ON_HIT: u32 = 1 << 3;
pub const CRIT: u32 = 1 << 4;
pub const HASTE: u32 = 1 << 5;
pub const TANK: u32 = 1 << 6;
pub const HEAL: u32 = 1 << 7;
pub const SHIELD: u32 = 1 << 8;
pub const MOVE: u32 = 1 << 9;
pub const MELEE_ONLY: u32 = 1 << 10;
pub const RANGED_ONLY: u32 = 1 << 11;
pub const SNOWBALL: u32 = 1 << 12;
pub const RANDOM: u32 = 1 << 13;

/// Cards that left the game list. A key here may be missing from the data.
pub const RETIRED: &[&str] = &[];

/// The reviewed tags. The first draft came from the card texts of 2026-12-05.
pub const RULES: &[(&str, u32)] = &[
    // Ability power.
    ("ARAM_BigBrain", AP | SHIELD),
    ("ARAM_Eureka", AP | HASTE),
    ("ARAM_Firebrand", AP),
    ("ARAM_Firefox", AP | MOVE),
    ("ARAM_InfernalConduit", AP | HASTE),
    ("ARAM_Marksmage", AP | ON_HIT),
    ("ARAM_PhenomenalEvil", AP | SNOWBALL),
    ("ARAM_SlimeTime", AP | HEAL),
    ("ARAM_WitchfulThinking", AP),
    ("BiggestSnowballEver", AP | HASTE),
    ("CrimsonCobalt", AP),
    ("DoubleTime", AP),
    ("LichBrain", AP),
    ("NoManaNoProblem", AP),
    ("PressureCooker", AP | SNOWBALL),
    ("TakeemDownDownDown", AP | SNOWBALL),
    ("Terraind", AP),
    ("Twinfire", AP),
    ("Upgrade_Stormsurge", AP),
    // Attack damage.
    ("ARAM_BluntForce", AD),
    ("ARAM_DrawYourSword", AD | RANGED_ONLY),
    ("ARAM_Earthwake", AD),
    ("ARAM_HeavyHitter", AD | TANK | ON_HIT),
    ("ARAM_OkBoomerang", AD),
    ("BEES", AD | SNOWBALL),
    ("BigShot", AD | CRIT),
    ("EndlessDecimation", AD | HEAL),
    ("HandsOffTheTalent", AD | ON_HIT | RANGED_ONLY),
    ("SapMagic", AD | HEAL | ON_HIT),
    // Attack speed, on-hit and critical strike.
    ("ARAM_Deft", ATTACK_SPEED),
    ("ARAM_DualWield", ATTACK_SPEED),
    ("ARAM_GetExcited", ATTACK_SPEED),
    ("ARAM_ItsCritical", CRIT),
    ("ARAM_JeweledGauntlet", CRIT),
    ("ARAM_LightemUp", ON_HIT),
    ("CriticalRhythm", ATTACK_SPEED | CRIT | SNOWBALL),
    ("FlowOfSpirit", ATTACK_SPEED),
    ("JeweledBracelet", CRIT),
    ("TheBoomAndTheBass", ON_HIT | MOVE),
    ("TickleMonster", ATTACK_SPEED | ON_HIT),
    // Ability haste.
    ("ARAM_BreadAndButter", HASTE),
    ("ARAM_BreadAndCheese", HASTE),
    ("ARAM_BreadAndJam", HASTE),
    ("ARAM_Dashing", HASTE),
    ("ARAM_Recursion", HASTE),
    ("ARAM_SpinToWin", HASTE),
    ("InfiniteRecursion", HASTE | SNOWBALL),
    ("UltimateRecursion", HASTE),
    // Tank.
    ("ARAM_CelestialBody", TANK),
    ("ARAM_Goliath", TANK),
    ("ARAM_Impassable", TANK),
    ("ARAM_MindtoMatter", TANK),
    ("ARAM_TankEngine", TANK | SNOWBALL),
    ("ArmoredImpact", TANK | ON_HIT),
    ("GiftoftheDrowned", TANK),
    ("PinCushion", TANK),
    ("TitansPulse", TANK),
    // Heal and shield.
    ("ARAM_AllForYou", HEAL | SHIELD),
    ("ARAM_CourageoftheColossus", SHIELD),
    ("ARAM_FirstAidKit", HEAL),
    ("ARAM_MountainSoul", SHIELD),
    ("ARAM_OceanSoul", HEAL),
    ("ARAM_Overflow", HEAL | SHIELD),
    ("BlueBarrier", SHIELD),
    ("EmpyreanPromise", HEAL | SHIELD),
    ("EnchantingButterflies", HEAL | SHIELD),
    ("GroupHug", HEAL | SHIELD),
    ("MercysStrike", HEAL | SHIELD | ON_HIT),
    ("NatureIsHealing", HEAL),
    ("Salvation", HEAL),
    ("Sonata", HEAL | SHIELD),
    ("Sound_Barrier", SHIELD | MOVE),
    // Speed and snowball.
    ("ARAM_ShadowRunner", MOVE),
    ("ARAM_StackosaurusRex", SNOWBALL),
    ("Quest_Sneakerhead", MOVE | SNOWBALL),
    ("ThirdTimesTheHarm", SNOWBALL),
    ("WeaponOfDestiny", SNOWBALL),
    // A random reward.
    ("ARAM_OmniSoul", RANDOM),
    ("ARAM_PandorasBox", RANDOM),
    ("ARAM_TransmuteChaos", RANDOM),
    ("ARAM_TransmuteGold", RANDOM),
    ("ARAM_TransmutePrismatic", RANDOM),
    ("KingMe", RANDOM),
];

/// The tags of a card, or `None` when the table has no entry for it.
pub fn tags(api: &str) -> Option<u32> {
    RULES.iter().find(|(k, _)| *k == api).map(|(_, t)| *t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn no_key_appears_twice() {
        let mut seen = HashSet::new();
        for (k, _) in RULES {
            assert!(seen.insert(*k), "duplicate key {k}");
        }
    }

    #[test]
    fn every_key_is_in_the_list_of_cards_or_retired() {
        let known: HashSet<&str> = include_str!("../../tests/fixtures/kiwi-api-ids.txt")
            .lines()
            .collect();
        assert_eq!(known.len(), 243);
        for (k, _) in RULES {
            assert!(
                known.contains(k) || RETIRED.contains(k),
                "{k} is not a KIWI card"
            );
        }
    }

    #[test]
    fn a_card_has_no_both_damage_types_and_a_range_tag_is_alone() {
        for (k, t) in RULES {
            assert!(t & (AP | AD) != AP | AD, "{k} has both damage types");
            assert!(
                t & (MELEE_ONLY | RANGED_ONLY) != MELEE_ONLY | RANGED_ONLY,
                "{k} has both ranges"
            );
        }
    }

    #[test]
    fn lookup_finds_a_card_and_misses_an_unknown_one() {
        assert_eq!(tags("ARAM_Deft"), Some(ATTACK_SPEED));
        assert_eq!(tags("ARAM_Nothing"), None);
    }
}
