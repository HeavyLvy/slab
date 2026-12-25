//! The `[build]` command of `Slab.toml`, like Cargo's `build.rs`: a program that runs before the
//! build and makes files for the pack. And `include-pack`: data packs, folders or zips, whose files
//! go into the pack (`datapack/include.rs` has the rules for merging them).
//!
//! The command runs in the project folder, without a shell, with the Minecraft version and the
//! paths in `SLAB_MINECRAFT`, `SLAB_PROJECT` and `SLAB_OUT`. Only `slab build`, `slab test` and
//! `slab bench` run it, through [`crate::compile::build`]; `slab check` and the language server
//! never do, so opening a project does not run its code.
//!
//! Without `inputs` it runs on every build. With `inputs` a stamp file in the build folder records
//! the command line, the version, and the state (name, size, time of change) of every file under
//! `inputs` and of the packs of `include-pack`. The command runs again when any of that differs, or
//! when a pack of `include-pack` is missing. The stamp is taken after the command succeeded, so a
//! command that writes into its own inputs (slab-linux's writes `images/ready.*`) does not run on
//! every build. A run that fails removes it, so the next build tries again.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, UNIX_EPOCH};

use crate::datapack::{IncludedPack, Target};
use crate::project::resolve;
use crate::unzip::Archive;

/// The stamp file, in the build folder.
pub const STAMP: &str = "build-command.stamp";

/// What `[build]` says.
pub struct BuildCommand<'a> {
    /// The program and its arguments.
    pub argv: &'a [String],
    /// Run it again only when a file under these changed; `None`: on every build.
    pub inputs: Option<&'a [String]>,
    pub include_pack: &'a [String],
}

/// Where and for what it runs.
pub struct Place<'a> {
    pub project_dir: &'a Path,
    /// `<project>/build`, or `<project>/build/<version>` in a project for several versions: the
    /// command's `SLAB_OUT`, and where the stamp is.
    pub build_dir: &'a Path,
    pub target: Target,
}

/// Runs the command unless nothing it depends on changed since its last run. True when it ran.
pub fn run_if_due(cmd: &BuildCommand, place: &Place) -> Result<bool, String> {
    if !due(cmd, place)? {
        return Ok(false);
    }
    let stamp = place.build_dir.join(STAMP);
    // a run that fails, or is stopped, leaves no stamp
    if let Err(e) = fs::remove_file(&stamp)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("cannot remove {}: {e}", stamp.display()));
    }
    run(cmd.argv, place)?;
    record(cmd, place)?;
    Ok(true)
}

/// Whether the command has to run.
pub fn due(cmd: &BuildCommand, place: &Place) -> Result<bool, String> {
    let Some(inputs) = cmd.inputs else { return Ok(true) };
    if cmd.include_pack.iter().any(|p| fs::metadata(place.project_dir.join(p)).is_err()) {
        return Ok(true);
    }
    let now = stamp_text(cmd, place, inputs)?;
    Ok(fs::read_to_string(place.build_dir.join(STAMP)).ok().as_deref() != Some(now.as_str()))
}

/// Writes the stamp after a run, when the command has `inputs` and made every pack of `include-pack`.
pub fn record(cmd: &BuildCommand, place: &Place) -> Result<(), String> {
    let Some(inputs) = cmd.inputs else { return Ok(()) };
    if cmd.include_pack.iter().any(|p| fs::metadata(place.project_dir.join(p)).is_err()) {
        return Ok(());
    }
    let text = stamp_text(cmd, place, inputs)?;
    let path = place.build_dir.join(STAMP);
    fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn stamp_text(cmd: &BuildCommand, place: &Place, inputs: &[String]) -> Result<String, String> {
    let build = place.project_dir.join("build");
    let mut seen = Fnv::new();
    for p in inputs {
        let full = place.project_dir.join(p);
        if fs::metadata(&full).is_err() {
            return Err(format!("`inputs` of `[build]` names `{p}`, which is not there (the paths start at the project folder, {})", place.project_dir.display()));
        }
        seen.add(p.as_bytes());
        state(&full, &build, &mut seen, 0)?;
    }
    let mut made = Fnv::new();
    for p in cmd.include_pack {
        made.add(p.as_bytes());
        state(&place.project_dir.join(p), &build, &mut made, 0)?;
    }
    Ok(format!(
        "# slab ran the build command with this; remove the file to run it again\ncommand {:?}\nminecraft {}\ninputs {:016x}\npacks {:016x}\n",
        cmd.argv, place.target.name, seen.0, made.0
    ))
}

/// Adds the name, size and time of change of every file at or below `path` to `h`. The project's
/// build folder is left out: slab writes there.
fn state(path: &Path, build: &Path, h: &mut Fnv, depth: usize) -> Result<(), String> {
    if depth > 64 {
        return Err(format!("{} is too deep; is there a link to a folder above it?", path.display()));
    }
    let Ok(meta) = fs::metadata(path) else {
        h.add(b"\x00missing");
        return Ok(());
    };
    if meta.is_dir() {
        if path == build {
            return Ok(());
        }
        let mut entries: Vec<_> = fs::read_dir(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?.flatten().map(|e| e.file_name()).collect();
        entries.sort();
        h.add(b"\x00dir");
        for name in entries {
            h.add(b"\x00");
            h.add(name.as_encoded_bytes());
            state(&path.join(&name), build, h, depth + 1)?;
        }
        h.add(b"\x00end");
    } else {
        let changed = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        h.add(&meta.len().to_le_bytes());
        h.add(&changed.to_le_bytes());
    }
    Ok(())
}

/// FNV-1a: stable between builds of slab, unlike the standard library's hasher.
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    fn add(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// A program with a `/` in its name starts at the project folder; one without is looked for on
/// `PATH`, as in a shell.
fn program(name: &str, project_dir: &Path) -> PathBuf {
    if name.contains('/') || name.contains('\\') { project_dir.join(name) } else { PathBuf::from(name) }
}

fn run(argv: &[String], place: &Place) -> Result<(), String> {
    let shown = argv.join(" ");
    fs::create_dir_all(place.build_dir).map_err(|e| format!("cannot create {}: {e}", place.build_dir.display()))?;
    println!("running the build command: {shown}");
    let started = Instant::now();
    let status = Command::new(program(&argv[0], place.project_dir))
        .args(&argv[1..])
        .current_dir(place.project_dir)
        .env("SLAB_MINECRAFT", place.target.name)
        .env("SLAB_PROJECT", place.project_dir)
        .env("SLAB_OUT", place.build_dir)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| {
            let hint = match e.kind() {
                std::io::ErrorKind::NotFound if argv[0].contains('/') => format!(": `{}` is not there (a program with a `/` starts at the project folder)", argv[0]),
                std::io::ErrorKind::NotFound => format!(": there is no `{}` on PATH", argv[0]),
                std::io::ErrorKind::PermissionDenied => format!(": is `{}` a program that may be run?", argv[0]),
                _ => String::new(),
            };
            let windows = if cfg!(windows) && argv[0].ends_with(".sh") { format!(" (Windows runs a script with its interpreter: [\"sh\", \"{}\"])", argv[0]) } else { String::new() };
            format!("cannot run the build command `{shown}`: {e}{hint}{windows}")
        })?;
    if !status.success() {
        let how = status.code().map_or_else(|| "it was stopped".to_owned(), |c| format!("exit code {c}"));
        return Err(format!("the build command `{shown}` failed ({how}); its output is above"));
    }
    println!("the build command finished in {:.1} s", started.elapsed().as_secs_f64());
    Ok(())
}

/// Reads a pack of `include-pack`: a folder, or a zip file (stored or deflated, like the game reads).
pub fn read_pack(project_dir: &Path, path: &str) -> Result<IncludedPack, String> {
    let full = project_dir.join(path);
    let Ok(meta) = fs::metadata(&full) else {
        return Err(format!("cannot find `{path}` of `include-pack` (the path starts at the project folder, {})", project_dir.display()));
    };
    // what goes into the pack has to be in the project, as with `include_bytes!`
    if !resolve(&full).starts_with(resolve(project_dir)) {
        return Err(format!("`{path}` of `include-pack` is not in the project: copy it into the project folder, {}", project_dir.display()));
    }
    let mut files = Vec::new();
    if meta.is_dir() {
        read_folder(&full, "", &mut files, 0)?;
    } else {
        let mut zip = Archive::open(&full).map_err(|e| format!("`{path}` of `include-pack` is neither a folder nor a zip file that can be read: {e}"))?;
        for i in 0..zip.entries.len() {
            let name = zip.entries[i].name.clone();
            if name.ends_with('/') {
                continue;
            }
            let bytes = zip.contents(i).map_err(|e| format!("cannot read `{name}` in `{path}`: {e}"))?;
            files.push((name, bytes));
        }
    }
    IncludedPack::new(path, files)
}

fn read_folder(dir: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>, depth: usize) -> Result<(), String> {
    if depth > 64 {
        return Err(format!("{} is too deep; is there a link to a folder above it?", dir.display()));
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(|n| format!("{prefix}{n}")) else {
            return Err(format!("the name of {} is not text (UTF-8)", path.display()));
        };
        if path.is_dir() {
            read_folder(&path, &format!("{name}/"), out, depth + 1)?;
        } else {
            out.push((name, fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn project(tag: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("slab-build-command-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("images/sub")).unwrap();
        fs::create_dir_all(dir.join("build/26.4")).unwrap();
        Dir(resolve(&dir))
    }

    fn write(dir: &Path, path: &str, text: &str, secs: u64) {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        // a fixed time: the test must not depend on how fine the clock of the file system is
        fs::File::options().write(true).open(&file).unwrap().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    #[test]
    fn the_stamp_says_when_to_run_again() {
        let dir = project("stamp");
        let p = &dir.0;
        write(p, "images/a.bin", "a", 1000);
        write(p, "images/sub/b.bin", "b", 1000);
        write(p, "build/out.zip", "zip", 1000);
        let argv = ["tools/make.sh".to_owned(), "build/out.zip".to_owned()];
        let inputs = ["images".to_owned()];
        let packs = ["build/out.zip".to_owned()];
        let cmd = BuildCommand { argv: &argv, inputs: Some(&inputs), include_pack: &packs };
        let build_dir = p.join("build/26.4");
        let place = Place { project_dir: p, build_dir: &build_dir, target: Target::LATEST };
        assert!(due(&cmd, &place).unwrap(), "it never ran");
        record(&cmd, &place).unwrap();
        assert!(!due(&cmd, &place).unwrap());
        assert!(build_dir.join(STAMP).is_file());

        // a changed file, a new file and a removed file under an input
        write(p, "images/sub/b.bin", "b", 2000);
        assert!(due(&cmd, &place).unwrap());
        record(&cmd, &place).unwrap();
        write(p, "images/sub/c.bin", "c", 1000);
        assert!(due(&cmd, &place).unwrap());
        record(&cmd, &place).unwrap();
        fs::remove_file(p.join("images/a.bin")).unwrap();
        assert!(due(&cmd, &place).unwrap());
        record(&cmd, &place).unwrap();
        assert!(!due(&cmd, &place).unwrap());

        // the pack it makes is missing, or is not what it left
        fs::remove_file(p.join("build/out.zip")).unwrap();
        assert!(due(&cmd, &place).unwrap());
        record(&cmd, &place).unwrap();
        assert!(!build_dir.join(STAMP).is_file() || due(&cmd, &place).unwrap(), "no stamp while the pack is missing");
        write(p, "build/out.zip", "zip", 1000);
        record(&cmd, &place).unwrap();
        assert!(!due(&cmd, &place).unwrap());
        write(p, "build/out.zip", "other version", 3000);
        assert!(due(&cmd, &place).unwrap());
        record(&cmd, &place).unwrap();

        // another version, another command line
        let old = Place { target: Target::parse("26.3").unwrap(), ..place };
        assert!(due(&cmd, &old).unwrap());
        let argv2 = ["tools/make.sh".to_owned(), "--fast".to_owned()];
        assert!(due(&BuildCommand { argv: &argv2, ..cmd }, &Place { target: Target::LATEST, ..old }).unwrap());

        // the build folder is not an input, even when the whole project is
        let all = [".".to_owned()];
        let whole = BuildCommand { argv: &argv, inputs: Some(&all), include_pack: &packs };
        let place = Place { project_dir: p, build_dir: &build_dir, target: Target::LATEST };
        record(&whole, &place).unwrap();
        write(p, "build/26.4/linux/pack.mcmeta", "{}", 5000);
        assert!(!due(&whole, &place).unwrap());
        write(p, "src/main.slab", "fn main() {}", 5000);
        assert!(due(&whole, &place).unwrap());

        // without `inputs` it runs every time; an input that is not there is a mistake
        assert!(due(&BuildCommand { inputs: None, ..whole }, &place).unwrap());
        let gone = ["imagez".to_owned()];
        let e = due(&BuildCommand { inputs: Some(&gone), ..whole }, &place).unwrap_err();
        assert!(e.contains("`inputs` of `[build]` names `imagez`, which is not there"), "{e}");
    }

    #[test]
    fn packs_are_read_from_folders_and_zips() {
        let dir = project("read");
        let p = &dir.0;
        write(p, "packs/one/pack.mcmeta", r#"{"pack": {"description": "one", "pack_format": 48}}"#, 1000);
        write(p, "packs/one/data/one/function/go.mcfunction", "say one", 1000);
        write(p, "packs/one/pack.png", "png", 1000);
        let pack = read_pack(p, "packs/one").unwrap();
        assert_eq!((pack.name.as_str(), pack.len()), ("packs/one", 1));

        // a zip, deflated as Python's zipfile writes it (slab-linux's tools/translate.py does), with an
        // entry for a folder
        let zip: [u8; 597] = [
            0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x99, 0x5D, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x64, 0x61,
            0x74, 0x61, 0x2F, 0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x99, 0x5D, 0x5B, 0x98, 0x8A, 0x15, 0x43, 0x00, 0x00, 0x00, 0x53, 0x00, 0x00, 0x00, 0x0B, 0x00, 0x00,
            0x00, 0x70, 0x61, 0x63, 0x6B, 0x2E, 0x6D, 0x63, 0x6D, 0x65, 0x74, 0x61, 0xAB, 0x56, 0x2A, 0x48, 0x4C, 0xCE, 0x56, 0xB2, 0x52, 0xA8, 0x56, 0x4A, 0x49, 0x2D, 0x4E, 0x2E, 0xCA, 0x2C, 0x28, 0xC9,
            0xCC, 0xCF, 0x03, 0xF2, 0x95, 0xAA, 0x32, 0x0B, 0x0A, 0x52, 0x53, 0x94, 0x74, 0x14, 0x94, 0x72, 0x33, 0xF3, 0xE2, 0xD3, 0xF2, 0x8B, 0x72, 0x13, 0x4B, 0x80, 0xE2, 0xD1, 0x86, 0x46, 0x86, 0x3A,
            0x0A, 0x06, 0xB1, 0x20, 0xF1, 0xC4, 0x0A, 0x14, 0x71, 0x4B, 0x90, 0x78, 0x6D, 0x2D, 0x00, 0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x99, 0x5D, 0x31, 0xB2, 0x95,
            0x88, 0x10, 0x00, 0x00, 0x00, 0xDC, 0x00, 0x00, 0x00, 0x1D, 0x00, 0x00, 0x00, 0x64, 0x61, 0x74, 0x61, 0x2F, 0x7A, 0x2F, 0x66, 0x75, 0x6E, 0x63, 0x74, 0x69, 0x6F, 0x6E, 0x2F, 0x67, 0x6F, 0x2E,
            0x6D, 0x63, 0x66, 0x75, 0x6E, 0x63, 0x74, 0x69, 0x6F, 0x6E, 0x2B, 0x4E, 0xAC, 0x54, 0xA8, 0xCA, 0x2C, 0x28, 0x48, 0x4D, 0xE1, 0x2A, 0x1E, 0x6E, 0x4C, 0x00, 0x50, 0x4B, 0x03, 0x04, 0x14, 0x00,
            0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x99, 0x5D, 0xD1, 0xE0, 0xFA, 0xB2, 0x16, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x26, 0x00, 0x00, 0x00, 0x64, 0x61, 0x74, 0x61, 0x2F, 0x6D, 0x69, 0x6E,
            0x65, 0x63, 0x72, 0x61, 0x66, 0x74, 0x2F, 0x74, 0x61, 0x67, 0x73, 0x2F, 0x66, 0x75, 0x6E, 0x63, 0x74, 0x69, 0x6F, 0x6E, 0x2F, 0x6C, 0x6F, 0x61, 0x64, 0x2E, 0x6A, 0x73, 0x6F, 0x6E, 0xAB, 0x56,
            0x2A, 0x4B, 0xCC, 0x29, 0x4D, 0x2D, 0x56, 0xB2, 0x52, 0x88, 0x56, 0xAA, 0xB2, 0x4A, 0xCF, 0x57, 0x8A, 0xAD, 0x05, 0x00, 0x50, 0x4B, 0x01, 0x02, 0x14, 0x03, 0x14, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x99, 0x5D, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x01, 0x00, 0x00,
            0x00, 0x00, 0x64, 0x61, 0x74, 0x61, 0x2F, 0x50, 0x4B, 0x01, 0x02, 0x14, 0x03, 0x14, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x99, 0x5D, 0x5B, 0x98, 0x8A, 0x15, 0x43, 0x00, 0x00, 0x00, 0x53,
            0x00, 0x00, 0x00, 0x0B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x01, 0x23, 0x00, 0x00, 0x00, 0x70, 0x61, 0x63, 0x6B, 0x2E, 0x6D, 0x63, 0x6D, 0x65, 0x74, 0x61,
            0x50, 0x4B, 0x01, 0x02, 0x14, 0x03, 0x14, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x99, 0x5D, 0x31, 0xB2, 0x95, 0x88, 0x10, 0x00, 0x00, 0x00, 0xDC, 0x00, 0x00, 0x00, 0x1D, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x01, 0x8F, 0x00, 0x00, 0x00, 0x64, 0x61, 0x74, 0x61, 0x2F, 0x7A, 0x2F, 0x66, 0x75, 0x6E, 0x63, 0x74, 0x69, 0x6F, 0x6E, 0x2F, 0x67, 0x6F,
            0x2E, 0x6D, 0x63, 0x66, 0x75, 0x6E, 0x63, 0x74, 0x69, 0x6F, 0x6E, 0x50, 0x4B, 0x01, 0x02, 0x14, 0x03, 0x14, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x99, 0x5D, 0xD1, 0xE0, 0xFA, 0xB2, 0x16,
            0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x26, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x01, 0xDA, 0x00, 0x00, 0x00, 0x64, 0x61, 0x74, 0x61, 0x2F, 0x6D, 0x69,
            0x6E, 0x65, 0x63, 0x72, 0x61, 0x66, 0x74, 0x2F, 0x74, 0x61, 0x67, 0x73, 0x2F, 0x66, 0x75, 0x6E, 0x63, 0x74, 0x69, 0x6F, 0x6E, 0x2F, 0x6C, 0x6F, 0x61, 0x64, 0x2E, 0x6A, 0x73, 0x6F, 0x6E, 0x50,
            0x4B, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x04, 0x00, 0x0B, 0x01, 0x00, 0x00, 0x34, 0x01, 0x00, 0x00, 0x00, 0x00,
        ];
        fs::write(p.join("packs/two.zip"), zip).unwrap();
        let pack = read_pack(p, "packs/two.zip").unwrap();
        assert_eq!(pack.len(), 2);
        let mut merged = crate::datapack::DataPack::new("x");
        merged.include(pack).unwrap();
        let files = merged.files().unwrap();
        assert_eq!(String::from_utf8_lossy(&files["data/z/function/go.mcfunction"]), "say zipped\n".repeat(20));
        assert!(files.contains_key("data/minecraft/tags/function/load.json"));
        assert!(read_pack(p, "packs/none").unwrap_err().contains("cannot find `packs/none` of `include-pack`"));
        write(p, "packs/broken.zip", "not a zip", 1000);
        assert!(read_pack(p, "packs/broken.zip").unwrap_err().contains("neither a folder nor a zip file"));
    }
}
