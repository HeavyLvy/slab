//! The files of other data packs, merged into the pack slab builds (`include-pack` under `[build]`
//! in `Slab.toml`).
//!
//! Only the `data/` folder of such a pack is taken. Its `pack.mcmeta` is ignored, because ours
//! describes the merged pack; so are `pack.png` and the other files at the top. Two files at the
//! same path are an error that names both, except function tags
//! (`data/<namespace>/tags/function/<path>.json`, such as `load.json`): their `values` are joined,
//! those of the pack slab built first, then those of the included packs in their order. A joined
//! tag has `"replace": true` when one of its parts has it: `replace` throws away what packs loaded
//! before this one put into the tag (docs/mc/01-datapack-structure.md section 7), and those packs
//! are still loaded before the merged one.

use std::collections::BTreeMap;
use std::fmt;

use super::json::Json;
use super::names::{IdOrTag, ResourceLocation};
use super::pack::{Tag, TagEntry};

/// The data files of another pack, to merge into ours.
#[derive(Clone)]
pub struct IncludedPack {
    /// The pack as `Slab.toml` names it, for messages.
    pub name: String,
    /// path from the top of the pack (`data/..`) -> contents
    files: BTreeMap<String, Vec<u8>>,
}

impl fmt::Debug for IncludedPack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IncludedPack({:?}, {} files)", self.name, self.files.len())
    }
}

/// Keys of `pack.mcmeta` that change what the files of the pack do. Leaving them out would change
/// the pack without a word, so a pack that has one cannot be merged.
const UNMERGEABLE: [&str; 3] = ["overlays", "features", "filter"];

impl IncludedPack {
    /// `files` are all the files of the pack, by their path from its top with `/` between folders.
    pub fn new(name: impl Into<String>, files: impl IntoIterator<Item = (String, Vec<u8>)>) -> Result<IncludedPack, String> {
        let name = name.into();
        let (mut data, mut mcmeta, mut deeper) = (BTreeMap::new(), None, None);
        for (path, bytes) in files {
            check_path(&path).map_err(|why| format!("`{name}` has a file `{path}`, {why}"))?;
            if path == "pack.mcmeta" {
                mcmeta = Some(bytes);
            } else if path.starts_with("data/") {
                data.insert(path, bytes);
            } else if path.ends_with("/pack.mcmeta") && deeper.is_none() {
                deeper = Some(path);
            }
        }
        let Some(mcmeta) = mcmeta else {
            let hint = match deeper {
                Some(p) => format!(": there is one at `{p}`, but the files of a pack have to be at its top"),
                None => String::new(),
            };
            return Err(format!("`{name}` is not a data pack: it has no pack.mcmeta{hint}"));
        };
        let meta = Json::parse(&String::from_utf8_lossy(&mcmeta)).map_err(|e| format!("the pack.mcmeta of `{name}` cannot be read: {e}"))?;
        if let Some(key) = UNMERGEABLE.iter().find(|k| meta.get(k).is_some()) {
            return Err(format!("the pack.mcmeta of `{name}` has `{key}`, which slab cannot merge into its own pack; install `{name}` as a pack of its own"));
        }
        Ok(IncludedPack { name, files: data })
    }

    /// How many files it adds.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The functions it runs by name: in the text of its functions and in its function tags. A
    /// function of our pack named here must keep its file (the inliner leaves out the others).
    pub fn functions_named(&self) -> Vec<ResourceLocation> {
        let mut out = Vec::new();
        for (path, bytes) in &self.files {
            if path.ends_with(".mcfunction") {
                super::command::functions_named_in(&String::from_utf8_lossy(bytes), &mut out);
            } else if function_tag(path).is_some()
                && let Ok(tag) = Json::parse(&String::from_utf8_lossy(bytes)).and_then(|j| Tag::from_json(&j))
            {
                out.extend(tag.values.into_iter().filter_map(|e| match e.id { IdOrTag::Id(id) => Some(id), IdOrTag::Tag(_) => None }));
            }
        }
        out
    }
}

/// A path inside a pack must stay inside the folder it is written to.
fn check_path(path: &str) -> Result<(), &'static str> {
    if path.contains('\\') {
        return Err("and paths in a pack use `/`");
    }
    if path.contains(':') {
        return Err("and paths in a pack have no `:`");
    }
    if path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return Err("which would be written outside the pack");
    }
    Ok(())
}

/// The id of a function tag file, `data/<namespace>/tags/function/<path>.json`.
pub(super) fn function_tag(path: &str) -> Option<ResourceLocation> {
    let (namespace, rest) = path.strip_prefix("data/")?.split_once('/')?;
    let tag = rest.strip_prefix("tags/function/")?.strip_suffix(".json")?;
    ResourceLocation::new(namespace, tag).ok()
}

impl Tag {
    /// Reads a tag file (docs/mc/01-datapack-structure.md section 7).
    pub fn from_json(json: &Json) -> Result<Tag, String> {
        let replace = match json.get("replace") {
            None => false,
            Some(Json::Bool(b)) => *b,
            Some(_) => return Err("`replace` must be true or false".to_owned()),
        };
        let values = json.get("values").and_then(Json::items).ok_or("it has no list of `values`")?;
        let mut tag = Tag { replace, values: Vec::new() };
        for v in values {
            let (id, required) = match v {
                Json::Str(s) => (s.as_str(), true),
                Json::Object(_) => {
                    let id = v.get("id").and_then(Json::text).ok_or("an entry without `id`")?;
                    let required = match v.get("required") {
                        None => true,
                        Some(Json::Bool(b)) => *b,
                        Some(_) => return Err(format!("`required` of `{id}` must be true or false")),
                    };
                    (id, required)
                }
                _ => return Err("an entry is neither an id nor {\"id\": .., \"required\": ..}".to_owned()),
            };
            let entry = match id.strip_prefix('#') {
                Some(t) => ResourceLocation::parse(t).map(IdOrTag::Tag),
                None => ResourceLocation::parse(id).map(IdOrTag::Id),
            };
            let entry = entry.map_err(|e| format!("`{id}` is not an id: {}", e.message()))?;
            tag.values.push(TagEntry { id: entry, required });
        }
        Ok(tag)
    }

    /// `other` added to the end. An entry that is there already is not added again: the game would
    /// run it only once anyway.
    fn join(&mut self, other: Tag) {
        self.replace |= other.replace;
        for e in other.values {
            if !self.values.contains(&e) {
                self.values.push(e);
            }
        }
    }
}

/// What an included pack puts at a path of the merged pack.
pub(super) enum Added<'a> {
    File(&'a [u8]),
    /// A function tag that more than one part has, joined.
    Tag(Tag),
}

/// What `included` adds to a pack whose own files are `own` (path -> what it is, for messages) and
/// whose own function tags `own_tag` gives. An error when a file other than a function tag is in two
/// of the parts, or when a tag to be joined cannot be read.
pub(super) fn merge<'a>(own: &BTreeMap<String, String>, own_tag: &dyn Fn(&ResourceLocation) -> Option<Tag>, included: &'a [IncludedPack]) -> Result<BTreeMap<&'a str, Added<'a>>, String> {
    // where each path comes from, in order: the pack slab built (None), then the included packs
    let mut parts: BTreeMap<&str, Vec<Option<&IncludedPack>>> = BTreeMap::new();
    for pack in included {
        for path in pack.files.keys() {
            parts.entry(path).or_insert_with(|| if own.contains_key(path) { vec![None] } else { Vec::new() }).push(Some(pack));
        }
    }
    let name = |part: &Option<&IncludedPack>, path: &str| match part {
        Some(p) => format!("`{}`", p.name),
        None => format!("the pack slab built ({})", own[path]),
    };
    let mut out = BTreeMap::new();
    for (path, from) in parts {
        if let [Some(only)] = from[..] {
            out.insert(path, Added::File(&only.files[path]));
            continue;
        }
        let Some(id) = function_tag(path) else {
            return Err(format!("`{path}` is in {} and in {}; only function tags such as `load.json` can be in both", name(&from[0], path), name(&from[1], path)));
        };
        let mut joined = Tag::new();
        for part in &from {
            let tag = match part {
                None => own_tag(&id).ok_or_else(|| format!("`{path}` of the pack slab built is not a tag"))?,
                Some(p) => {
                    let text = String::from_utf8_lossy(&p.files[path]);
                    Json::parse(&text).and_then(|j| Tag::from_json(&j)).map_err(|e| format!("cannot join the function tag `{path}` of `{}`: {e}", p.name))?
                }
            };
            joined.join(tag);
        }
        out.insert(path, Added::Tag(joined));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datapack::names::rl;

    fn pack(name: &str, files: &[(&str, &str)]) -> Result<IncludedPack, String> {
        let mut all: Vec<(String, Vec<u8>)> = vec![("pack.mcmeta".to_owned(), br#"{"pack": {"description": "x", "pack_format": 48}}"#.to_vec())];
        all.extend(files.iter().map(|(p, t)| (p.to_string(), t.as_bytes().to_vec())));
        IncludedPack::new(name, all)
    }

    #[test]
    fn only_the_data_folder_is_taken() {
        let p = pack("a.zip", &[("data/a/function/f.mcfunction", "say a"), ("pack.png", "png"), ("README.md", "hi"), ("assets/a/x.json", "{}")]).unwrap();
        assert_eq!(p.files.keys().collect::<Vec<_>>(), ["data/a/function/f.mcfunction"]);
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn what_is_not_a_pack_or_cannot_be_merged() {
        let err = IncludedPack::new("a.zip", [("a/pack.mcmeta".to_owned(), b"{}".to_vec())]).unwrap_err();
        assert!(err.contains("`a.zip` is not a data pack: it has no pack.mcmeta: there is one at `a/pack.mcmeta`"), "{err}");
        assert!(IncludedPack::new("b", Vec::new()).unwrap_err().ends_with("it has no pack.mcmeta"));
        let meta = |text: &str| IncludedPack::new("m", [("pack.mcmeta".to_owned(), text.as_bytes().to_vec())]);
        assert!(meta(r#"{"pack": {}, "overlays": {"entries": []}}"#).unwrap_err().contains("has `overlays`, which slab cannot merge"));
        assert!(meta(r#"{"pack": {}, "features": {"enabled": []}}"#).unwrap_err().contains("has `features`"));
        assert!(meta("not json").unwrap_err().contains("the pack.mcmeta of `m` cannot be read"));
        for bad in ["data/../../evil", "/data/x", "data\\x", "data//x", "data/./x", "C:/x"] {
            assert!(pack("p", &[(bad, "")]).is_err(), "{bad}");
        }
    }

    #[test]
    fn tags_are_read() {
        let tag = Tag::from_json(&Json::parse(r##"{"replace": true, "values": ["a:b", "#c:d", "e", {"id": "f:g", "required": false}, {"id": "#h:i"}]}"##).unwrap()).unwrap();
        assert!(tag.replace);
        let ids: Vec<String> = tag.values.iter().map(|e| format!("{}{}", e.id, if e.required { "" } else { "?" })).collect();
        assert_eq!(ids, ["a:b", "#c:d", "minecraft:e", "f:g?", "#h:i"]);
        for (bad, why) in [(r#"{"values": [1]}"#, "neither an id"), (r#"{"values": ["A:b"]}"#, "`A:b` is not an id"), (r#"{"replace": 1, "values": []}"#, "`replace` must be"), (r#"{}"#, "no list of `values`"), (r#"{"values": [{"required": true}]}"#, "without `id`")] {
            let e = Tag::from_json(&Json::parse(bad).unwrap()).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn function_tags_are_found_by_their_path() {
        assert_eq!(function_tag("data/minecraft/tags/function/load.json"), Some(rl("minecraft:load")));
        assert_eq!(function_tag("data/a/tags/function/x/y.json"), Some(rl("a:x/y")));
        assert_eq!(function_tag("data/a/tags/block/x.json"), None);
        assert_eq!(function_tag("data/a/function/load.json"), None);
    }

    fn own_load() -> (BTreeMap<String, String>, impl Fn(&ResourceLocation) -> Option<Tag>) {
        let own: BTreeMap<String, String> = [("data/minecraft/tags/function/load.json", "tag #minecraft:load"), ("data/me/function/boot.mcfunction", "function me:boot")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let tag = |id: &ResourceLocation| (id == &rl("minecraft:load")).then(|| Tag::new().with(IdOrTag::Id(rl("me:boot"))));
        (own, tag)
    }

    fn values(added: &Added) -> Vec<String> {
        match added {
            Added::Tag(t) => t.values.iter().map(|e| e.id.to_string()).collect(),
            Added::File(_) => panic!("not joined"),
        }
    }

    #[test]
    fn load_tags_are_joined_in_order() {
        let (own, own_tag) = own_load();
        let a = pack("a.zip", &[("data/minecraft/tags/function/load.json", r#"{"values": ["a:load", "me:boot"]}"#), ("data/a/function/load.mcfunction", "say a")]).unwrap();
        let b = pack("b", &[("data/minecraft/tags/function/load.json", r#"{"replace": true, "values": ["b:load"]}"#), ("data/minecraft/tags/function/tick.json", r#"{"values": ["b:tick"]}"#)]).unwrap();
        let included = [a, b];
        let merged = merge(&own, &own_tag, &included).unwrap();
        let load = &merged["data/minecraft/tags/function/load.json"];
        // the program's first, then the packs in their order; me:boot only once
        assert_eq!(values(load), ["me:boot", "a:load", "b:load"]);
        assert!(matches!(load, Added::Tag(t) if t.replace));
        // a tag only one pack has is copied as it is
        assert!(matches!(merged["data/minecraft/tags/function/tick.json"], Added::File(b) if b == br#"{"values": ["b:tick"]}"#));
        assert!(matches!(merged["data/a/function/load.mcfunction"], Added::File(b"say a")));
        // two included packs, without the program having the tag
        let (none, no_tag) = (BTreeMap::new(), |_: &ResourceLocation| None);
        let merged = merge(&none, &no_tag, &included).unwrap();
        assert_eq!(values(&merged["data/minecraft/tags/function/load.json"]), ["a:load", "me:boot", "b:load"]);
    }

    #[test]
    fn the_same_file_twice_names_both() {
        let (own, own_tag) = own_load();
        let a = pack("a.zip", &[("data/a/function/f.mcfunction", "say a")]).unwrap();
        let b = pack("build/b", &[("data/a/function/f.mcfunction", "say b")]).unwrap();
        let e = merge(&own, &own_tag, &[a.clone(), b]).err().unwrap();
        assert_eq!(e, "`data/a/function/f.mcfunction` is in `a.zip` and in `build/b`; only function tags such as `load.json` can be in both");
        let mine = pack("c", &[("data/me/function/boot.mcfunction", "say c")]).unwrap();
        let e = merge(&own, &own_tag, &[a, mine]).err().unwrap();
        assert!(e.contains("is in the pack slab built (function me:boot) and in `c`"), "{e}");
        // block tags are not joined
        let blocks = |n: &str| pack(n, &[("data/x/tags/block/b.json", r#"{"values": []}"#)]).unwrap();
        assert!(merge(&own, &own_tag, &[blocks("1"), blocks("2")]).is_err());
        // a function tag that has to be joined has to be readable
        let broken = pack("d", &[("data/minecraft/tags/function/load.json", "{values: []}")]).unwrap();
        let e = merge(&own, &own_tag, &[broken]).err().unwrap();
        assert!(e.contains("cannot join the function tag `data/minecraft/tags/function/load.json` of `d`"), "{e}");
    }
}
