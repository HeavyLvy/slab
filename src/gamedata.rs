//! Every id Minecraft itself has, for each version of [`TARGETS`]: blocks, items, entities,
//! effects, tags, and so on. `ids.txt` is written by `tools/gamedata.py` from Mojang's own data;
//! that script describes its format.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use crate::datapack::{TARGETS, Target};

const TEXT: &str = include_str!("gamedata/ids.txt");
const BLOCKS: &str = include_str!("gamedata/blocks.txt");
const COMMANDS: &str = include_str!("gamedata/commands.txt");

/// Which versions have something: bit `i` is `TARGETS[i]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Versions(u16);

impl Versions {
    /// `0234`: the numbers of the versions.
    fn parse(digits: &str) -> Versions {
        Versions(digits.bytes().fold(0, |bits, d| bits | 1 << (d - b'0')))
    }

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
            let have = Versions::parse(digits);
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

/// Whether anything is known about a registry in one version.
pub fn has_registry(registry: &str, target: Target) -> bool {
    ids(registry, target).next().is_some()
}

/// The states of a block (without `minecraft:`) and the values of each. Empty for a block that has
/// none or does not exist.
pub fn block_states(block: &str, target: Target) -> &'static [(&'static str, Vec<&'static str>)] {
    type States = Vec<(&'static str, Vec<&'static str>)>;
    static DATA: OnceLock<Vec<(Versions, States, Vec<&'static str>)>> = OnceLock::new();
    let lines = DATA.get_or_init(|| {
        let mut out = Vec::new();
        for line in BLOCKS.lines() {
            let mut words = line.split(' ');
            let (Some(digits), Some(states)) = (words.next(), words.next()) else { continue };
            let states = states.split(',').filter_map(|s| s.split_once('=')).map(|(k, v)| (k, v.split('|').collect())).collect();
            out.push((Versions::parse(digits), states, words.collect()));
        }
        out
    });
    lines.iter().find(|(v, _, blocks)| v.has(target) && blocks.binary_search(&block).is_ok()).map_or(&[], |(_, states, _)| states)
}

/// A word or an argument of a command, and what can follow it.
#[derive(Debug)]
pub struct Node {
    pub versions: Versions,
    pub name: &'static str,
    /// `None` for a word that is written as it is.
    pub argument: Option<Argument>,
    /// Whether the command can end here.
    pub end: bool,
    /// Goes on like this command; `""` is any command.
    pub goto: Option<&'static str>,
    pub children: Vec<Node>,
}

/// The type of an argument, `integer`, with its settings: `min=1`, `players_only`.
#[derive(Debug)]
pub struct Argument {
    pub kind: &'static str,
    settings: Vec<&'static str>,
}

impl Argument {
    pub fn has(&self, flag: &str) -> bool {
        self.settings.contains(&flag)
    }

    pub fn setting(&self, key: &str) -> Option<&'static str> {
        self.settings.iter().find_map(|s| s.split_once('=').filter(|(k, _)| *k == key)).map(|(_, v)| v)
    }
}

/// The commands a function can use.
pub fn commands() -> &'static [Node] {
    static DATA: OnceLock<Vec<Node>> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut lines = COMMANDS.lines().peekable();
        read_nodes(&mut lines, 0)
    })
}

/// A command by its name.
pub fn command(name: &str) -> Option<&'static Node> {
    commands().iter().find(|n| n.name == name)
}

/// The nodes that are indented by `depth` spaces, with what is under them.
fn read_nodes(lines: &mut std::iter::Peekable<std::str::Lines<'static>>, depth: usize) -> Vec<Node> {
    let mut out = Vec::new();
    while let Some(line) = lines.next_if(|l| l.len() - l.trim_start_matches(' ').len() == depth) {
        let (line, goto) = match line.trim_start().split_once(" ->") {
            Some((line, goto)) => (line, Some(goto.trim())),
            None => (line.trim_start(), None),
        };
        let mut words = line.split(' ');
        let (digits, name) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
        let end = name.ends_with('!');
        let name = name.trim_end_matches('!');
        // `<` and `<=` are words of `execute if score`
        let inside = name.strip_prefix('<').and_then(|n| n.strip_suffix('>')).filter(|n| !n.is_empty());
        let argument = inside.map(|_| Argument { kind: words.next().unwrap_or_default(), settings: words.collect() });
        let name = inside.unwrap_or(name);
        out.push(Node { versions: Versions::parse(digits), name, argument, end, goto, children: read_nodes(lines, depth + 1) });
    }
    out
}

/// Every id of a registry in any version, sorted, and the versions that have it.
pub fn names(registry: &str) -> impl Iterator<Item = (&'static str, Versions)> {
    registries().get(registry).into_iter().flatten().map(|(id, v)| (*id, *v))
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
    fn the_command_tree() {
        let effect = command("effect").unwrap();
        assert_eq!(effect.versions.list(), TARGETS);
        assert_eq!(effect.children.iter().map(|n| (n.name, n.end)).collect::<Vec<_>>(), [("clear", true), ("give", false)]);
        let seconds = effect.children[1].children[0].children[0].children.iter().find(|n| n.name == "seconds").unwrap();
        let a = seconds.argument.as_ref().unwrap();
        assert_eq!((a.kind, a.setting("max"), seconds.end), ("integer", Some("1000000"), true));
        assert_eq!(command("rotate").unwrap().versions.list(), TARGETS[1..]);
        assert!(command("stop").is_none() && command("op").is_none());
        let run = command("execute").unwrap().children.iter().find(|n| n.name == "run").unwrap();
        assert_eq!(run.goto, Some(""));
        let score = &command("execute").unwrap().children.iter().find(|n| n.name == "if").unwrap().children.iter().find(|n| n.name == "score").unwrap().children[0].children[0];
        assert_eq!(score.children.iter().map(|n| n.name).collect::<Vec<_>>(), ["<", "<=", "=", ">", ">=", "matches"]);
        fn count(nodes: &[Node]) -> usize {
            nodes.iter().map(|n| 1 + count(&n.children)).sum()
        }
        assert_eq!(count(commands()), COMMANDS.lines().count());
    }

    #[test]
    fn states_of_blocks() {
        let stairs = block_states("oak_stairs", target("26.4"));
        assert_eq!(stairs.iter().map(|(k, _)| *k).collect::<Vec<_>>(), ["facing", "half", "shape", "waterlogged"]);
        assert!(block_states("stone", target("26.4")).is_empty() && block_states("nothing", target("26.4")).is_empty());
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
