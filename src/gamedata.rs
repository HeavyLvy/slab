//! Every id Minecraft itself has, for each version of [`TARGETS`]: blocks, items, entities,
//! effects, tags, and so on. `ids.txt` is written by `tools/gamedata.py` from Mojang's own data;
//! that script describes its format.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use crate::datapack::{TARGETS, Target};

const TEXT: &str = include_str!("gamedata/ids.txt");

/// Which versions have something: bit `i` is `TARGETS[i]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Versions(u16);

impl Versions {
    pub fn has(self, target: Target) -> bool {
        self.list().contains(&target)
    }

    /// Oldest first.
    pub fn list(self) -> Vec<Target> {
        TARGETS.iter().enumerate().filter(|(i, _)| self.0 & (1 << i) != 0).map(|(_, t)| *t).collect()
    }
}

type Registry = BTreeMap<&'static str, Versions>;

fn registries() -> &'static HashMap<&'static str, Registry> {
    static DATA: OnceLock<HashMap<&'static str, Registry>> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut out: HashMap<&str, Registry> = HashMap::new();
        // the first line names the versions (a test compares them with TARGETS)
        for line in TEXT.lines().skip(1) {
            let mut words = line.split(' ');
            let (Some(registry), Some(digits)) = (words.next(), words.next()) else { continue };
            let have = Versions(digits.bytes().fold(0, |bits, d| bits | 1 << (d - b'0')));
            out.entry(registry).or_default().extend(words.map(|id| (id, have)));
        }
        out
    })
}

/// The versions that have `id` (without `minecraft:`) in `registry`, such as `block` or
/// `tags/entity_type`; `None` when none has.
pub fn versions(registry: &str, id: &str) -> Option<Versions> {
    registries().get(registry)?.get(id).copied()
}

/// Every id of a registry in one version, sorted.
pub fn ids(registry: &str, target: Target) -> impl Iterator<Item = &'static str> {
    registries().get(registry).into_iter().flatten().filter(move |(_, v)| v.has(target)).map(|(id, _)| *id)
}

/// The id (of any version) that `id` is most likely a misspelling of.
pub fn nearest(registry: &str, id: &str) -> Option<&'static str> {
    nearest_of(registries().get(registry)?.keys().copied(), id)
}

/// The word that `word` is most likely meant to be: up to a third of its letters may differ.
pub fn nearest_of<'a>(words: impl Iterator<Item = &'a str>, word: &str) -> Option<&'a str> {
    let most = word.chars().count().div_ceil(3).min(4);
    let has_all_parts = |w: &str| word.split('_').all(|part| w.split('_').any(|p| p == part));
    // else the shortest one with every part of the word: `nether` is `the_nether`
    words.filter_map(|w| Some((edits(w, word), w)).filter(|(n, _)| *n <= most).or_else(|| has_all_parts(w).then_some((100 + w.len(), w)))).min().map(|(_, w)| w)
}

/// How many letters to add, remove, change or swap with their neighbour to get from `a` to `b`.
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 4 {
        return usize::MAX;
    }
    let mut rows = vec![(0..=b.len()).collect::<Vec<usize>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut best = (rows[i - 1][j] + 1).min(row[j - 1] + 1).min(rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            row.push(best);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(v: &str) -> Target {
        Target::parse(v).unwrap()
    }

    #[test]
    fn the_file_is_for_the_versions_slab_builds() {
        let names: Vec<&str> = TARGETS.iter().map(|t| t.name).collect();
        assert_eq!(TEXT.lines().next().unwrap(), format!("versions {}", names.join(" ")), "run tools/gamedata.py");
        for t in TARGETS {
            for (registry, least) in [("block", 1000), ("item", 1200), ("entity_type", 100), ("mob_effect", 30), ("attribute", 25), ("enchantment", 40), ("tags/block", 150), ("loot_table", 1000)] {
                assert!(ids(registry, *t).count() >= least, "{registry} in {t}");
            }
        }
    }

    #[test]
    fn versions_of_ids() {
        assert_eq!(versions("mob_effect", "speed").unwrap().list(), TARGETS);
        assert_eq!(versions("mob_effect", "freezing").unwrap().list(), [target("26.4")]);
        assert!(!versions("particle_type", "item_snowball").unwrap().has(target("26.4")));
        assert_eq!(versions("block", "stnoe"), None);
        assert_eq!(versions("nothing", "stone"), None);
    }

    #[test]
    fn suggestions() {
        assert_eq!(nearest("block", "stnoe"), Some("stone"));
        assert_eq!(nearest("entity_type", "cwo"), Some("cow"));
        assert_eq!(nearest("mob_effect", "frezing"), Some("freezing"));
        assert_eq!(nearest("dimension", "nether"), Some("the_nether"));
        assert_eq!(nearest("entity_type", "helicopter"), None);
    }
}
