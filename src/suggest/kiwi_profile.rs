//! The profile of a champion from its roles: its damage type, its range and its role. The coach
//! uses it for a champion without a row in the traits table, and the team mix hint of champ select
//! uses it for each champion of your team.
//!
//! It reads the roles of the champion summary and a short hand-written list of exceptions.
//! The damage share of the champion (`ChampStats.magic_share`) is a fallback only. It is a
//! share of damage, not a rate. No other number of the statistics enters here.

use crate::model::StaticData;
use std::collections::HashMap;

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

/// What your own team lacks in champ select: counts of the champions that give AP, give AD or
/// stand in front. A champion with a mixed or unknown damage type counts for neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gaps {
    pub ap: u8,
    pub ad: u8,
    pub front: u8,
    /// How many champions of the team are known (cells without a champion are skipped).
    pub known: u8,
}

/// A team needs this many known champions before a gap is clear. Before that, the team is not
/// formed yet and every count is low.
const MIN_KNOWN: u8 = 4;

impl Gaps {
    fn clear(&self) -> bool {
        self.known >= MIN_KNOWN
    }

    /// Fewer than two AP champions, while the AD side is not thin too.
    pub fn short_ap(&self) -> bool {
        self.clear() && self.ap <= 1 && self.ad > 1
    }

    /// Fewer than two AD champions, while the AP side is not thin too.
    pub fn short_ad(&self) -> bool {
        self.clear() && self.ad <= 1 && self.ap > 1
    }

    /// No tank, and no fighter with the tank role.
    pub fn no_front(&self) -> bool {
        self.clear() && self.front == 0
    }

    #[cfg(test)]
    pub fn any(&self) -> bool {
        self.short_ap() || self.short_ad() || self.no_front()
    }
}

/// What a champion adds to a team with a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    AddsAp,
    AddsAd,
    Front,
}

fn has_tank_role(sd: &StaticData, champion: i64) -> bool {
    sd.roles
        .get(&champion)
        .is_some_and(|r| r.iter().any(|x| x == "tank"))
}

/// The damage and frontline counts of a team. Champion id 0 (an empty cell) is skipped.
/// `shares` holds the magic share of the champions that have one, the fallback of the damage type.
pub fn team_gaps(team: &[i64], sd: &StaticData, shares: &HashMap<i64, f32>) -> Gaps {
    let mut g = Gaps::default();
    for &id in team.iter().filter(|&&id| id > 0) {
        let p = Profile::of(sd, id, shares.get(&id).copied());
        g.known = g.known.saturating_add(1);
        if p.dmg == Dmg::Ap {
            g.ap = g.ap.saturating_add(1);
        }
        if p.dmg == Dmg::Ad {
            g.ad = g.ad.saturating_add(1);
        }
        if has_tank_role(sd, id) {
            g.front = g.front.saturating_add(1);
        }
    }
    g
}

/// The gaps of `gaps` that `champion` fills. It is Hexsight's own rule on roles, not a rate.
pub fn fills(champion: i64, gaps: &Gaps, sd: &StaticData, shares: &HashMap<i64, f32>) -> Vec<Fill> {
    let mut out = Vec::new();
    if champion <= 0 {
        return out;
    }
    let p = Profile::of(sd, champion, shares.get(&champion).copied());
    if gaps.short_ap() && p.dmg == Dmg::Ap {
        out.push(Fill::AddsAp);
    }
    if gaps.short_ad() && p.dmg == Dmg::Ad {
        out.push(Fill::AddsAd);
    }
    if gaps.no_front() && has_tank_role(sd, champion) {
        out.push(Fill::Front);
    }
    out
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

    fn mix_sd() -> StaticData {
        sd_of(&[
            (1, "Jinx", &["marksman"]),
            (2, "Zed", &["assassin"]),
            (3, "Yasuo", &["fighter", "assassin"]),
            (4, "Caitlyn", &["marksman"]),
            (5, "Garen", &["fighter", "tank"]),
            (6, "Lux", &["mage", "support"]),
            (7, "Ahri", &["mage", "assassin"]),
        ])
    }

    #[test]
    fn an_all_ad_team_is_short_of_ap_and_a_mage_fills_it() {
        let sd = mix_sd();
        let none = HashMap::new();
        let g = team_gaps(&[1, 2, 3, 4, 1], &sd, &none);
        assert_eq!((g.ap, g.known), (0, 5));
        assert!(g.short_ap() && !g.short_ad() && g.no_front());
        assert!(fills(6, &g, &sd, &none).contains(&Fill::AddsAp));
        assert!(!fills(1, &g, &sd, &none).contains(&Fill::AddsAp));
        assert_eq!(fills(5, &g, &sd, &none), vec![Fill::Front]);
    }

    #[test]
    fn a_team_with_a_tank_has_no_front_gap() {
        let sd = mix_sd();
        let none = HashMap::new();
        let g = team_gaps(&[1, 2, 5, 4, 1], &sd, &none);
        assert_eq!(g.front, 1);
        assert!(!g.no_front());
        assert!(!fills(5, &g, &sd, &none).contains(&Fill::Front));
    }

    #[test]
    fn empty_cells_are_skipped() {
        let sd = mix_sd();
        let none = HashMap::new();
        let g = team_gaps(&[0, 1, 0, 0, 0], &sd, &none);
        assert_eq!(g.known, 1);
        // One champion is not a team: no gap is clear yet.
        assert!(!g.any());
        assert!(fills(0, &team_gaps(&[1, 2, 3, 4], &sd, &none), &sd, &none).is_empty());
    }

    #[test]
    fn a_balanced_team_gives_no_chip() {
        let sd = mix_sd();
        let none = HashMap::new();
        let g = team_gaps(&[1, 4, 6, 7, 5], &sd, &none);
        assert!(!g.any());
        for id in 1..=7 {
            assert!(fills(id, &g, &sd, &none).is_empty());
        }
    }

    #[test]
    fn the_damage_share_is_a_fallback_for_the_team_count() {
        let sd = sd_of(&[(1, "Jinx", &["marksman"]), (8, "Mystery", &[])]);
        let shares = HashMap::from([(8, 0.9)]);
        let g = team_gaps(&[1, 1, 1, 8], &sd, &shares);
        assert_eq!(g.ap, 1);
    }

    #[test]
    fn the_client_gets_the_same_write_routes_as_before() {
        // M9 only reads the session. A new write call in lcu.rs must change this list on purpose.
        let src = include_str!("../lcu.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        let mut writes: Vec<&str> = code
            .lines()
            .map(str::trim)
            .filter(|l| {
                ["\"POST\"", "\"PUT\"", "\"PATCH\"", "\"DELETE\""]
                    .iter()
                    .any(|m| l.contains(m))
            })
            .collect();
        writes.sort_unstable();
        assert_eq!(
            writes,
            vec![
                "\"POST\",",
                "(\"DELETE\", _) => self",
                "(\"PATCH\", Some(b)) => self",
                "(\"POST\", None) => self",
                "(\"POST\", Some(b)) => self",
                "(\"PUT\", Some(b)) => self",
                "lcu.send(\"PATCH\", GAME_SETTINGS, Some(&body))?;",
                "lcu.send(\"POST\", GAME_SETTINGS_SAVE, None)",
                "lcu.send(\"POST\", route, None)",
            ]
        );
    }
}
