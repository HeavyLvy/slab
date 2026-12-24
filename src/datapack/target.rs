//! The Minecraft versions a pack can be built for, and the data pack format each one reads.
//!
//! Every version here is one `tools/verify_all.sh` runs slab's packs on, on a real server
//! (`docs/mc/05-verified-by-slab.md`). To add one: add it to [`TARGETS`], run `tools/gamedata.py`, make the script pass,
//! and write what is different in `docs/mc/`.

use std::fmt;

/// A game version, as written in `Slab.toml` (`minecraft = "26.4"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// `"26.4"`: the release family; patch releases (`26.4.1`) read the same packs.
    pub name: &'static str,
    /// Data pack format `major.minor`.
    pub format: (u32, u32),
    /// The release whose server `slab test` runs: the newest patch slab was checked on.
    pub server: &'static str,
    /// The oldest Java that server runs on.
    pub java: u32,
}

/// Oldest first.
pub const TARGETS: &[Target] = &[
    Target { name: "1.21.1", format: (48, 0), server: "1.21.1", java: 21 },
    Target { name: "26.1", format: (101, 1), server: "26.1.2", java: 25 },
    Target { name: "26.2", format: (107, 1), server: "26.2", java: 25 },
    Target { name: "26.3", format: (121, 0), server: "26.3", java: 25 },
    Target { name: "26.4", format: (129, 0), server: "26.4.1", java: 25 },
];

impl Target {
    /// The newest version: what a project that names none is built for.
    pub const LATEST: Target = TARGETS[TARGETS.len() - 1];

    /// Reads `26.4` or a patch release such as `26.4.1`.
    pub fn parse(text: &str) -> Result<Target, String> {
        let unsupported = || format!("unsupported Minecraft version `{text}`: slab builds packs for {} (every version reads its own kind of pack)", names());
        let version = Version::parse(text.trim()).ok_or_else(unsupported)?;
        TARGETS.iter().find(|t| t.version().family() == version.family()).copied().ok_or_else(unsupported)
    }

    pub fn version(&self) -> Version {
        Version::parse(self.name).expect("the names in TARGETS are versions")
    }

    /// Text components are NBT, and strings in SNBT have escapes such as `\n` (1.21.5, format 71).
    /// Before, text is JSON and a string can only escape quotes and backslashes.
    pub fn has_snbt_text(&self) -> bool {
        self.format.0 >= 71
    }

    /// `pack.mcmeta` says `min_format` and `max_format` (1.21.9, format 82 in its snapshots), not `pack_format`.
    pub fn has_format_range(&self) -> bool {
        self.format.0 >= 82
    }

    /// Game rules have ids (1.21.11, format 94): `minecraft:advance_time`, not `doDaylightCycle`.
    pub fn has_game_rule_ids(&self) -> bool {
        self.format.0 >= 94
    }
}

/// `26.1, 26.2, 26.3 and 26.4`, for messages.
pub fn names() -> String {
    let all: Vec<&str> = TARGETS.iter().map(|t| t.name).collect();
    match all.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => all.concat(),
    }
}

/// A game version as numbers, so that versions can be compared: `1.21.5` or `26.4`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    /// Two or three numbers with dots between them.
    pub fn parse(text: &str) -> Option<Version> {
        let mut out = [0; 3];
        let parts: Vec<&str> = text.split('.').collect();
        if !(2..=3).contains(&parts.len()) {
            return None;
        }
        for (slot, part) in out.iter_mut().zip(&parts) {
            if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            *slot = part.parse().ok()?;
        }
        Some(Version(out))
    }

    /// The releases that read the same packs: since 26.1 every patch of `26.4` does, while
    /// before that each patch (`1.21.4`, `1.21.5`) could change the format.
    pub fn family(self) -> Version {
        let [major, minor, patch] = self.0;
        Version([major, minor, if major == 1 { patch } else { 0 }])
    }

    /// Whether this names a patch of a family (`26.4.1`), which a pack cannot tell apart.
    pub fn is_patch(self) -> bool {
        self != self.family()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}")?;
        if patch > 0 { write!(f, ".{patch}") } else { Ok(()) }
    }
}

impl Default for Target {
    fn default() -> Self {
        Target::LATEST
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_releases_and_patch_versions() {
        assert_eq!(Target::parse("26.4").unwrap().format, (129, 0));
        assert_eq!(Target::parse("26.4.1").unwrap().name, "26.4");
        assert_eq!(Target::parse("26.1.2").unwrap().name, "26.1");
        assert_eq!(Target::parse(" 26.2 ").unwrap().format, (107, 1));
        assert_eq!(Target::parse("1.21.1").unwrap().format, (48, 0));
        for bad in ["1.21.4", "1.21", "1.20.1", "26", "26.9", "27.1", "26.3.x", "26.3.1.1", "latest", ""] {
            assert!(Target::parse(bad).unwrap_err().contains("unsupported Minecraft version"), "{bad}");
        }
        assert_eq!(Target::default(), Target::parse("26.4").unwrap());
        assert_eq!(names(), "1.21.1, 26.1, 26.2, 26.3 and 26.4");
    }

    #[test]
    fn versions_compare_as_numbers() {
        let v = |t: &str| Version::parse(t).unwrap();
        assert!(v("1.21.4") < v("1.21.11") && v("1.21.11") < v("26.1") && v("26.9") < v("26.10"));
        assert_eq!(v("26.4.1").family(), v("26.4"));
        assert_eq!(v("1.21.4").family(), v("1.21.4"));
        assert!(v("26.4.1").is_patch() && !v("1.21.4").is_patch());
        assert_eq!((v("1.21.4").to_string(), v("26.4").to_string()), ("1.21.4".into(), "26.4".into()));
        assert!(TARGETS.windows(2).all(|w| w[0].version() < w[1].version()), "oldest first");
        assert!(TARGETS.iter().all(|t| Target::parse(t.server).unwrap() == *t));
    }
}
