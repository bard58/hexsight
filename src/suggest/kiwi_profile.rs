//! The profile of your champion for the card grade: its damage type, its range and its role.
//!
//! It reads the roles of the champion summary and a short hand-written list of exceptions.
//! The damage share of the champion (`ChampStats.magic_share`) is a fallback only. It is a
//! share of damage, not a rate. No other number of the statistics enters here.

use crate::model::StaticData;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dmg {
    Ap,
    Ad,
    #[default]
    Mixed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reach {
    Melee,
    Ranged,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub dmg: Dmg,
    pub reach: Reach,
    /// A tank or a fighter: the front line.
    pub front: bool,
    pub support: bool,
}

/// Champions whose roles do not tell the damage type, by alias.
const DAMAGE: &[(&str, Dmg)] = &[
    ("Akali", Dmg::Ap),
    ("Diana", Dmg::Ap),
    ("Ekko", Dmg::Ap),
    ("Evelynn", Dmg::Ap),
    ("Fizz", Dmg::Ap),
    ("Gragas", Dmg::Ap),
    ("Kayle", Dmg::Ap),
    ("Katarina", Dmg::Ap),
    ("KogMaw", Dmg::Ap),
    ("Mordekaiser", Dmg::Ap),
    ("Rumble", Dmg::Ap),
    ("Singed", Dmg::Ap),
    ("Sylas", Dmg::Ap),
    ("Teemo", Dmg::Ap),
    ("Corki", Dmg::Mixed),
    ("Ezreal", Dmg::Mixed),
    ("Jayce", Dmg::Mixed),
    ("Kaisa", Dmg::Mixed),
    ("Pyke", Dmg::Ad),
    ("Senna", Dmg::Ad),
];

/// Champions whose roles do not tell the range, by alias.
const REACH: &[(&str, Reach)] = &[
    ("Quinn", Reach::Ranged),
    ("Urgot", Reach::Ranged),
    ("Kennen", Reach::Ranged),
    ("Teemo", Reach::Ranged),
    ("Gnar", Reach::Unknown),
    ("Jayce", Reach::Unknown),
    ("Elise", Reach::Unknown),
    ("Nidalee", Reach::Unknown),
    ("Vladimir", Reach::Melee),
    ("Singed", Reach::Melee),
    ("Rumble", Reach::Melee),
    ("Amumu", Reach::Melee),
];

fn listed<T: Copy>(list: &[(&str, T)], alias: &str) -> Option<T> {
    list.iter()
        .find(|(a, _)| a.eq_ignore_ascii_case(alias))
        .map(|(_, v)| *v)
}

impl Profile {
    /// The profile of a champion. `magic_share` is the fallback for the damage type.
    pub fn of(sd: &StaticData, champion: i64, magic_share: Option<f32>) -> Profile {
        let roles: &[String] = sd.roles.get(&champion).map_or(&[], Vec::as_slice);
        let has = |r: &str| roles.iter().any(|x| x == r);
        let first = roles.first().map(String::as_str);
        let alias = sd.champions.get(&champion).map_or("", |c| c.alias.as_str());

        let dmg = listed(DAMAGE, alias).unwrap_or(match first {
            Some("mage") => Dmg::Ap,
            Some("marksman" | "fighter") => Dmg::Ad,
            Some("tank") => Dmg::Mixed,
            _ => match magic_share {
                Some(m) if m >= 0.6 => Dmg::Ap,
                Some(m) if m <= 0.4 => Dmg::Ad,
                _ => Dmg::Mixed,
            },
        });
        let reach = listed(REACH, alias).unwrap_or(match first {
            Some("marksman" | "mage") => Reach::Ranged,
            Some("fighter" | "tank" | "assassin") => Reach::Melee,
            Some("support") if has("tank") => Reach::Melee,
            Some("support") if has("mage") || has("marksman") => Reach::Ranged,
            _ => Reach::Unknown,
        });
        Profile {
            dmg,
            reach,
            front: has("tank") || has("fighter"),
            support: has("support"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Champion;

    fn sd_of(list: &[(i64, &str, &[&str])]) -> StaticData {
        let mut sd = StaticData::default();
        for (id, alias, roles) in list {
            sd.champions.insert(
                *id,
                Champion {
                    id: *id,
                    name: alias.to_string(),
                    alias: alias.to_string(),
                    icon: String::new(),
                },
            );
            sd.roles
                .insert(*id, roles.iter().map(|r| r.to_string()).collect());
        }
        sd
    }

    #[test]
    fn roles_give_the_damage_type_and_the_range() {
        let sd = sd_of(&[
            (1, "Lux", &["mage", "support"]),
            (2, "Jinx", &["marksman"]),
            (3, "Garen", &["fighter", "tank"]),
        ]);
        let lux = Profile::of(&sd, 1, None);
        assert_eq!((lux.dmg, lux.reach), (Dmg::Ap, Reach::Ranged));
        assert!(lux.support && !lux.front);
        let jinx = Profile::of(&sd, 2, None);
        assert_eq!((jinx.dmg, jinx.reach), (Dmg::Ad, Reach::Ranged));
        let garen = Profile::of(&sd, 3, None);
        assert_eq!((garen.dmg, garen.reach), (Dmg::Ad, Reach::Melee));
        assert!(garen.front);
    }

    #[test]
    fn the_exception_list_beats_the_role() {
        let sd = sd_of(&[(4, "Akali", &["assassin"]), (5, "KogMaw", &["marksman"])]);
        assert_eq!(Profile::of(&sd, 4, Some(0.1)).dmg, Dmg::Ap);
        assert_eq!(Profile::of(&sd, 5, None).dmg, Dmg::Ap);
        assert_eq!(Profile::of(&sd, 5, None).reach, Reach::Ranged);
    }

    #[test]
    fn the_damage_share_is_a_fallback_only() {
        let sd = sd_of(&[(6, "Zed", &["assassin"]), (7, "Lux", &["mage"])]);
        assert_eq!(Profile::of(&sd, 6, Some(0.8)).dmg, Dmg::Ap);
        assert_eq!(Profile::of(&sd, 6, Some(0.1)).dmg, Dmg::Ad);
        assert_eq!(Profile::of(&sd, 6, Some(0.5)).dmg, Dmg::Mixed);
        assert_eq!(Profile::of(&sd, 6, None).dmg, Dmg::Mixed);
        // A role that is clear wins over the share.
        assert_eq!(Profile::of(&sd, 7, Some(0.1)).dmg, Dmg::Ap);
    }

    #[test]
    fn an_unknown_champion_is_neutral() {
        let p = Profile::of(&StaticData::default(), 99, None);
        assert_eq!(p, Profile::default());
    }
}
