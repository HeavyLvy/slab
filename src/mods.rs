//! The ids of mods. `slab mods FOLDER` reads them from the jars and writes `mods-<version>.txt` next
//! to `Slab.toml`; the checks and the editor read that file, so the mods do not have to be there.
//!
//! A jar has no list of what its code registers, but it has files for nearly everything: the states
//! of each block, a model for each item, names in the language file, and data files for the rest.
//!
//! The file has one line for each registry and namespace:
//!
//! ```text
//! block create andesite_casing cogwheel ..
//! ```

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use crate::datapack::Target;
use crate::unzip::Archive;

/// The registries that are read from mods. Ids of any other are not checked.
const REGISTRIES: &[&str] = &[
    "attribute", "block", "damage_type", "dialog", "dimension", "enchantment", "entity_type", "item", "item_modifier", "loot_table", "mob_effect", "particle_type", "predicate",
    "sound_event", "worldgen/biome", "worldgen/configured_feature", "worldgen/feature", "worldgen/structure", "worldgen/template_pool",
];

/// What the mod loaders bring themselves, which is in no jar of a mod: mostly the shared tags `#c:..`.
const LOADERS: &[&str] = &["c", "fabric", "forge", "neoforge"];

/// The ids of all mods for one version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    /// registry -> namespace -> names
    ids: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
}

/// Registries whose ids a mod can have without a trace in its files. On a server with 83 mods slab
/// knew 91% of the entity types, 98% of the sounds, 81% of the particles and 42% of the attributes,
/// but over 99% of the blocks and items, and all effects, enchantments and data files.
const UNSURE: &[&str] = &["attribute", "entity_type", "particle_type", "sound_event"];

/// What a namespace knows about an id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Yes,
    No,
    /// It is not in the files, but the mod may have it anyway.
    Unlikely,
    /// The mod is there, but nothing says whether the id is.
    Unknown,
}

impl Mods {
    fn add(&mut self, registry: &str, namespace: &str, name: &str) {
        let fine = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.' | '/'));
        if namespace != "minecraft" && fine(namespace) && fine(name) {
            self.ids.entry(registry.to_owned()).or_default().entry(namespace.to_owned()).or_default().insert(name.to_owned());
        }
    }

    pub fn has_namespace(&self, namespace: &str) -> bool {
        LOADERS.contains(&namespace) || self.ids.values().any(|r| r.contains_key(namespace))
    }

    pub fn find(&self, registry: &str, namespace: &str, name: &str) -> Found {
        let known = REGISTRIES.contains(&registry) || registry.starts_with("tags/");
        match self.ids.get(registry).and_then(|r| r.get(namespace)) {
            Some(names) if names.contains(name) => Found::Yes,
            _ if !known || LOADERS.contains(&namespace) => Found::Unknown,
            // names with a `/` are often made for other mods while the game starts
            _ if UNSURE.contains(&registry) || matches!(registry, "block" | "item") && name.contains('/') => Found::Unlikely,
            _ => Found::No,
        }
    }

    /// Every id of a registry: namespace and name.
    pub fn names(&self, registry: &str) -> impl Iterator<Item = (&str, &str)> {
        self.ids.get(registry).into_iter().flatten().flat_map(|(ns, names)| names.iter().map(move |n| (ns.as_str(), n.as_str())))
    }

    pub fn count(&self) -> usize {
        self.ids.values().flatten().map(|(_, names)| names.len()).sum()
    }

    pub fn namespaces(&self) -> usize {
        self.ids.values().flat_map(|r| r.keys()).collect::<BTreeSet<_>>().len()
    }

    pub fn parse(text: &str) -> Mods {
        let mut out = Mods::default();
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let mut words = line.split(' ');
            let (Some(registry), Some(namespace)) = (words.next(), words.next()) else { continue };
            out.ids.entry(registry.to_owned()).or_default().entry(namespace.to_owned()).or_default().extend(words.map(str::to_owned));
        }
        out
    }

    pub fn to_text(&self) -> String {
        let mut out = "# The ids of your mods, written by `slab mods`. Run it again when the mods change.\n".to_owned();
        for (registry, spaces) in &self.ids {
            for (namespace, names) in spaces {
                let _ = writeln!(out, "{registry} {namespace} {}", names.iter().map(String::as_str).collect::<Vec<_>>().join(" "));
            }
        }
        out
    }

    /// Notes what the file `path` of a jar says.
    fn see_file(&mut self, path: &str) {
        let mut parts = path.splitn(4, '/');
        let (Some(root), Some(namespace), Some(folder), Some(rest)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return };
        let Some((name, ending)) = rest.rsplit_once('.') else { return };
        match (root, folder, ending) {
            ("assets", "blockstates", "json") => self.add("block", namespace, name),
            ("assets", "items", "json") => self.add("item", namespace, name),
            ("assets", "models", "json") => {
                if let Some(name) = name.strip_prefix("item/") {
                    self.add("item", namespace, name);
                }
            }
            ("assets", "particles", "json") => self.add("particle_type", namespace, name),
            ("assets", "textures", "png") => {
                if let Some(name) = name.strip_prefix("mob_effect/") {
                    self.add("mob_effect", namespace, name);
                }
            }
            ("data", "tags" | "worldgen", "json") => {
                // `tags/worldgen/biome/is_ocean`, `worldgen/biome/x`, `tags/item/x`
                let deep = usize::from(folder == "tags" && name.starts_with("worldgen/"));
                if let Some((i, _)) = name.match_indices('/').nth(deep) {
                    let registry = format!("{folder}/{}", &name[..i]);
                    if folder == "tags" || REGISTRIES.contains(&registry.as_str()) {
                        self.add(&registry, namespace, &name[i + 1..]);
                    }
                }
            }
            ("data", registry, "json") if REGISTRIES.contains(&registry) => self.add(registry, namespace, name),
            _ => {}
        }
    }

    /// Notes what the keys of a language file say: `block.create.cogwheel`.
    fn see_names(&mut self, keys: &[String]) {
        for key in keys {
            let Some((kind, rest)) = key.split_once('.') else { continue };
            let rest = if kind == "attribute" { rest.strip_prefix("name.").unwrap_or(rest) } else { rest };
            let Some((namespace, name)) = rest.split_once('.') else { continue };
            let registry = match kind {
                "block" => "block",
                "item" => "item",
                "entity" => "entity_type",
                "effect" => "mob_effect",
                "enchantment" => "enchantment",
                "attribute" => "attribute",
                _ => continue,
            };
            // `item.x.y.tooltip` belongs to `x:y`; attributes can have a dot in their name
            if kind == "attribute" || !name.contains('.') {
                self.add(registry, namespace, name);
            }
        }
    }

    fn see_jar(&mut self, jar: &mut Archive, depth: usize) -> Result<(), String> {
        for i in 0..jar.entries.len() {
            let path = jar.entries[i].name.clone();
            self.see_file(&path);
            let mut parts = path.split('/');
            let (root, namespace) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            if root == "assets" && path.ends_with("/lang/en_us.json") {
                self.see_names(&keys(&String::from_utf8_lossy(&jar.contents(i)?)));
            } else if root == "assets" && path == format!("assets/{namespace}/sounds.json") {
                for sound in keys(&String::from_utf8_lossy(&jar.contents(i)?)) {
                    self.add("sound_event", namespace, &sound);
                }
            } else if root == "META-INF" && path.ends_with(".jar") && depth < 4 {
                // the libraries and parts a mod brings with it
                if let Ok(mut inner) = Archive::from_bytes(jar.contents(i)?) {
                    self.see_jar(&mut inner, depth + 1)?;
                }
            }
        }
        Ok(())
    }

    /// Adds the items of blocks: every block has one in most mods, and only some have a model of
    /// their own. Takes out names that are not from a mod: `attribute.name.generic.speed`.
    fn finish(&mut self) {
        let real: BTreeSet<String> = self.ids.iter().filter(|(r, _)| *r != "attribute").flat_map(|(_, spaces)| spaces.keys().cloned()).collect();
        if let Some(attributes) = self.ids.get_mut("attribute") {
            attributes.retain(|ns, _| real.contains(ns));
        }
        let blocks: Vec<(String, String)> = self.names("block").map(|(ns, n)| (ns.to_owned(), n.to_owned())).collect();
        for (namespace, name) in blocks {
            self.add("item", &namespace, &name);
        }
    }
}

/// The keys of a JSON object, without those of the objects in it. Files of mods have comments and
/// commas that JSON does not allow, so this only looks at what it needs.
fn keys(json: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut chars = json.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            '/' if chars.peek() == Some(&'/') => while chars.next().is_some_and(|c| c != '\n') {},
            '"' => {
                let mut text = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            chars.next();
                        }
                        c => text.push(c),
                    }
                }
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                if depth == 1 && chars.peek() == Some(&':') {
                    out.push(text);
                }
            }
            _ => {}
        }
    }
    out
}

/// What [`read`] found.
pub struct Report {
    pub mods: Mods,
    pub jars: usize,
    /// Jars that could not be read, and why.
    pub broken: Vec<(PathBuf, String)>,
}

/// Reads the jars of `paths`: jars, or folders with jars in them.
pub fn read(paths: &[PathBuf]) -> Result<Report, String> {
    let mut jars = Vec::new();
    for path in paths {
        if path.is_dir() {
            let entries = std::fs::read_dir(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            jars.extend(entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "jar" || e == "zip")));
        } else if path.is_file() {
            jars.push(path.clone());
        } else {
            return Err(format!("there is no file or folder {}", path.display()));
        }
    }
    if jars.is_empty() {
        return Err("no jars there".to_owned());
    }
    jars.sort();
    let mut report = Report { mods: Mods::default(), jars: jars.len(), broken: Vec::new() };
    for path in jars {
        if let Err(why) = Archive::open(&path).and_then(|mut jar| report.mods.see_jar(&mut jar, 0)) {
            report.broken.push((path, why));
        }
    }
    report.mods.finish();
    Ok(report)
}

/// `mods-1.21.1.txt`
pub fn file_name(target: Target) -> String {
    format!("mods-{target}.txt")
}

/// The mods of a project, for each version that has a file. The editor asks for them at every key,
/// so a file is only read again when it has changed.
pub fn load(project_dir: &Path) -> Vec<(Target, Arc<Mods>)> {
    type Cache = Mutex<HashMap<PathBuf, (Option<SystemTime>, Arc<Mods>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let mut out = Vec::new();
    for &target in crate::datapack::TARGETS {
        let path = project_dir.join(file_name(target));
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let changed = meta.modified().ok();
        let Ok(mut cache) = CACHE.get_or_init(Mutex::default).lock() else { continue };
        if let Some((time, mods)) = cache.get(&path)
            && *time == changed
            && changed.is_some()
        {
            out.push((target, mods.clone()));
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let mods = Arc::new(Mods::parse(&text));
        cache.insert(path, (changed, mods.clone()));
        out.push((target, mods));
    }
    out
}

/// Ids that are not Minecraft's own.
#[derive(Clone, Copy, Debug, Default)]
pub struct Others<'a> {
    /// Namespaces whose ids are not checked: `uses` of `Slab.toml`.
    pub uses: &'a [String],
    pub mods: &'a [(Target, Arc<Mods>)],
}

impl<'a> Others<'a> {
    pub fn mods_for(&self, target: Target) -> Option<&'a Mods> {
        self.mods.iter().find(|(t, _)| *t == target).map(|(_, m)| m.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A jar with these files.
    fn jar(files: &[(&str, &[u8])]) -> Vec<u8> {
        crate::datapack::zip_bytes(&files.iter().map(|(n, c)| ((*n).to_owned(), c.to_vec())).collect())
    }

    fn ids(m: &Mods, registry: &str) -> Vec<String> {
        m.names(registry).map(|(ns, n)| format!("{ns}:{n}")).collect()
    }

    #[test]
    fn a_jar_says_what_it_has() {
        let inner = jar(&[("assets/part/blockstates/gear.json", b"{}")]);
        let lang = br#"{ // names
            "block.create.cogwheel": "Cogwheel", "block.create.cogwheel.tooltip": "x", "item.create.wrench": "Wr\"ench",
            "entity.create.contraption": "C", "effect.create.dizzy": "D", "attribute.name.create.speed": "S", "itemGroup.create": "no",
            "death.attack.create.crush": "no", "attribute.name.generic.luck": "no",
        }"#;
        let outer = jar(&[
            ("assets/create/blockstates/shaft.json", b"{}"),
            ("assets/create/models/item/goggles.json", b"{}"),
            ("assets/create/models/block/shaft.json", b"{}"),
            ("assets/create/lang/en_us.json", lang),
            ("assets/create/sounds.json", br#"{"cogs":{"sounds":["create:cogs"]},"whistle.low":{}}"#),
            ("assets/create/particles/steam.json", b"{}"),
            ("data/create/enchantment/capacity.json", b"{}"),
            ("data/create/loot_table/blocks/shaft.json", b"{}"),
            ("data/create/tags/item/casing.json", b"{}"),
            ("data/c/tags/worldgen/biome/is_hot.json", b"{}"),
            ("data/create/worldgen/configured_feature/ore.json", b"{}"),
            ("data/create/recipe/shaft.json", b"{}"),
            ("data/minecraft/tags/block/climbable.json", b"{}"),
            ("META-INF/jarjar/part.jar", &inner),
        ]);
        let mut m = Mods::default();
        m.see_jar(&mut Archive::from_bytes(outer).unwrap(), 0).unwrap();
        m.finish();
        assert_eq!(ids(&m, "block"), ["create:cogwheel", "create:shaft", "part:gear"]);
        assert_eq!(ids(&m, "item"), ["create:cogwheel", "create:goggles", "create:shaft", "create:wrench", "part:gear"]);
        assert_eq!((ids(&m, "entity_type"), ids(&m, "mob_effect"), ids(&m, "attribute")), (vec!["create:contraption".into()], vec!["create:dizzy".into()], vec!["create:speed".into()]));
        assert_eq!(ids(&m, "sound_event"), ["create:cogs", "create:whistle.low"]);
        assert_eq!((ids(&m, "enchantment"), ids(&m, "loot_table")), (vec!["create:capacity".into()], vec!["create:blocks/shaft".into()]));
        assert_eq!((ids(&m, "tags/item"), ids(&m, "tags/worldgen/biome")), (vec!["create:casing".into()], vec!["c:is_hot".into()]));
        assert_eq!(ids(&m, "worldgen/configured_feature"), ["create:ore"]);
        assert_eq!(Mods::parse(&m.to_text()), m);
        assert_eq!(m.find("block", "create", "shaft"), Found::Yes);
        assert_eq!(m.find("block", "create", "shfat"), Found::No);
        assert_eq!(m.find("recipe", "create", "shfat"), Found::Unknown);
        assert_eq!((m.find("entity_type", "create", "x"), m.find("item", "create", "other_mod/sign")), (Found::Unlikely, Found::Unlikely));
        assert_eq!(m.find("tags/item", "c", "ingots/iron"), Found::Unknown, "the loader has those");
        assert!(m.has_namespace("part") && !m.has_namespace("minecraft") && !m.has_namespace("other"));
    }
}
