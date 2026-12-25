//! Loading a multi-file project: `main.slab` is the root module, every other `.slab` file is a
//! module that is loaded when something imports it. `import a::b;` means the file `a/b.slab`
//! relative to the directory of `main.slab` (always from the source root, never relative to the
//! importing file).
//!
//! A project has a `Slab.toml` (`manifest.rs`) and keeps its code in `src/`, with `src/main.slab`
//! as the root. A bare directory with a `main.slab` and no `Slab.toml` still works.
//!
//! The `[dependencies]` of `Slab.toml` are other projects whose modules are loaded too
//! (docs/lang/modules.md): `import lua::vm;` is `vm.slab` of the dependency `lua`, and `import lua;`
//! its `main.slab`. Their imports are rewritten to these full names (`import vm;` in the dependency
//! becomes `import lua::vm;`), so the checker and code generation see one program.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use crate::diag::{Diagnostic, SourceFile, SourceMap, Span};
use crate::includes;
use crate::manifest::{self, Manifest};
use crate::syntax::ast::{self, ItemKind};
use crate::syntax::parse_tolerant;

pub const ROOT_FILE: &str = "main.slab";

pub struct Module {
    /// `"main"` for the root, otherwise the import path: `"maps::arena"`. A dependency's modules
    /// start with its name (`"lua"` is its `main.slab`, `"lua::vm"` its `vm.slab`).
    pub name: String,
    /// Part of the embedded standard library (`std`, `game`, ...), not a file of the project.
    pub std: bool,
    /// Index into [`Project::packages`]: 0 is the project itself (also for the standard library).
    pub package: usize,
    /// The `main.slab` of the project or of a dependency: always part of the program.
    pub is_main: bool,
    /// Index into [`Project::sources`].
    pub file: usize,
    pub program: ast::Program,
}

/// The project, or one of the projects it depends on (`[dependencies]`).
pub struct Package {
    /// The name its dependent imports it by (`lua`); empty for the project itself.
    pub name: String,
    /// What the names of its modules start with: empty for the project, `lua` for a dependency,
    /// `lua::util` for a dependency of that one.
    pub prefix: String,
    /// The folder of its `Slab.toml` (for a project without one, the folder of `main.slab`).
    pub dir: PathBuf,
    /// The folder of its `main.slab`.
    pub root: PathBuf,
    pub manifest: Option<Manifest>,
    /// Its own dependencies: the name and the index into [`Project::packages`].
    pub deps: Vec<(String, usize)>,
    /// Dependencies that could not be loaded and why (only [`load_tolerant`] goes on without them).
    pub broken: Vec<(String, String)>,
}

impl Package {
    /// The name of its module `path` (`[]` is its `main.slab`).
    fn module_name(&self, path: &[&str]) -> String {
        match (self.prefix.is_empty(), path.is_empty()) {
            (true, true) => "main".to_owned(),
            (true, false) => path.join("::"),
            (false, true) => self.prefix.clone(),
            (false, false) => format!("{}::{}", self.prefix, path.join("::")),
        }
    }
}

pub struct Project {
    /// The directory containing `main.slab` (`src/` in a project with a `Slab.toml`).
    pub root: PathBuf,
    pub sources: SourceMap,
    /// `modules[0]` is `main`.
    pub modules: Vec<Module>,
    /// The files `include_*!` asks for, also those that do not exist.
    pub includes: Vec<PathBuf>,
    /// `packages[0]` is the project, the others are its dependencies (and theirs).
    pub packages: Vec<Package>,
}

pub enum LoadError {
    /// The project could not be read at all (no `main.slab`, unreadable file).
    Io(String),
    /// Problems in the source: syntax errors, imports of files that don't exist.
    Invalid { sources: SourceMap, diagnostics: Vec<Diagnostic> },
}

/// The absolute path, without links and `..`. `path` itself when it does not exist.
///
/// Windows gives such paths as `\\?\C:\pack`, which other programs (Java) and people do not expect.
pub fn resolve(path: &Path) -> PathBuf {
    let Ok(full) = path.canonicalize() else { return path.to_path_buf() };
    match full.to_str().and_then(without_prefix) {
        Some(plain) if cfg!(windows) => PathBuf::from(plain),
        _ => full,
    }
}

fn without_prefix(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{share}"));
    }
    let mut chars = rest.chars();
    (chars.next()?.is_ascii_alphabetic() && chars.next() == Some(':')).then(|| rest.to_owned())
}

/// Resolves what the user passed to `slab build`: a project directory (the one with `Slab.toml`,
/// or inside it, like Cargo; a bare directory with a `main.slab` also works), or the path of a
/// `main.slab` itself.
pub fn find_root_file(path: &Path) -> Result<PathBuf, String> {
    if path.is_dir() {
        let dir = if path.join(manifest::FILE).is_file() {
            Some(path.to_path_buf())
        } else if path.join(ROOT_FILE).is_file() {
            return Ok(path.join(ROOT_FILE));
        } else {
            manifest::find_dir(path)
        };
        let Some(dir) = dir else {
            return Err(format!("no `{}` in {} or any directory above it (create a project with `slab new NAME`)", manifest::FILE, path.display()));
        };
        let file = dir.join(manifest::SOURCE_DIR).join(ROOT_FILE);
        if !file.is_file() {
            return Err(format!("{} expects the root module at {} (create `{}/{ROOT_FILE}`)", manifest::FILE, file.display(), manifest::SOURCE_DIR));
        }
        return Ok(file);
    }
    let file = path.to_path_buf();
    if !file.is_file() {
        return Err(format!("cannot read {}", path.display()));
    }
    if file.file_name().is_none_or(|n| n != ROOT_FILE) {
        return Err(format!("the project entry point must be named `{ROOT_FILE}`, not {}", file.display()));
    }
    Ok(file)
}

/// The project directory of the source root `root`: the one with `Slab.toml` when `root` is its
/// `src`, otherwise `root` itself.
pub fn project_dir(root: &Path) -> PathBuf {
    let root = resolve(root);
    match root.parent() {
        Some(dir) if root.file_name().is_some_and(|n| n == manifest::SOURCE_DIR) && dir.join(manifest::FILE).is_file() => dir.to_path_buf(),
        _ => root,
    }
}

/// Where the module `a::b` lives.
pub fn module_file(root: &Path, path: &[&str]) -> PathBuf {
    let mut p = root.to_path_buf();
    for seg in path {
        p.push(seg);
    }
    p.set_extension("slab");
    p
}

/// In-memory replacements for files on disk: the language server puts buffers that are still
/// being edited here so checks see unsaved text. Keys are the exact paths `load_with`/`load_tolerant`
/// visit (absolute, as built from the project root).
pub type Overlay = HashMap<PathBuf, String>;

pub fn load(root_file: &Path) -> Result<Project, LoadError> {
    load_inner(root_file, &Overlay::default(), false).map(|(p, _)| p)
}

pub fn load_with(root_file: &Path, overlay: &Overlay) -> Result<Project, LoadError> {
    load_inner(root_file, overlay, false).map(|(p, _)| p)
}

/// Like [`load_with`] but never bails entirely: what could be loaded, plus every diagnostic
/// from broken files and imports. The language server drives this; the strict [`load`] stays
/// the compiler's own path.
pub fn load_tolerant(root_file: &Path, overlay: &Overlay) -> Result<(Project, Vec<Diagnostic>), String> {
    load_inner(root_file, overlay, true).map_err(|e| match e {
        LoadError::Io(m) => m,
        LoadError::Invalid { .. } => "unreachable".to_owned(),
    })
}

/// The files the project at `path` includes, for `slab build --watch`. Files that are missing are in
/// it too: creating one is a change. The modules and `Slab.toml` of its dependencies count too.
pub fn included_files(path: &Path) -> Vec<PathBuf> {
    let Some((p, _)) = find_root_file(path).ok().and_then(|root| load_tolerant(&root, &Overlay::default()).ok()) else { return Vec::new() };
    let mut files = p.includes;
    files.extend(p.packages.iter().skip(1).map(|pkg| pkg.dir.join(manifest::FILE)));
    files.extend(p.modules.iter().filter(|m| !m.std && m.package != 0).map(|m| PathBuf::from(&p.sources.files[m.file].name)));
    files
}

/// Reads the `Slab.toml` of the project whose source root is `root`, then those of its
/// dependencies and theirs. A cycle, and one folder reached as two dependencies, are errors.
fn load_packages(root: &Path, tolerant: bool) -> Result<Vec<Package>, String> {
    let src = if root.as_os_str().is_empty() { Path::new(".") } else { root };
    let dir = project_dir(src);
    let manifest = if dir == resolve(src) {
        None
    } else {
        match manifest::load(&dir) {
            Ok(m) => Some(m),
            // the language server still checks the code when Slab.toml has a mistake
            Err(_) if tolerant => None,
            Err(e) => return Err(e),
        }
    };
    let mut packages = Packages { list: vec![Package { name: String::new(), prefix: String::new(), dir, root: root.to_path_buf(), manifest, deps: Vec::new(), broken: Vec::new() }], tolerant };
    packages.add_deps(0, &mut vec![0])?;
    Ok(packages.list)
}

struct Packages {
    list: Vec<Package>,
    tolerant: bool,
}

impl Packages {
    /// Loads the dependencies of package `pi`; `stack` holds the packages that led to it.
    fn add_deps(&mut self, pi: usize, stack: &mut Vec<usize>) -> Result<(), String> {
        let deps = self.list[pi].manifest.as_ref().map(|m| m.dependencies.clone()).unwrap_or_default();
        for d in deps {
            match self.add(pi, &d, stack) {
                Ok(di) => self.list[pi].deps.push((d.name.clone(), di)),
                Err(why) if self.tolerant => self.list[pi].broken.push((d.name.clone(), why)),
                Err(why) => return Err(why),
            }
        }
        Ok(())
    }

    fn add(&mut self, pi: usize, d: &manifest::Dependency, stack: &mut Vec<usize>) -> Result<usize, String> {
        let from = &self.list[pi];
        let at = format!("{}:{}: the dependency `{}`", from.dir.join(manifest::FILE).display(), d.line, d.name);
        let dir = resolve(&from.dir.join(&d.path));
        if !dir.is_dir() {
            return Err(format!("{at}: there is no folder {}", dir.display()));
        }
        if !dir.join(manifest::FILE).is_file() {
            return Err(format!("{at}: {} has no {}, so it is not a slab project", dir.display(), manifest::FILE));
        }
        let shown = |p: &Package| p.manifest.as_ref().map_or_else(|| p.dir.display().to_string(), |m| m.name.clone());
        if let Some(pos) = stack.iter().position(|&s| self.list[s].dir == dir) {
            let cycle: Vec<String> = stack[pos..].iter().chain([&stack[pos]]).map(|&s| shown(&self.list[s])).collect();
            return Err(format!("{at} depends on the project that depends on it, a cycle: {}", cycle.join(" -> ")));
        }
        if let Some(other) = self.list.iter().find(|p| p.dir == dir) {
            return Err(format!("{at} is {}, which is already the dependency `{}`; one project reached as two dependencies is not supported yet", dir.display(), other.prefix));
        }
        let manifest = manifest::load(&dir)?;
        // what its command makes would be missing from the pack, so this is no silent build
        if manifest.build_command.is_some() || !manifest.include_pack.is_empty() {
            let what = if manifest.build_command.is_some() { "a build command (`command` under `[build]`)" } else { "`include-pack` under `[build]`" };
            return Err(format!("{at}: {} has {what}; the build commands and packs of dependencies come in a later version of slab", dir.join(manifest::FILE).display()));
        }
        let root = dir.join(manifest::SOURCE_DIR);
        if !root.join(ROOT_FILE).is_file() {
            return Err(format!("{at}: {} expects the root module at {}", manifest::FILE, root.join(ROOT_FILE).display()));
        }
        let prefix = if from.prefix.is_empty() { d.name.clone() } else { format!("{}::{}", from.prefix, d.name) };
        self.list.push(Package { name: d.name.clone(), prefix, dir, root, manifest: Some(manifest), deps: Vec::new(), broken: Vec::new() });
        let di = self.list.len() - 1;
        stack.push(di);
        let done = self.add_deps(di, stack);
        stack.pop();
        done.map(|()| di)
    }
}

/// Where the import `imp` in a module of package `pi` leads: the name, file and package of the
/// module to load. In a dependency the path is rewritten to the full name (`vm` -> `lua::vm`).
fn follow_import(packages: &[Package], pi: usize, imp: &mut ast::ImportDecl, file: usize, diagnostics: &mut Vec<Diagnostic>) -> Option<(String, PathBuf, usize)> {
    let here = &packages[pi];
    let names: Vec<String> = imp.path.iter().map(|i| i.name.clone()).collect();
    let segs: Vec<&str> = names.iter().map(String::as_str).collect();
    let key = segs.join("::");
    let span = imp.path[0].span.to(imp.path[imp.path.len() - 1].span);
    if key == "main" {
        diagnostics.push(Diagnostic::new("the root module `main` cannot be imported", span).in_file(file));
        return None;
    }
    if crate::stdlib::is_import_path(&key) {
        // a file of the project with the name of a library module can never be reached
        if module_file(&here.root, &segs).is_file() {
            diagnostics.push(Diagnostic::new(format!("`{key}` is a module of the standard library, so the file {}.slab next to it is never used", segs.join("/")), span).hint(format!("rename the file and import it by its new name (the library has the modules {})", crate::stdlib::MODULES.iter().map(|m| format!("`{}`", m.name)).collect::<Vec<_>>().join(", "))).in_file(file));
        }
        return None;
    }
    // `lua::..` is in the dependency `lua`, anything else in this project (or dependency)
    let (target, local) = match here.deps.iter().find(|(n, _)| n == segs[0]) {
        Some(&(_, d)) => {
            if module_file(&here.root, &segs[..1]).is_file() || here.root.join(segs[0]).is_dir() {
                diagnostics.push(Diagnostic::new(format!("`{}` is a dependency, so the module `{}` next to `{ROOT_FILE}` is never used", segs[0], segs[0]), span).hint(format!("rename the file or folder `{}`, or the dependency in {}", segs[0], manifest::FILE)).in_file(file));
            }
            (d, &segs[1..])
        }
        None => {
            if let Some((_, why)) = here.broken.iter().find(|(n, _)| n == segs[0]) {
                diagnostics.push(Diagnostic::new(format!("the dependency `{}` could not be loaded", segs[0]), span).hint(why.clone()).in_file(file));
                return None;
            }
            (pi, &segs[..])
        }
    };
    let pkg = &packages[target];
    let dependency = target != pi;
    if local.first() == Some(&"main") {
        let hint = if dependency { format!("a dependency's `{ROOT_FILE}` is imported by the dependency's name: `import {};`", segs[0]) } else { "move what you need into a module of its own".to_owned() };
        diagnostics.push(Diagnostic::new(format!("`{key}` is a root module, which cannot be imported like this"), span).hint(hint).in_file(file));
        return None;
    }
    if dependency
        && let Some(first) = local.first()
        && pkg.deps.iter().any(|(n, _)| n == first)
    {
        diagnostics.push(Diagnostic::new(format!("`{}::{first}` is a dependency of `{}`, not one of its modules", segs[0], segs[0]), span).hint(format!("add `{first}` to the [dependencies] of this project to use it")).in_file(file));
        return None;
    }
    // the module itself, or for `import a::b::c;` the module `a::b` with the item `c`
    let module = |path: &[&str]| if path.is_empty() { dependency.then(|| pkg.root.join(ROOT_FILE)) } else { Some(module_file(&pkg.root, path)).filter(|f| f.is_file()) };
    let found = match module(local) {
        Some(f) => Some((local, f)),
        None if !local.is_empty() => module(&local[..local.len() - 1]).map(|f| (&local[..local.len() - 1], f)),
        None => None,
    };
    let Some((path, found)) = found else {
        let rel = format!("{}.slab", local.join("/"));
        let hint = if dependency { format!("the dependency `{}` has no file `{rel}` in {}", segs[0], pkg.root.display()) } else { format!("create the file `{rel}` next to `{ROOT_FILE}` (in the same directory)") };
        diagnostics.push(Diagnostic::new(format!("cannot find module `{key}`"), span).hint(hint).in_file(file));
        return None;
    };
    if !here.prefix.is_empty() {
        // a dependency's `import vm;` is the module `lua::vm` of the whole program
        let at = Span { start: span.start, end: span.start };
        let mut full: Vec<ast::Ident> = here.prefix.split("::").map(|p| ast::Ident { name: p.to_owned(), span: at }).collect();
        full.append(&mut imp.path);
        imp.path = full;
    }
    Some((pkg.module_name(path), found, target))
}

fn load_inner(root_file: &Path, overlay: &Overlay, tolerant: bool) -> Result<(Project, Vec<Diagnostic>), LoadError> {
    let root = root_file.parent().map(Path::to_path_buf).unwrap_or_default();
    let packages = load_packages(&root, tolerant).map_err(LoadError::Io)?;
    let mut sources = SourceMap::default();
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut modules: Vec<Module> = Vec::new();
    let mut loaded: HashMap<String, usize> = HashMap::new();
    // `include_*!` paths start at the folder of the package the file is in
    let mut readers: Vec<includes::Reader> = packages.iter().map(|p| includes::Reader::new(p.dir.clone())).collect();
    // (module name, file path, package)
    let mut queue: VecDeque<(String, PathBuf, usize)> = VecDeque::new();
    queue.push_back(("main".to_owned(), root_file.to_path_buf(), 0));
    loaded.insert("main".to_owned(), 0);
    // the `main.slab` of every dependency is part of the program, also when nothing imports it;
    // they come after the project's own modules, so its names stay as they are
    let mut mains = (1..packages.len()).map(|pi| (packages[pi].prefix.clone(), packages[pi].root.join(ROOT_FILE), pi));

    loop {
        let next = queue.pop_front().or_else(|| {
            let (name, path, pi) = mains.find(|(name, _, _)| !loaded.contains_key(name))?;
            loaded.insert(name.clone(), loaded.len());
            Some((name, path, pi))
        });
        let Some((name, path, pi)) = next else { break };
        let text = match overlay.get(&path) {
            Some(t) => t.clone(),
            None => std::fs::read_to_string(&path).map_err(|e| {
                if path == root_file {
                    LoadError::Io(format!("cannot read {ROOT_FILE}: {e}"))
                } else {
                    LoadError::Io(format!("cannot read {}: {e}", path.display()))
                }
            })?,
        };
        let file = sources.add(SourceFile::new(path.display().to_string(), text));
        // every syntax error of the file, and whatever could still be read around them (the
        // imports in it are followed, and the language server checks what is left)
        let parsed = parse_tolerant(&sources.files[file].text);
        diagnostics.extend(parsed.errors.into_iter().map(|d| d.in_file(file)));
        let mut program = parsed.program;
        readers[pi].read(&mut program, file, &mut diagnostics);
        for item in &mut program.items {
            let ItemKind::Import(imp) = &mut item.kind else { continue };
            let Some((key, target, package)) = follow_import(&packages, pi, imp, file, &mut diagnostics) else { continue };
            if !loaded.contains_key(&key) {
                // module numbers follow discovery order: main first, then in order of first import
                loaded.insert(key.clone(), loaded.len());
                queue.push_back((key, target, package));
            }
        }
        let is_main = name == "main" || (pi != 0 && name == packages[pi].prefix);
        modules.push(Module { name, std: false, package: pi, is_main, file, program });
    }
    // the standard library is part of every project
    for (m, program) in crate::stdlib::parsed() {
        let file = sources.add(SourceFile::new(crate::stdlib::file_path(m).display().to_string(), m.source.to_owned()));
        modules.push(Module { name: m.name.to_owned(), std: true, package: 0, is_main: false, file, program: program.clone() });
    }
    let includes = readers.into_iter().flat_map(|r| r.files).collect();

    if tolerant || diagnostics.is_empty() {
        Ok((Project { root, sources, modules, includes, packages }, diagnostics))
    } else {
        Err(LoadError::Invalid { sources, diagnostics })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A throwaway project directory.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str, files: &[(&str, &str)]) -> Dir {
            let dir = std::env::temp_dir().join(format!("slab-proj-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            for (name, text) in files {
                let path = dir.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            Dir(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(p: &Project) -> Vec<&str> {
        p.modules.iter().filter(|m| !m.std).map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn loads_imports_transitively_once() {
        let d = Dir::new(
            "ok",
            &[
                ("main.slab", "import util; import maps::arena; fn main() {}"),
                ("util.slab", "import maps::arena; pub fn f() {}"),
                ("maps/arena.slab", "import util; pub fn g() {}"), // cycle: allowed
            ],
        );
        let p = load(&d.0.join("main.slab")).ok().expect("loads");
        assert_eq!(names(&p), ["main", "util", "maps::arena"]);
        assert_eq!(p.sources.files.len(), 3 + crate::stdlib::MODULES.len(), "three project files, then the standard library");
        assert!(p.sources.files[2].name.ends_with("arena.slab"));
    }

    #[test]
    fn overlay_replaces_the_file_on_disk() {
        let d = Dir::new("overlay", &[("main.slab", "import util; fn main() {}"), ("util.slab", "pub fn f() {}")]);
        let mut overlay = Overlay::default();
        overlay.insert(d.0.join("util.slab"), "pub fn g() {}".to_owned());
        let p = load_with(&d.0.join("main.slab"), &overlay).ok().expect("loads");
        // the overlay has the new function and no longer `f`
        assert!(p.sources.files[1].text.contains("fn g"), "{}", p.sources.files[1].text);
        assert!(!p.modules[1].program.items.iter().any(|i| matches!(i.kind, ItemKind::Fn(ref f) if f.name.name == "f")));
        assert_eq!(p.modules[1].program.items.len(), 1);
    }

    #[test]
    fn missing_module_is_reported_at_the_import() {
        let d = Dir::new("missing", &[("main.slab", "import nope::deep;\nfn main() {}")]);
        let Err(LoadError::Invalid { sources, diagnostics }) = load(&d.0.join("main.slab")) else { panic!() };
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message.contains("cannot find module `nope::deep`"));
        assert!(diagnostics[0].hint.as_deref().unwrap().contains("nope/deep.slab"));
        let r = sources.render(&diagnostics[0]);
        assert!(r.contains("main.slab:1:8"), "{r}");
    }

    #[test]
    fn syntax_errors_carry_their_file() {
        let d = Dir::new("syntax", &[("main.slab", "import broken; fn main() {}"), ("broken.slab", "fn f( {")]);
        let Err(LoadError::Invalid { sources, diagnostics }) = load(&d.0.join("main.slab")) else { panic!() };
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].file, 1);
        assert!(sources.render(&diagnostics[0]).contains("broken.slab"));
    }

    #[test]
    fn several_broken_files_are_all_reported() {
        let d = Dir::new("several", &[("main.slab", "import a; import b; import c;"), ("a.slab", "fn ("), ("b.slab", "fn g() {}"), ("c.slab", "let")]);
        let Err(LoadError::Invalid { diagnostics, .. }) = load(&d.0.join("main.slab")) else { panic!() };
        assert_eq!(diagnostics.len(), 2);
    }

    #[test]
    fn built_in_modules_are_not_files() {
        // `std` and `game` need no file, for the module, its submodules and its items alike
        let d = Dir::new("builtin", &[("main.slab", "import std::print; import game::*; import game::tag; import game::tag::{add}; import game::Entity as E; fn main() {}")]);
        let p = load(&d.0.join("main.slab")).ok().expect("loads");
        assert_eq!(names(&p), ["main"]);
    }

    #[test]
    fn root_cannot_be_imported() {
        let d = Dir::new("root", &[("main.slab", "import main;")]);
        let Err(LoadError::Invalid { diagnostics, .. }) = load(&d.0.join("main.slab")) else { panic!() };
        assert!(diagnostics[0].message.contains("cannot be imported"));
    }

    #[test]
    fn entry_point_lookup() {
        let d = Dir::new("entry", &[("main.slab", ""), ("other.slab", "")]);
        assert!(find_root_file(&d.0).unwrap().ends_with("main.slab"));
        assert!(find_root_file(&d.0.join("main.slab")).is_ok());
        assert!(find_root_file(&d.0.join("other.slab")).unwrap_err().contains("must be named `main.slab`"));
        assert!(find_root_file(&d.0.join("sub")).unwrap_err().contains("cannot read"));
        let empty = Dir::new("empty", &[("x/readme.txt", "")]);
        assert!(find_root_file(&empty.0.join("x")).unwrap_err().contains("no `Slab.toml`"));
    }

    #[test]
    fn windows_paths_are_plain() {
        assert_eq!(without_prefix(r"\\?\C:\Users\a\pack").as_deref(), Some(r"C:\Users\a\pack"));
        assert_eq!(without_prefix(r"\\?\UNC\nas\share\pack").as_deref(), Some(r"\\nas\share\pack"));
        // other prefixes have no plain form
        assert_eq!(without_prefix(r"\\?\Volume{b75e2c83}\pack"), None);
        assert_eq!(without_prefix("/home/a/pack"), None);
    }

    #[test]
    fn a_manifest_puts_the_root_module_in_src() {
        let d = Dir::new("manifest", &[("Slab.toml", "[project]\nname = \"p\"\n"), ("src/main.slab", "import util;"), ("src/util.slab", ""), ("src/deep/readme.txt", "")]);
        let dir = resolve(&d.0);
        let want = dir.join("src/main.slab");
        assert_eq!(resolve(&find_root_file(&d.0).unwrap()), want);
        assert_eq!(resolve(&find_root_file(&d.0.join("src")).unwrap()), want, "from inside the project, like Cargo");
        assert_eq!(resolve(&find_root_file(&d.0.join("src/deep")).unwrap()), want);
        assert_eq!(resolve(&find_root_file(&want).unwrap()), want);
        let p = load(&want).ok().expect("loads");
        assert_eq!(p.root, dir.join("src"), "modules are found next to src/main.slab");
        let bare = Dir::new("nosrc", &[("Slab.toml", "[project]\nname = \"p\"\n")]);
        assert!(find_root_file(&bare.0).unwrap_err().contains("expects the root module at"));
    }

    #[test]
    fn a_file_named_like_a_library_module_is_an_error() {
        let d = Dir::new("shadow", &[("main.slab", "import testing; fn main() {}"), ("testing.slab", "pub fn f() {}")]);
        match load(&d.0.join("main.slab")) {
            Err(LoadError::Invalid { diagnostics, .. }) => assert!(diagnostics[0].message.contains("module of the standard library"), "{}", diagnostics[0].message),
            _ => panic!("expected an error"),
        }
    }

    #[test]
    fn an_item_of_a_module_can_be_imported_by_its_path() {
        let d = Dir::new("item", &[("main.slab", "import util::clamp; import maps::arena::start as go; fn main() {}"), ("util.slab", "pub fn clamp() {}"), ("maps/arena.slab", "pub fn start() {}")]);
        let p = load(&d.0.join("main.slab")).ok().expect("loads");
        assert_eq!(names(&p), ["main", "util", "maps::arena"]);
    }

    const APP: &str = "[project]\nname = \"app\"\n[dependencies]\nlib = { path = \"../lib\" }\n";

    fn load_app(d: &Dir) -> Result<Project, String> {
        match load(&d.0.join("app/src/main.slab")) {
            Ok(p) => Ok(p),
            Err(LoadError::Io(m)) => Err(m),
            Err(LoadError::Invalid { sources, diagnostics }) => Err(diagnostics.iter().map(|d| format!("{}\n{}", sources.render(d), d.hint.clone().unwrap_or_default())).collect()),
        }
    }

    #[test]
    fn dependencies_are_modules_named_after_them() {
        let d = Dir::new(
            "deps",
            &[
                ("app/Slab.toml", APP),
                ("app/src/main.slab", "import lib::tools; import lib::helper as h; import util; fn main() {}"),
                ("app/src/util.slab", "import lib::{f};"),
                ("lib/Slab.toml", "[project]\nname = \"lib\"\n"),
                ("lib/src/main.slab", "import tools; import game::*; pub fn f() {}"),
                ("lib/src/tools.slab", "import helper::{g}; import main;"),
                ("lib/src/helper.slab", "pub fn g() {}"),
                ("lib/src/never.slab", "this is not slab"),
            ],
        );
        let Err(e) = load_app(&d) else { panic!("`import main;` in the dependency is an error") };
        assert!(e.contains("the root module `main` cannot be imported") && e.contains("tools.slab:1:"), "{e}");
        fs::write(d.0.join("lib/src/tools.slab"), "import helper::{g};").unwrap();
        let p = load_app(&d).unwrap_or_else(|e| panic!("{e}"));
        // the project's modules first, then the dependency's in order of first import, its main.slab last
        assert_eq!(names(&p), ["main", "lib::tools", "lib::helper", "util", "lib"]);
        let pkg: Vec<(usize, bool)> = p.modules.iter().filter(|m| !m.std).map(|m| (m.package, m.is_main)).collect();
        assert_eq!(pkg, [(0, true), (1, false), (1, false), (0, false), (1, true)]);
        assert_eq!((p.packages[1].name.as_str(), p.packages[1].prefix.as_str()), ("lib", "lib"));
        assert_eq!(p.packages[1].dir, resolve(&d.0.join("lib")));
        // the dependency's imports now say which module of the whole program they mean
        let imports = |m: usize| -> Vec<String> { p.modules[m].program.items.iter().filter_map(|i| if let ItemKind::Import(imp) = &i.kind { Some(imp.path.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join("::")) } else { None }).collect() };
        assert_eq!(imports(0), ["lib::tools", "lib::helper", "util"], "the project's own stay as they are");
        assert_eq!(imports(4), ["lib::tools", "game"]);
        assert_eq!(imports(1), ["lib::helper"]);
    }

    #[test]
    fn mistakes_in_dependencies() {
        let lib = |files: &[(&str, &str)]| {
            let mut all = vec![("app/Slab.toml", APP), ("app/src/main.slab", "import lib; fn main() {}")];
            all.extend_from_slice(files);
            let d = Dir::new("depmis", &all);
            load_app(&d).err().unwrap_or_else(|| panic!("should fail: {files:?}"))
        };
        assert!(lib(&[]).contains("Slab.toml:4: the dependency `lib`: there is no folder"));
        assert!(lib(&[("lib/src/main.slab", "")]).contains("has no Slab.toml, so it is not a slab project"));
        assert!(lib(&[("lib/Slab.toml", "[project]\nname = \"lib\"\n")]).contains("expects the root module at"));
        assert!(lib(&[("lib/Slab.toml", "[project]\nnme = \"lib\"\n"), ("lib/src/main.slab", "")]).contains("unknown key `nme`"));
        let cycle = lib(&[("lib/Slab.toml", "[project]\nname = \"lib\"\n[dependencies]\nback = { path = \"../app\" }\n"), ("lib/src/main.slab", "")]);
        assert!(cycle.contains("a cycle: app -> lib -> app"), "{cycle}");
        let twice = lib(&[("lib/Slab.toml", "[project]\nname = \"lib\"\n[dependencies]\nshared = { path = \"../shared\" }\nagain = { path = \"../shared\" }\n"), ("lib/src/main.slab", ""), ("shared/Slab.toml", "[project]\nname = \"shared\"\n"), ("shared/src/main.slab", "")]);
        assert!(twice.contains("which is already the dependency `lib::shared`") && twice.contains("not supported yet"), "{twice}");
        // a module of the project with the name of a dependency
        let e = lib(&[("app/src/lib.slab", ""), ("lib/Slab.toml", "[project]\nname = \"lib\"\n"), ("lib/src/main.slab", "")]);
        assert!(e.contains("`lib` is a dependency, so the module `lib` next to `main.slab` is never used"), "{e}");
        let e = lib(&[("app/src/main.slab", "import lib::no::such;"), ("lib/Slab.toml", "[project]\nname = \"lib\"\n"), ("lib/src/main.slab", "")]);
        assert!(e.contains("cannot find module `lib::no::such`") && e.contains("the dependency `lib` has no file `no/such.slab`"), "{e}");
        let e = lib(&[("app/src/main.slab", "import lib::main;"), ("lib/Slab.toml", "[project]\nname = \"lib\"\n"), ("lib/src/main.slab", "")]);
        assert!(e.contains("is imported by the dependency's name: `import lib;`"), "{e}");
    }

    #[test]
    fn the_language_server_goes_on_without_a_broken_dependency() {
        let d = Dir::new("tolerant", &[("app/Slab.toml", APP), ("app/src/main.slab", "import lib::x; import util; fn main() {}"), ("app/src/util.slab", "")]);
        let (p, diagnostics) = load_tolerant(&d.0.join("app/src/main.slab"), &Overlay::default()).expect("loads");
        assert_eq!(names(&p), ["main", "util"]);
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message.contains("the dependency `lib` could not be loaded") && diagnostics[0].hint.as_deref().unwrap().contains("there is no folder"), "{:?}", diagnostics[0]);
    }

    #[test]
    fn a_dependency_includes_files_from_its_own_folder() {
        let d = Dir::new("depinc", &[("app/Slab.toml", APP), ("app/src/main.slab", "import lib; fn main() {}"), ("lib/Slab.toml", "[project]\nname = \"lib\"\n"), ("lib/src/main.slab", "pub global t: str = include_str!(\"data/t.txt\");"), ("lib/data/t.txt", "hi")]);
        let p = load_app(&d).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(p.includes, [resolve(&d.0.join("lib")).join("data/t.txt")]);
        let watched = included_files(&d.0.join("app"));
        assert!(watched.contains(&resolve(&d.0.join("lib")).join("Slab.toml")) && watched.iter().any(|f| f.ends_with("lib/src/main.slab")), "{watched:?}");
    }
}
