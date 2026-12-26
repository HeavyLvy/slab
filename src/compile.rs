//! The whole pipeline: project files -> parse -> check -> HIR -> IR -> data pack.

use std::collections::HashMap;
use std::path::Path;

use crate::build_command;
use crate::codegen;
use crate::commands;
use crate::ids;
use crate::cost;
use crate::datapack::{DataPack, IncludedPack, ResourceLocation, TARGETS, Target, Word};
use crate::diag::{Diagnostic, Severity, SourceMap};
use crate::lint;
use crate::lower;
use crate::manifest::{self, Manifest};
use crate::mods;
use crate::optimize;
use crate::project::{self, LoadError};
use crate::sema;
use crate::versions;

#[derive(Clone, Default)]
pub struct Options {
    /// The data pack namespace (also the objective and storage prefix). Defaults to the project
    /// directory's name.
    pub namespace: Option<String>,
    pub description: Option<String>,
    /// A failed `unwrap()` also runs `datapack disable` for the pack (`--abort-on-unwrap`).
    pub abort_on_unwrap: bool,
    /// The pack id `datapack disable` uses; defaults to `file/<namespace>` (`--pack-id`).
    pub pack_id: Option<String>,
    /// The Minecraft version to build for, such as `26.4` (`--minecraft`; default: the newest one
    /// `Slab.toml` lists, else the newest there is).
    pub minecraft: Option<String>,
    /// Set the game's `max_command_sequence_length` to this when the pack loads (`--command-limit`;
    /// default: `Slab.toml`, else leave it alone).
    pub command_limit: Option<i32>,
    /// Commands a `task fn` may use per tick (`--task-budget`; default: `Slab.toml`, else 30,000).
    pub task_budget: Option<i32>,
    /// Also build the `#[test]` functions (`slab test`).
    pub tests: bool,
    /// Also build the `#[scenario]` functions (`slab bench`).
    pub scenarios: bool,
    /// With `tests`: every test is strict about failed commands unless it says `lenient`
    /// (`slab test --strict-commands`; default: `[test] strict-commands` in `Slab.toml`).
    pub strict_commands: Option<bool>,
    /// How much to optimize (`--optimize`; default: `[build] optimize` in `Slab.toml`, else normal).
    pub optimize: Option<optimize::Level>,
    /// Functions that files outside the slab code run by name (the packs of `include-pack`), so
    /// that they keep their files when they are inlined. [`build`] fills it in.
    pub named_elsewhere: Vec<ResourceLocation>,
}

/// A `#[test]` of the built pack.
pub struct TestCase {
    /// As written in the source: `ring_closes`, or `maps::ring_closes`.
    pub name: String,
    /// The function that starts it.
    pub function: ResourceLocation,
    /// `file:line` of the test, for reports.
    pub at: String,
    /// `#[test(strict_commands)]`: a command that fails is a failure of the test.
    pub strict_commands: bool,
    /// `#[test(max_commands(N))]`: the most commands one tick may run during the test.
    pub max_commands: Option<u32>,
    /// A `#[scenario]` (built with `Options::scenarios`): measured by `slab bench`, never run by
    /// `slab test`. Its end says how many ticks it took.
    pub scenario: bool,
}

pub struct Compiled {
    pub pack: DataPack,
    pub namespace: String,
    /// The project directory: the one with `Slab.toml`, or the one with `main.slab`.
    pub project_dir: std::path::PathBuf,
    pub target: Target,
    /// Where the output goes unless told otherwise: `<project>/build`, and `<project>/build/26.4`
    /// in a project for several versions.
    pub build_dir: std::path::PathBuf,
    pub warnings: Vec<Diagnostic>,
    pub sources: SourceMap,
    /// The `#[test]` functions, when built with `Options::tests`, and the `#[scenario]` functions,
    /// when built with `Options::scenarios`.
    pub tests: Vec<TestCase>,
}

pub enum CompileError {
    /// The project could not be found or read.
    Io(String),
    /// Mistakes in the program, with the files to render them against.
    Source { sources: SourceMap, errors: Vec<Diagnostic>, warnings: Vec<Diagnostic> },
    /// The generated pack was rejected: a compiler bug or a limit of the backend.
    Backend(String),
}

impl CompileError {
    /// The error text as the command line prints it.
    pub fn render(&self) -> String {
        match self {
            CompileError::Io(m) => format!("error: {m}\n"),
            CompileError::Backend(m) => format!("error: {m}\n"),
            CompileError::Source { sources, errors, warnings } => {
                let mut out = String::new();
                for d in errors.iter().chain(warnings) {
                    out.push_str(&sources.render(d));
                    out.push('\n');
                }
                let n = errors.len();
                out.push_str(&format!("error: could not compile due to {n} error{}\n", if n == 1 { "" } else { "s" }));
                out
            }
        }
    }
}

/// `my-project` -> `my_project`: a valid namespace derived from the directory name.
pub fn default_namespace(root: &Path) -> String {
    let dir = project::resolve(root);
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ns: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    if ns.is_empty() { "slab".to_owned() } else { ns }
}

pub fn validate_namespace(ns: &str) -> Result<(), String> {
    ResourceLocation::new(ns, "x").map_err(|e| format!("invalid namespace `{ns}`: {}", e.message()))?;
    // it doubles as the name of the scoreboard objective and of the codegen's storage ids
    Word::new(ns).map_err(|_| format!("invalid namespace `{ns}`: use letters, digits, `_`, `-`, `.` or `+`"))?;
    if ns.chars().any(|c| c.is_ascii_uppercase()) {
        return Err(format!("invalid namespace `{ns}`: namespaces are lowercase"));
    }
    Ok(())
}

/// Result of checking without generating anything.
pub struct Checked {
    pub sources: SourceMap,
    pub warnings: Vec<Diagnostic>,
    /// Of the newest version.
    pub functions: usize,
    pub modules: usize,
    /// The versions it was checked for, oldest first.
    pub targets: Vec<Target>,
}

/// A project that was read but not checked: what every version it is built for starts from.
struct Loaded {
    project: project::Project,
    project_dir: std::path::PathBuf,
    manifest: Option<Manifest>,
}

fn load(entry: &Path) -> Result<Loaded, CompileError> {
    let root_file = project::find_root_file(entry).map_err(CompileError::Io)?;
    let project = match project::load(&root_file) {
        Ok(p) => p,
        Err(LoadError::Io(m)) => return Err(CompileError::Io(m)),
        Err(LoadError::Invalid { sources, diagnostics }) => return Err(CompileError::Source { sources, errors: diagnostics, warnings: Vec::new() }),
    };
    // a mistake in Slab.toml is reported even when only checking
    let (project_dir, manifest) = project_manifest(&project.root)?;
    Ok(Loaded { project, project_dir, manifest })
}

impl Loaded {
    /// Type-checks the code there is for `target`.
    fn check(&self, target: Target) -> Result<sema::Checked, CompileError> {
        dependencies_cover(&self.project, target)?;
        let selected = versions::select(&self.project.modules, target);
        let mut lints = lint_warnings(&self.project, &lint_rules(&self.project_dir, self.manifest.as_ref()));
        let mut in_dependencies = dependency_errors(&self.project);
        let (mut errors, mut warnings) = match sema::check_modules(&selected.inputs(&self.project.modules)) {
            Ok(mut checked) => {
                let outside = outside_of(&self.project);
                let mut missing = ids::check(&checked.hir, target, outside.others());
                missing.extend(commands::check(&checked.hir, target, &outside));
                let (mut doubts, missing): (Vec<_>, Vec<_>) = missing.into_iter().partition(|d| d.severity == Severity::Warning);
                checked.warnings.append(&mut doubts);
                if selected.errors.is_empty() && missing.is_empty() && in_dependencies.is_empty() {
                    checked.warnings.append(&mut lints);
                    self.drop_dependency_warnings(&mut checked.warnings);
                    return Ok(checked);
                }
                (missing, checked.warnings)
            }
            Err(report) => (report.errors, report.warnings),
        };
        selected.explain(&mut errors);
        errors.extend(selected.errors);
        errors.append(&mut in_dependencies);
        self.drop_dependency_warnings(&mut warnings);
        errors.sort_by_key(|d| (d.file, d.span.start));
        warnings.append(&mut lints);
        Err(CompileError::Source { sources: self.project.sources.clone(), errors, warnings })
    }
}

impl Loaded {
    /// Warnings about the code of a dependency are for its own build (`slab check` in its folder).
    fn drop_dependency_warnings(&self, warnings: &mut Vec<Diagnostic>) {
        let theirs: Vec<usize> = self.project.modules.iter().filter(|m| !m.std && m.package != 0).map(|m| m.file).collect();
        warnings.retain(|d| !theirs.contains(&d.file));
    }
}

/// The versions `Slab.toml` lists, oldest first: the newest there is when it lists none.
fn listed(manifest: Option<&Manifest>) -> Result<Vec<Target>, String> {
    let named = manifest.map_or(&[][..], |m| &m.minecraft);
    if named.is_empty() {
        return Ok(vec![Target::LATEST]);
    }
    let named = named.iter().map(|v| Target::parse(v)).collect::<Result<Vec<_>, _>>()?;
    Ok(TARGETS.iter().filter(|t| named.contains(t)).copied().collect())
}

/// The versions the project at `entry` is for, oldest first (`slab build --all`).
pub fn targets(entry: &Path) -> Result<Vec<Target>, CompileError> {
    let root_file = project::find_root_file(entry).map_err(CompileError::Io)?;
    let (_, manifest) = project_manifest(root_file.parent().unwrap_or(Path::new(".")))?;
    listed(manifest.as_ref()).map_err(CompileError::Io)
}

/// [`targets`] for the language server: the newest version when `Slab.toml` cannot be read.
pub fn targets_for(root: &Path) -> Vec<Target> {
    project_manifest(root).ok().and_then(|(_, m)| listed(m.as_ref()).ok()).unwrap_or_else(|| vec![Target::LATEST])
}

fn outside(project_dir: &Path, manifest: Option<&Manifest>) -> commands::Outside {
    commands::Outside {
        uses: manifest.map(|m| m.uses.clone()).unwrap_or_default(),
        commands: manifest.map(|m| m.commands.clone()).unwrap_or_default(),
        namespace: manifest.map_or_else(|| default_namespace(project_dir), Manifest::namespace),
        mods: mods::load(project_dir),
    }
}

/// What the project may use besides Minecraft itself: also the mods and packs (`uses`) and the
/// commands its dependencies use.
pub fn outside_of(project: &project::Project) -> commands::Outside {
    let mut outside = outside(&project.packages[0].dir, project.packages[0].manifest.as_ref());
    for m in project.packages.iter().skip(1).filter_map(|p| p.manifest.as_ref()) {
        for (list, more) in [(&mut outside.uses, &m.uses), (&mut outside.commands, &m.commands)] {
            for name in more {
                if !list.contains(name) {
                    list.push(name.clone());
                }
            }
        }
    }
    outside
}

/// What the project may use besides Minecraft itself, for the language server.
pub fn outside_for(root: &Path) -> commands::Outside {
    match project_manifest(root) {
        Ok((dir, manifest)) => outside(&dir, manifest.as_ref()),
        Err(_) => outside(root, None),
    }
}

/// The style warnings of the project's own modules (not the library's, nor its dependencies').
pub fn lint_warnings(project: &project::Project, rules: &lint::Rules) -> Vec<Diagnostic> {
    project.modules.iter().filter(|m| !m.std && m.package == 0).flat_map(|m| lint::warnings(&m.program, m.file, rules)).collect()
}

/// Mistakes in the code of dependencies that only show once it is part of another pack: a
/// command that names the dependency's own storage.
pub fn dependency_errors(project: &project::Project) -> Vec<Diagnostic> {
    let namespace = |p: &project::Package| p.manifest.as_ref().map_or_else(|| default_namespace(&p.dir), Manifest::namespace);
    project.modules.iter().filter(|m| !m.std && m.package != 0).flat_map(|m| lint::dependency_storage(&m.program, m.file, &namespace(&project.packages[m.package]))).collect()
}

/// A dependency must be for the Minecraft version being built.
fn dependencies_cover(project: &project::Project, target: Target) -> Result<(), CompileError> {
    for p in project.packages.iter().skip(1) {
        let versions = listed(p.manifest.as_ref()).map_err(CompileError::Io)?;
        if !versions.contains(&target) {
            let names: Vec<&str> = versions.iter().map(|t| t.name).collect();
            return Err(CompileError::Io(format!(
                "the dependency `{}` ({}) is for Minecraft {}, not {target}: its {} must list every version this project is built for",
                p.prefix,
                p.dir.display(),
                names.join(", "),
                manifest::FILE
            )));
        }
    }
    Ok(())
}

/// The modules (by number) that belong to a dependency, with what code generation needs to know
/// about it: dependencies come before the projects that use them (in a walk that visits a
/// package after its dependencies), and each has its own `task-budget`.
fn dependency_modules(project: &project::Project) -> HashMap<usize, codegen::FromDependency> {
    fn walk(project: &project::Project, at: usize, order: &mut Vec<usize>) {
        for &(_, d) in &project.packages[at].deps {
            walk(project, d, order);
        }
        order.push(at);
    }
    let mut order = Vec::new();
    walk(project, 0, &mut order);
    project
        .modules
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.std && m.package != 0)
        .map(|(i, m)| (i, codegen::FromDependency { order: order.iter().position(|&p| p == m.package).unwrap_or(0), task_budget: project.packages[m.package].manifest.as_ref().and_then(|x| x.task_budget) }))
        .collect()
}

fn lint_rules(project_dir: &Path, manifest: Option<&Manifest>) -> lint::Rules {
    let namespace = manifest.map_or_else(|| default_namespace(project_dir), Manifest::namespace);
    lint::Rules { naming: manifest.and_then(|m| m.naming).unwrap_or(true), own_storage: manifest.and_then(|m| m.own_storage).unwrap_or(true).then_some(namespace) }
}

/// The warnings `[lint]` in `Slab.toml` (looked for from the source root `root`) leaves on.
pub fn lint_rules_for(root: &Path) -> lint::Rules {
    match project_manifest(root) {
        Ok((dir, manifest)) => lint_rules(&dir, manifest.as_ref()),
        Err(_) => lint_rules(root, None),
    }
}

/// Parses and type-checks a project, for every version it lists.
pub fn check(entry: &Path) -> Result<Checked, CompileError> {
    let loaded = load(entry)?;
    let targets = listed(loaded.manifest.as_ref()).map_err(CompileError::Io)?;
    let modules = loaded.project.modules.iter().filter(|m| !m.std).count();
    let (mut functions, mut errors, mut warnings) = (0, Vec::new(), Vec::new());
    for &target in &targets {
        // some limits only show when the commands are made, so make them (tests and scenarios too) and drop them
        let result = loaded.check(target).and_then(|checked| {
            functions = checked.hir.fns.iter().filter(|f| !f.std).count();
            generate(&loaded, checked, target, &Options { tests: true, scenarios: true, ..Options::default() })
        });
        match result {
            Ok(c) => warnings.push((target, c.warnings)),
            Err(CompileError::Source { errors: e, warnings: w, .. }) => {
                errors.push((target, e));
                warnings.push((target, w));
            }
            Err(other) => return Err(other),
        }
    }
    let failed = !errors.is_empty();
    for t in &targets {
        // a version without errors counts too, for telling apart what only some versions have
        if !errors.iter().any(|(e, _)| e == t) {
            errors.push((*t, Vec::new()));
        }
    }
    let (errors, warnings, sources) = (versions::merge(errors), versions::merge(warnings), loaded.project.sources);
    if failed { Err(CompileError::Source { sources, errors, warnings }) } else { Ok(Checked { functions, modules, warnings, sources, targets }) }
}

/// The `Slab.toml` of the project whose source root is `root` (`<project>/src`), and the project's
/// directory. A project without one is the source root itself.
fn project_manifest(root: &Path) -> Result<(std::path::PathBuf, Option<Manifest>), CompileError> {
    let dir = project::project_dir(root);
    let manifest = if dir != project::resolve(root) { Some(manifest::load(&dir).map_err(CompileError::Io)?) } else { None };
    Ok((dir, manifest))
}

/// A warning for every entry point that is estimated to run more commands in one tick than the
/// game allows (`cost.rs`): the game would stop it halfway without a message.
fn limit_warnings(pack: &DataPack, info: &lower::LowerInfo, program: &crate::ir::Program, namespace: &str, sources: &SourceMap, limit: u64) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut entries: Vec<_> = program.origins.iter().collect();
    entries.sort_by_key(|(name, _)| name.as_str());
    for (name, (file, span)) in entries {
        let Ok(id) = ResourceLocation::new(namespace, name) else { continue };
        let est = cost::estimate(pack, &info.loops, &id);
        // Only what always runs is counted, but a function that returns early still has its later
        // lines counted (about a third too many in the worst code seen), so there is room: the
        // warning is for code that is clearly too long, not for code near the limit.
        if est.low <= limit + limit / 4 {
            continue;
        }
        let mut d = Diagnostic::warning(format!("`{name}` runs about {} commands in one tick, and the game stops a function after {} without saying so", with_commas(est.low), with_commas(limit)), *span)
            .in_file(*file);
        d = match est.heaviest.as_ref().filter(|h| h.total > limit / 2) {
            Some(h) => {
                let at = h.origin.and_then(|(f, s)| sources.files.get(f).map(|sf| format!(" at {}:{}", sf.name, sf.line_col(s.start as usize).0)));
                d.hint(format!("the loop{} runs {} times at about {} commands each; do less per iteration, or spread the work over several ticks", at.unwrap_or_default(), h.trips, with_commas(h.per_trip)))
            }
            None => d.hint("do less in one call, or spread the work over several ticks"),
        };
        out.push(d);
    }
    out
}

fn with_commas(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Compiles a project to a data pack for one Minecraft version. Settings come from the command
/// line, then `Slab.toml`.
pub fn compile(entry: &Path, opts: &Options) -> Result<Compiled, CompileError> {
    let loaded = load(entry)?;
    let target = chosen_target(opts, loaded.manifest.as_ref())?;
    let checked = loaded.check(target)?;
    generate(&loaded, checked, target, opts)
}

/// The version to build for: `--minecraft`, else the newest one `Slab.toml` lists.
fn chosen_target(opts: &Options, manifest: Option<&Manifest>) -> Result<Target, CompileError> {
    match &opts.minecraft {
        Some(v) => Target::parse(v).map_err(CompileError::Io),
        None => Ok(listed(manifest).map_err(CompileError::Io)?.last().copied().unwrap_or_default()),
    }
}

/// `<project>/build`, and `<project>/build/26.4` in a project for several versions.
fn build_dir(project_dir: &Path, manifest: Option<&Manifest>, target: Target) -> std::path::PathBuf {
    let mut dir = project_dir.join("build");
    if manifest.is_some_and(|m| m.minecraft.len() > 1) {
        dir.push(target.name);
    }
    dir
}

/// What `slab build`, `slab test` and `slab bench` make: runs the `command` of `[build]` in
/// `Slab.toml` when it is due (not with `skip_command`, which is `--no-build-command`), compiles,
/// and merges the packs of `include-pack` into the result. [`compile`] and [`check`], which the
/// language server and `slab check` use, never run a command.
pub fn build(entry: &Path, opts: &Options, skip_command: bool) -> Result<Compiled, CompileError> {
    // first, because what the command makes can be source code or a file of `include_bytes!`
    if !skip_command {
        run_build_command(entry, opts)?;
    }
    let Some(m) = build_manifest(entry)? else { return compile(entry, opts) };
    let root_file = project::find_root_file(entry).map_err(CompileError::Io)?;
    let project_dir = project::project_dir(root_file.parent().unwrap_or(Path::new(".")));
    // read first: the functions of ours that they run must keep their files when inlined
    let mut packs = Vec::new();
    for path in &m.include_pack {
        let pack = build_command::read_pack(&project_dir, path).map_err(|e| {
            let skipped = if skip_command && m.build_command.is_some() { " (the build command, which may make it, did not run: --no-build-command)" } else { "" };
            CompileError::Io(format!("{e}{skipped}"))
        })?;
        packs.push(pack);
    }
    let mut opts = opts.clone();
    opts.named_elsewhere.extend(packs.iter().flat_map(IncludedPack::functions_named));
    let mut compiled = compile(entry, &opts)?;
    for pack in packs {
        compiled.pack.include(pack).map_err(CompileError::Io)?;
    }
    Ok(compiled)
}

/// Runs the `command` of `[build]` for the version `opts` builds, when it is due. True when it ran.
/// [`build`] does this first; `slab build --watch` does it on its own, before it notes the files.
pub fn run_build_command(entry: &Path, opts: &Options) -> Result<bool, CompileError> {
    let Some(m) = build_manifest(entry)? else { return Ok(false) };
    let Some(argv) = m.build_command.as_deref() else { return Ok(false) };
    let project_dir = project::project_dir(project::find_root_file(entry).map_err(CompileError::Io)?.parent().unwrap_or(Path::new(".")));
    let target = chosen_target(opts, Some(&m))?;
    let cmd = build_command::BuildCommand { argv, inputs: m.build_inputs.as_deref(), include_pack: &m.include_pack };
    let place = build_command::Place { project_dir: &project_dir, build_dir: &build_dir(&project_dir, Some(&m), target), target };
    build_command::run_if_due(&cmd, &place).map_err(CompileError::Io)
}

/// The `Slab.toml` of the project at `entry`, when it has a `command` or `include-pack` under `[build]`.
fn build_manifest(entry: &Path) -> Result<Option<Manifest>, CompileError> {
    let root_file = project::find_root_file(entry).map_err(CompileError::Io)?;
    let (_, manifest) = project_manifest(root_file.parent().unwrap_or(Path::new(".")))?;
    Ok(manifest.filter(|m| m.build_command.is_some() || !m.include_pack.is_empty()))
}

fn generate(loaded: &Loaded, checked: sema::Checked, target: Target, opts: &Options) -> Result<Compiled, CompileError> {
    let Loaded { project, project_dir, manifest } = loaded;
    let namespace = opts.namespace.clone().or_else(|| manifest.as_ref().map(Manifest::namespace)).unwrap_or_else(|| default_namespace(project_dir));
    validate_namespace(&namespace).map_err(CompileError::Io)?;
    let manifest_description = manifest.as_ref().and_then(|m| m.description.clone()).filter(|d| !d.trim().is_empty());
    let description = opts.description.clone().or(manifest_description).unwrap_or_else(|| format!("{namespace} (compiled by slab)"));
    let abort_on_unwrap = opts.abort_on_unwrap || manifest.as_ref().and_then(|m| m.abort_on_unwrap).unwrap_or(false);
    let pack_id = opts.pack_id.clone().or_else(|| manifest.as_ref().and_then(|m| m.pack_id.clone())).unwrap_or_else(|| format!("file/{namespace}"));

    // the largest of the project's and its dependencies': their code runs in this pack too
    let command_limit = opts.command_limit.or(project.packages.iter().filter_map(|p| p.manifest.as_ref()?.command_limit).max());
    let task_budget = opts.task_budget.or(manifest.as_ref().and_then(|m| m.task_budget)).unwrap_or(30_000);
    let mut gen_opts = codegen::GenOptions { sources: &project.sources, abort_on_unwrap, pack_id, command_limit, task_budget, slice_costs: HashMap::new(), tests: opts.tests, scenarios: opts.scenarios, strict_default: opts.strict_commands.or(manifest.as_ref().and_then(|m| m.test_strict)).unwrap_or(false), dependencies: dependency_modules(project) };
    let level = opts.optimize.or(manifest.as_ref().and_then(|m| m.optimize)).unwrap_or_default();
    let generate_and_lower = |gen_opts: &codegen::GenOptions| -> Result<(crate::ir::Program, DataPack, lower::LowerInfo), CompileError> {
        let mut program = codegen::generate(&checked.hir, &namespace, &description, gen_opts).map_err(|errors| CompileError::Source { sources: project.sources.clone(), errors, warnings: checked.warnings.clone() })?;
        optimize::optimize(&mut program, level, &opts.named_elsewhere).map_err(CompileError::Backend)?;
        let (pack, info) = lower::lower_with_info(&program).map_err(|e| CompileError::Backend(format!("the backend rejected the program: {e}")))?;
        Ok((program, pack, info))
    };
    let (mut program, mut pack, mut info) = generate_and_lower(&gen_opts)?;
    if !info.slices.is_empty() {
        // a task suspends when its budget of commands is spent, so it has to know what each trip of
        // its loops and each of its states cost: measure them in the first pack and generate again
        // with the numbers (only constants change, so the costs stay the same)
        let none = HashMap::new();
        gen_opts.slice_costs = info.slices.iter().map(|(n, id)| (*n, cost::estimate(&pack, &none, id).high)).collect();
        (program, pack, info) = generate_and_lower(&gen_opts)?;
    }
    pack.set_target(target);
    if opts.tests || opts.scenarios {
        // what `slab test` and `slab bench` run before each test: the pack as it is just after loading
        let id = |name: &str| ResourceLocation::new(&namespace, name).map_err(|e| CompileError::Backend(e.to_string()));
        let mut reset = crate::datapack::Function::new();
        reset.push(crate::datapack::Command::call(id("_uninstall")?));
        reset.push(crate::datapack::Command::call(id("_init")?));
        if program.load_in_own_chains {
            for f in program.functions.iter().filter(|f| f.entry == Some(crate::ir::Entry::Load)) {
                reset.push(crate::datapack::Command::call(id(&f.name)?));
            }
        }
        pack.add_function(id("_test_reset")?, reset).map_err(|e| CompileError::Backend(e.to_string()))?;
    }
    let mut too_long = limit_warnings(&pack, &info, &program, &namespace, &project.sources, command_limit.map_or(cost::LIMIT, |l| l.max(0) as u64));
    let problems = pack.validate();
    if !problems.is_empty() {
        let list: Vec<String> = problems.iter().map(|d| format!("  {d}")).collect();
        return Err(CompileError::Backend(format!("the generated data pack is invalid (this is a bug or a backend limit):\n{}", list.join("\n"))));
    }
    let mut warnings: Vec<Diagnostic> = checked.warnings.into_iter().filter(|d| d.severity == Severity::Warning).collect();
    warnings.append(&mut too_long);
    let tests = program
        .tests
        .iter()
        .filter_map(|t| {
            let function = ResourceLocation::new(&namespace, &t.function).ok()?;
            let at = project.sources.files.get(t.origin.0).map_or_else(String::new, |f| format!("{}:{}", f.name, f.line_col(t.origin.1.start as usize).0));
            Some(TestCase { name: t.name.clone(), function, at, strict_commands: t.strict_commands, max_commands: t.max_commands, scenario: t.scenario })
        })
        .collect();
    let build_dir = build_dir(project_dir, manifest.as_ref(), target);
    Ok(Compiled { pack, namespace, project_dir: project_dir.clone(), target, build_dir, warnings, sources: project.sources.clone(), tests })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    /// A throwaway project directory.
    pub(crate) struct Dir(pub PathBuf);

    impl Dir {
        pub fn new(tag: &str, files: &[(&str, &str)]) -> Dir {
            // tests run in parallel inside one process, so every directory needs its own name
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("slab-compile-{}-{n}-{tag}", std::process::id()));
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

    fn build(files: &[(&str, &str)]) -> Compiled {
        build_at(optimize::Level::Normal, files)
    }

    fn build_at(level: optimize::Level, files: &[(&str, &str)]) -> Compiled {
        let d = Dir::new("t", files);
        match compile(&d.0, &Options { namespace: Some("t".into()), optimize: Some(level), ..Options::default() }) {
            Ok(c) => c,
            Err(e) => panic!("{}", e.render()),
        }
    }

    fn fn_text(c: &Compiled, id: &str) -> String {
        c.pack.function(&ResourceLocation::parse(id).unwrap()).unwrap_or_else(|| panic!("no function {id}")).render()
    }

    fn build_for(version: &str, files: &[(&str, &str)]) -> Result<Compiled, String> {
        let d = Dir::new("v", files);
        compile(&d.0, &Options { namespace: Some("t".into()), minecraft: Some(version.into()), ..Options::default() }).map_err(|e| e.render())
    }

    #[test]
    fn files_are_put_into_the_pack() {
        // 1100 words and 66000 bytes: long lists; "abcdefgh": a short one
        let (words, bytes) = ("abcd".repeat(1100), "z".repeat(66_000));
        let build = |main: &str| build_for("26.4", &[("words.bin", &words), ("bytes.bin", &bytes), ("few.bin", "abcdefgh"), ("text.txt", "a\r\n$(b)"), ("main.slab", main)]);
        let c = build(
            r#"
            global few: list<int> = include_words!("few.bin");
            global words: list<int> = include_words!("words.bin");
            global bytes: list<int> = include_bytes!("bytes.bin",);
            const TEXT: str = include_str!("text.txt");
            global text: str = TEXT;
            struct Rom { data: list<int> }
            fn reset() { words = include_words!("words.bin"); }
            fn rom() -> Rom { return Rom { data: include_words!("words.bin") }; }
            "#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let init = fn_text(&c, "t:_init");
        assert!(init.contains("set value [1684234849,1751606885]\n"), "{init}");
        assert!(init.contains("run function t:_data/words\n") && init.contains("run function t:_data/bytes\n"), "{init}");
        assert!(init.contains("text set value \"a\\n\\u0024(b)\""), "{init}");
        let put = "function t:_data/0_0\ndata modify storage t:globals words append from storage t:macro ints[]\ndata remove storage t:macro ints\n";
        assert_eq!(fn_text(&c, "t:_data/words"), format!("data modify storage t:globals words set value []\n{put}"));
        // the same file again: the same function
        assert!(fn_text(&c, "t:reset").contains(put) && fn_text(&c, "t:rom").contains("function t:_data/0_0\n"));
        let piece = |id: &str| fn_text(&c, id).lines().nth(1).unwrap().to_owned();
        assert!(piece("t:_data/0_0").starts_with("data modify storage t:macro ints set value [I;1684234849,1684234849,"));
        assert_eq!((piece("t:_data/1_0").matches("122").count(), piece("t:_data/1_1").matches("122").count()), (65_536, 464));
        assert_eq!(c.pack.functions().filter(|(id, _)| id.path().starts_with("_data/")).count(), 5);

        let err = |main: &str| build(main).err().unwrap_or_else(|| panic!("should not compile: {main}"));
        let e = err("import std::*;\n#[load] fn f() {\n    print(include_bytes!(\"no/such.bin\").len());\n}");
        assert!(e.contains("cannot find the file `no/such.bin`") && e.contains("main.slab:3:26"), "{e}");
        assert!(err("const C: list<int> = include_words!(\"few.bin\");").contains("can only be the whole value of a `global`"));
        assert!(err("global g: str = include_words!(\"few.bin\");").contains("mismatched types"));
        assert!(err("fn f(p: str) { let x = include_str!(p); }").contains("needs the path of a file in quotes"));
        assert!(err("macro m() { let a = 1; }\nfn f() { let x = m!(); }").contains("`m!` cannot be used as a value"));
        assert!(err("macro include_str(x) { let a = 1; }").contains("part of the language"));
        // in a macro, the path is written there, and the mistake is reported there
        assert!(err("macro m() { let a = include_str!(\"gone\"); }\nfn f() { m!(); }").contains("main.slab:1:34"));
        let e = build_for("1.21.1", &[("t.txt", "a\nb"), ("main.slab", "global g: str = include_str!(\"t.txt\");")]).err().expect("no line breaks there");
        assert!(e.contains("text cannot have a line break in Minecraft 1.21.1"), "{e}");
    }

    #[test]
    fn a_command_that_is_too_long_is_refused() {
        // the game would not load the function that has it, `_init` in this case
        let list = |n: usize| format!("global g: list<int> = [{}];", vec!["-2000000000"; n].join(","));
        assert!(build_for("26.4", &[("main.slab", &list(100_000))]).is_ok());
        let e = build_for("26.4", &[("main.slab", &list(170_000))]).err().expect("too long");
        assert!(e.contains("the game reads at most 2000000") && e.contains("include_words!"), "{e}");
    }

    #[test]
    fn a_command_is_one_line() {
        let c = build_main("fn f(n: int, s: str) { /say hi  there; /give @a stone $(n); /tellraw @a {text:\"$(s)\",color:\"red\"}; }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("say hi  there\n"), "{f}");
        let helpers: Vec<String> = c.pack.functions().filter(|(id, _)| id.path().starts_with("f/m")).map(|(_, f)| f.render()).collect();
        assert_eq!(helpers, ["$give @a stone $(h0)\n", "$tellraw @a {text:\"$(h0)\",color:\"red\"}\n"]);
        let e = build_for("26.3", &[("main.slab", "#[load]\nfn boot() {\n    /effect give @a minecraft:freezing 5;\n}\n")]).err().expect("not there yet");
        assert!(e.contains("the effect `minecraft:freezing` is only there since Minecraft 26.4") && e.contains("main.slab:3:21"), "{e}");
    }

    #[test]
    fn parsing_a_command_only_reads_it() {
        let c = build_main("global T: str = \"\";\nfn f() { match command::parse(T) { Ok(cmd) => { run_command(cmd); } Err(_) => {} } }");
        let helpers: Vec<String> = c.pack.functions().filter(|(id, _)| id.path().contains("command__parse")).map(|(_, f)| f.render()).collect();
        // the game reads both lines before it runs the first, which ends the function
        assert!(helpers.iter().any(|h| h == "return 1\n$$(h0)\n"), "{helpers:?}");
        let e = build_for("26.4", &[("main.slab", "import game::*;\nglobal T: str = \"\";\n#[load]\nfn boot() {\n    run_command(T);\n}\n")]).err().expect("the text is not known");
        assert!(e.contains("slab cannot tell which command this is") && e.contains("main.slab:5:17") && e.contains("command::parse(text)"), "{e}");
    }

    #[test]
    fn text_with_a_line_break_is_flagged_for_1_21_1() {
        let main = "import std::print; const SIGN: str = \"a\\nb\";\n#[load]\nfn boot() {\n    let n = 1;\n    print(\"a\\nb\");\n    print(f\"a\\n{n}\");\n    std::print(\"a\\nb\"); print(SIGN);\n    let s = f\"{n}\\n\";\n    match s { \"x\\ny\" => {} _ => {} }\n}\n";
        let e = build_for("1.21.1", &[("main.slab", main)]).err().expect("not possible there");
        assert_eq!(e.matches("text cannot have a line break in Minecraft 1.21.1").count(), 3, "{e}");
        for at in ["main.slab:1:", "main.slab:8:", "main.slab:9:"] {
            assert!(e.contains(at), "{at}: {e}");
        }
        assert!(e.contains("`#[minecraft(\">=26.1\")] { .. }`"), "{e}");
        assert!(build_for("26.1", &[("main.slab", main)]).is_ok());
        let guarded = "import std::print;\n#[load]\nfn boot() {\n    #[minecraft(\">=26.1\")] { let s = \"a\\nb\"; print(s); }\n    print(\"a\\nb\");\n}\n";
        assert!(build_for("1.21.1", &[("main.slab", guarded)]).is_ok());
    }

    #[test]
    fn version_attributes_keep_the_code_of_one_version() {
        let files = [
            (
                "main.slab",
                r#"import game::*;
#[minecraft(">=26.4")] import cold;
struct Pos { x: int }
impl Pos {
    #[minecraft(">=26.4")] fn name(self) -> str { return "new"; }
    #[minecraft("<26.4")] fn name(self) -> str { return "old"; }
}
#[minecraft(">=26.4")] fn chill() { cold::chill(); }
#[minecraft("<26.4")] fn chill() { say("slow"); }
macro both() { #[minecraft(">=26.4")] say("macro new"); #[minecraft("<26.4")] say("macro old"); }
fn pick() -> int {
    #[minecraft(">=26.4")] { return 4; }
    #[minecraft("<26.4")] return 3;
}
global picked: int = 0;
#[minecraft(">=26.2", "<26.4")] #[load] fn middle() { say("middle"); }
#[load]
fn boot() {
    chill();
    both!();
    #[minecraft(">=26.4")] let word = "four";
    #[minecraft("<26.4")] let word = "three";
    say(word);
    picked = pick();
    let p = Pos { x: 1 };
    say(p.name());
    match picked { 1 => { #[minecraft("26.3")] say("arm"); } _ => {} }
}
"#,
            ),
            // would not compile, but is only imported for 26.4
            ("cold.slab", "import game::*;\n#[minecraft(\">=26.4\")] const WORD: str = \"freeze\";\npub fn chill() { say(WORD); }\n"),
        ];
        let text = |v: &str| -> String {
            let c = build_for(v, &files).unwrap_or_else(|e| panic!("{v}: {e}"));
            c.pack.functions().map(|(_, f)| f.render()).collect::<Vec<_>>().join("\n")
        };
        let (new, old, first) = (text("26.4"), text("26.3"), text("26.1"));
        for (yes, no) in [("freeze", "say slow"), ("macro new", "macro old"), ("four", "three"), ("\"new\"", "\"old\"")] {
            assert!(new.contains(yes) && !new.contains(no), "26.4 has {yes}, not {no}\n{new}");
            assert!(old.contains(no) && !old.contains(yes), "26.3 has {no}, not {yes}\n{old}");
        }
        assert!(old.contains("say middle") && !new.contains("say middle") && !first.contains("say middle"));
        assert!(old.contains("say arm") && !new.contains("say arm") && !first.contains("say arm"));
    }

    #[test]
    fn what_a_version_does_not_have_is_explained() {
        let err = |v: &str, main: &str| build_for(v, &[("main.slab", main)]).err().unwrap_or_else(|| panic!("should not compile: {main}"));
        let only = |item: &str, body: &str| format!("import std::*;\n#[minecraft(\">=26.4\")] {item}\n#[load] fn boot() {{ {body} }}");
        for (item, body, name) in [
            ("fn chill() {}", "chill();", "chill"),
            ("const COLD: int = 1;", "print(COLD);", "COLD"),
            ("struct Ice { x: int }", "let i = Ice { x: 1 }; print(i.x);", "Ice"),
            ("macro frost() { print(1); }", "frost!();", "frost"),
        ] {
            let e = err("26.3", &only(item, body));
            assert!(e.contains(&format!("`{name}` is not there in Minecraft 26.3: it is declared for `>=26.4`")) && e.contains("in a block for the versions that have it"), "{e}");
            assert!(build_for("26.4", &[("main.slab", &only(item, body))]).is_ok(), "{item}");
        }
        // a plain mistake stays what it was
        assert!(err("26.3", &only("fn chill() {}", "chil();")).contains("cannot find function `chil`"));

        let e = err("26.4", "#[minecraft(\">=26.9\")] fn f() {}");
        assert!(e.contains("no version slab builds for is `>=26.9`") && e.contains("26.1, 26.2, 26.3 and 26.4"), "{e}");
        assert!(err("26.4", "#[minecraft(\"new\")] fn f() {}").contains("`new` is not a version requirement"));
        assert!(err("26.4", "#[minecraft(\">=26.4.1\")] fn f() {}").contains("write `>=26.4`"));
        assert!(err("26.4", "#[minecraft] fn f() {}").contains("needs a version"));
        assert!(err("26.4", "#[minecraft(26)] fn f() {}").contains("written in quotes"));
        assert!(err("26.4", "fn f() { #[tick] { } }").contains("#[tick] cannot be put on a statement"));
        // both hold for 26.4: two functions with one name
        assert!(err("26.4", "#[minecraft(\">=26.3\")] fn f() {}\n#[minecraft(\"26.4\")] fn f() {}").contains("`f`"));
    }

    #[test]
    fn checking_covers_every_listed_version() {
        let toml = "[project]\nname = \"t\"\nminecraft = [\"26.2\", \"26.3\", \"26.4\"]\n";
        let check_main = |main: &str| {
            let d = Dir::new("c", &[("Slab.toml", toml), ("src/main.slab", main)]);
            check(&d.0).map(|c| c.targets.len()).map_err(|e| e.render())
        };
        assert_eq!(check_main("fn f() {}"), Ok(3));
        // wrong everywhere: said once, without a version
        let e = check_main("fn f() { let x: int = \"a\"; }").unwrap_err();
        assert!(e.contains("due to 1 error\n") && !e.contains("when building for"), "{e}");
        // wrong in the code of some versions: they are named
        let e = check_main("#[minecraft(\"<26.4\")] fn f() { let x: int = \"a\"; }").unwrap_err();
        assert!(e.contains("due to 1 error\n") && e.contains("(when building for Minecraft 26.2, 26.3)"), "{e}");
    }

    #[test]
    fn compiles_a_project_with_modules() {
        let c = build_at(optimize::Level::None, &[
            ("main.slab", "import util; global answer: int = 0; #[load] fn boot() { answer = util::double(21); }"),
            ("util.slab", "pub fn double(x: int) -> int { return x * 2; }"),
        ]);
        let boot = fn_text(&c, "t:boot__run");
        assert!(boot.contains("function t:util__double"), "{boot}");
        assert!(fn_text(&c, "t:util__double").contains("scoreboard players operation #ret t"));
        assert!(fn_text(&c, "t:_init").contains("function t:boot"));
    }

    #[test]
    fn errors_name_the_right_file() {
        let d = Dir::new("err", &[("main.slab", "import util; fn main() { util::f(); }"), ("util.slab", "pub fn f() { let x: int = \"s\"; }")]);
        let Err(e) = compile(&d.0, &Options::default()) else { panic!("expected an error") };
        let text = e.render();
        assert!(text.contains("util.slab:1:"), "{text}");
        assert!(text.contains("mismatched types"), "{text}");
        assert!(text.contains("due to 1 error"), "{text}");
    }

    /// Test programs start with these imports (on the same line, so positions don't shift).
    const PRELUDE: &str = "import std::*; import game::*; ";

    fn build_main(src: &str) -> Compiled {
        build(&[("main.slab", &format!("{PRELUDE}{src}"))])
    }

    /// Without inlining: for tests of what calls compile to.
    fn build_calls(src: &str) -> Compiled {
        build_at(optimize::Level::None, &[("main.slab", &format!("{PRELUDE}{src}"))])
    }

    fn build_err(src: &str) -> String {
        let d = Dir::new("e", &[("main.slab", &format!("{PRELUDE}{src}"))]);
        match compile(&d.0, &Options { namespace: Some("t".into()), ..Options::default() }) {
            Ok(_) => panic!("expected an error"),
            Err(e) => e.render(),
        }
    }

    fn build_tests(src: &str) -> Compiled {
        let d = Dir::new("tt", &[("main.slab", &format!("{PRELUDE}import testing::*; {src}"))]);
        match compile(&d.0, &Options { namespace: Some("t".into()), tests: true, ..Options::default() }) {
            Ok(c) => c,
            Err(e) => panic!("{}", e.render()),
        }
    }

    #[test]
    fn small_functions_are_copied_into_their_callers() {
        let c = build_main("fn add(a: int, b: int) -> int { return a + b; } #[load] fn boot() { let x = add(1, 2); let y = add(x, 3); print(y); }");
        assert_eq!(
            fn_text(&c, "t:boot"),
            "scoreboard players set #g.boot__cut t 1\n\
             scoreboard players set #boot.v_x t 3\n\
             scoreboard players operation #boot.v_y t = #boot.v_x t\n\
             scoreboard players add #boot.v_y t 3\n\
             tellraw @a {score:{name:\"#boot.v_y\",objective:\"t\"}}\n\
             scoreboard players set #g.boot__cut t 0\n"
        );
        assert!(c.pack.function(&ResourceLocation::parse("t:add").unwrap()).is_none(), "nothing calls `add` any more");
        // without optimization every call stays a call
        let plain = build_calls("fn add(a: int, b: int) -> int { return a + b; } #[load] fn boot() { let x = add(1, 2); print(x); }");
        assert!(fn_text(&plain, "t:boot__run").contains("function t:add\n"), "{}", fn_text(&plain, "t:boot__run"));
    }

    #[test]
    fn inline_never_and_an_early_return_keep_the_call() {
        let c = build_main("#[inline(never)] fn add(a: int, b: int) -> int { return a + b; } #[load] fn boot() { let x = add(1, 2); print(x); }");
        assert!(fn_text(&c, "t:boot").contains("scoreboard players set #add.v_b t 2\nfunction t:add\n"), "{}", fn_text(&c, "t:boot"));
        // `return` ends the whole function it is in, so a copy would end the caller
        let c = build_main("fn clamp(x: int) -> int { if x > 10 { return 10; } return x; } #[load] fn boot() { let a = clamp(4); let b = clamp(40); print(a + b); }");
        assert_eq!(fn_text(&c, "t:boot").matches("function t:clamp\n").count(), 2, "{}", fn_text(&c, "t:boot"));
        assert_eq!(
            fn_text(&c, "t:clamp"),
            "execute if score #clamp.v_x t matches 11.. if function t:clamp/b0 run return 1\n\
             scoreboard players operation #ret t = #clamp.v_x t\n\
             return 1\n"
        );
    }

    #[test]
    fn a_pub_function_keeps_its_file_when_it_is_inlined() {
        let c = build_main("pub fn ping() { say(\"ping\"); } fn pong() { say(\"pong\"); } #[load] fn boot() { ping(); pong(); }");
        assert_eq!(fn_text(&c, "t:boot"), "scoreboard players set #g.boot__cut t 1\nsay ping\nsay pong\nscoreboard players set #g.boot__cut t 0\n");
        // a player can still run `/function t:ping`; `pong` is not `pub`, so its file goes
        assert_eq!(fn_text(&c, "t:ping"), "say ping\n");
        assert!(c.pack.function(&ResourceLocation::parse("t:pong").unwrap()).is_none());
    }

    #[test]
    fn a_copied_struct_argument_is_removed_at_the_end_of_the_copy() {
        let c = build_main("struct P { x: int, y: int } fn sum(p: P) -> int { return p.x + p.y; } #[load] fn boot() { let p = P { x: 2, y: 5 }; let s = sum(p); print(s); }");
        assert_eq!(
            fn_text(&c, "t:boot"),
            "scoreboard players set #g.boot__cut t 1\n\
             data modify storage t:vars boot.v_p set value {x:2,y:5}\n\
             execute store result score #boot.t_0 t run data get storage t:vars boot.v_p.x\n\
             execute store result score #boot.t_1 t run data get storage t:vars boot.v_p.y\n\
             scoreboard players operation #boot.v_s t = #boot.t_0 t\n\
             scoreboard players operation #boot.v_s t += #boot.t_1 t\n\
             tellraw @a {score:{name:\"#boot.v_s\",objective:\"t\"}}\n\
             data remove storage t:vars boot.v_p\n\
             scoreboard players set #g.boot__cut t 0\n"
        );
    }

    #[test]
    fn inline_copies_a_big_function_and_says_why_when_it_cannot() {
        let c = build_main("#[inline] fn big(a: int) -> int { let mut t = a; t += 1; t *= 2; t += 3; t *= 4; t += 5; t *= 6; t += 7; t *= 8; return t; } #[load] fn boot() { let x = big(1); let y = big(x); print(y); }");
        let boot = fn_text(&c, "t:boot");
        assert!(!boot.contains("function t:big") && boot.contains("#boot.v_big__t ") && boot.contains("#boot.v_big__t_2 "), "{boot}");
        let e = build_err("#[inline] fn f(n: int) -> int { if n < 1 { return 0; } return f(n - 1); } #[load] fn boot() { print(f(3)); }");
        assert!(e.contains("`f` cannot be inlined: it calls itself"), "{e}");
        let e = build_err("#[inline] fn f(n: int) -> int { if n < 1 { return 0; } return n; } #[load] fn boot() { print(f(3)); }");
        assert!(e.contains("`f` cannot be inlined: it can return before its end"), "{e}");
        let e = build_err("#[inline(always)] fn f() {} #[load] fn boot() { f(); }");
        assert!(e.contains("unknown option of #[inline]"), "{e}");
    }

    #[test]
    fn tests_are_only_built_for_slab_test_and_wait_splits_them_into_steps() {
        let src = "#[test] fn ring_closes() { let mut n = 0; n += 1; wait(20); assert_eq(n, 1, \"n\"); wait(5); assert(n == 1, \"still\"); }";
        let plain = build_main(&format!("import testing::*; {src} #[load] fn boot() {{}}"));
        assert!(plain.tests.is_empty());
        assert!(plain.pack.function(&ResourceLocation::parse("t:ring_closes").unwrap()).is_none(), "a test is not part of a normal build");

        let c = build_tests(src);
        assert_eq!(c.tests.len(), 1);
        assert_eq!((c.tests[0].name.as_str(), c.tests[0].function.to_string().as_str()), ("ring_closes", "t:ring_closes"));
        // the start function schedules the first step; the steps wait with `schedule`, and the end says so
        let all: String = c.pack.functions().map(|(_, f)| f.render()).collect::<Vec<_>>().join("\n");
        assert!(all.contains("schedule function t:ring_closes__step 20t") && all.contains("schedule function t:ring_closes__step 5t"), "{all}");
        assert!(all.contains("say [slab-test] end ring_closes"), "{all}");
        assert!(all.contains("[slab-test] FAIL"), "{all}");
    }

    #[test]
    fn test_options_strict_commands_and_max_commands() {
        // without strict_commands nothing is added to the commands
        let plain = build_tests("fn helper() { kill(@e[tag=x]); } #[test] fn t1() { helper(); }");
        let all = |c: &Compiled| c.pack.functions().map(|(_, f)| f.render()).collect::<Vec<_>>().join("\n");
        assert!(!all(&plain).contains("a command failed"));
        assert!(plain.pack.function(&ResourceLocation::parse("t:_test_strict_on").unwrap()).is_none());

        let c = build_tests("fn helper() { kill(@e[tag=x]); } #[test(strict_commands, max_commands(20000))] fn t1() { helper(); }");
        assert!(all(&c).contains("[slab-test] FAIL a command failed at main.slab:1: kill"), "{}", all(&c));
        assert!(fn_text(&c, "t:_test_strict_on").contains("set #g._test_strict t 1"));
        assert!(fn_text(&c, "t:_test_strict_off").contains("set #g._test_strict t 0"));
        assert!(c.tests[0].strict_commands && c.tests[0].max_commands == Some(20000));
        // a build without tests has none of it
        let normal = build_main("import testing::*; fn helper() { kill(@e[tag=x]); } #[test(strict_commands)] fn t1() { helper(); }");
        assert!(!all(&normal).contains("a command failed"));

        // the project can make every test strict, and a test can opt out
        let d = Dir::new("ts", &[("main.slab", &format!("{PRELUDE}import testing::*; #[test] fn a() {{ kill(@s); }} #[test(lenient)] fn b() {{ kill(@s); }}"))]);
        let strict = match compile(&d.0, &Options { namespace: Some("t".into()), tests: true, strict_commands: Some(true), ..Options::default() }) {
            Ok(c) => c,
            Err(e) => panic!("{}", e.render()),
        };
        assert_eq!(strict.tests.iter().map(|t| (t.name.as_str(), t.strict_commands)).collect::<Vec<_>>(), [("a", true), ("b", false)]);

        let err = |src: &str| {
            let d = Dir::new("to", &[("main.slab", &format!("{PRELUDE}import testing::*; {src}"))]);
            match compile(&d.0, &Options { namespace: Some("t".into()), tests: true, ..Options::default() }) {
                Ok(_) => panic!("expected an error"),
                Err(e) => e.render(),
            }
        };
        assert!(err("#[test(loud)] fn t1() {}").contains("unknown option of #[test]"));
        assert!(err("#[test(max_commands(0))] fn t1() {}").contains("from 1 to"));
        assert!(err("#[test(strict_commands, lenient)] fn t1() {}").contains("both"));
    }

    #[test]
    fn wait_and_test_are_checked() {
        let err = |src: &str| {
            let d = Dir::new("te", &[("main.slab", &format!("{PRELUDE}import testing::*; {src}"))]);
            match compile(&d.0, &Options { namespace: Some("t".into()), tests: true, ..Options::default() }) {
                Ok(_) => panic!("expected an error"),
                Err(e) => e.render(),
            }
        };
        assert!(err("fn f() { wait(5); }").contains("only works in a `task fn` or a `#[test]`"));
        assert!(err("#[test] fn t1() { as @a { wait(5); } }").contains("cannot be inside a context block"));
        assert!(err("#[test] fn t1(x: int) {}").contains("takes no parameters"));
        assert!(err("#[test] fn t1() -> int { return 1; }").contains("returns nothing"));
        assert!(err("#[test] #[load] fn t1() {}").contains("cannot also be an entry point"));
        assert!(err("#[test] fn t1() {} fn f() { t1(); }").contains("is a test"));
        assert!(err("#[test] fn t1() { wait(0); }").contains("from 1 to 1000000"));
    }

    fn build_scenarios(src: &str) -> Compiled {
        let d = Dir::new("sc", &[("main.slab", &format!("{PRELUDE}import testing::*; {src}"))]);
        match compile(&d.0, &Options { namespace: Some("t".into()), scenarios: true, ..Options::default() }) {
            Ok(c) => c,
            Err(e) => panic!("{}", e.render()),
        }
    }

    #[test]
    fn scenarios_are_only_built_for_slab_bench_and_say_how_many_ticks_they_took() {
        let src = "#[scenario] fn busy() { let mut n = 0; wait(3); n += 1; assert_eq(n, 1, \"n\"); } #[scenario] fn quick() { let n = 1; if n == 1 { return; } } #[test] fn t1() {}";
        let id = |name: &str| ResourceLocation::parse(name).unwrap();
        let names = |c: &Compiled| c.tests.iter().map(|t| (t.name.clone(), t.scenario)).collect::<Vec<_>>();
        // `slab build` has neither, `slab test` only the test, `slab bench` only the scenarios
        let plain = build_main(&format!("import testing::*; {src}"));
        assert!(plain.tests.is_empty() && plain.pack.function(&id("t:busy")).is_none());
        let tests = build_tests(src);
        assert_eq!(names(&tests), [("t1".to_owned(), false)]);
        assert!(tests.pack.function(&id("t:busy")).is_none() && tests.pack.function(&id("t:quick__step")).is_none());
        let c = build_scenarios(src);
        assert_eq!(names(&c), [("busy".to_owned(), true), ("quick".to_owned(), true)]);
        assert!(c.pack.function(&id("t:t1")).is_none() && c.pack.function(&id("t:_test_reset")).is_some());
        // the first slice notes the game time, and the end says how many ticks went by, counting both
        let all: String = c.pack.functions().map(|(_, f)| f.render()).collect::<Vec<_>>().join("\n");
        assert!(all.contains("execute store success score #busy__step__run.v_bench_ok t store result score #busy__step__run.v_bench_start t run time query gametime\nscoreboard players set #busy__step__run.v_n t 0"), "{all}");
        assert!(all.contains("$data modify storage t:vars busy__step__run.t_0 set value \"[slab-test] end busy after $(h0) ticks\""), "{all}");
        assert!(all.contains("$data modify storage t:vars quick__step__run.t_0 set value \"[slab-test] end quick after $(h0) ticks\""), "a `return` ends it too: {all}");
        assert!(all.contains("scoreboard players add #busy__step__run.v_bench_ticks t 1"), "{all}");
        // nothing of it in tests, and no strict checks in scenarios (they would be measured)
        assert!(!tests.pack.functions().any(|(_, f)| f.render().contains("gametime")));
        let strict = Dir::new("ss", &[("main.slab", &format!("{PRELUDE}import testing::*; #[scenario] fn s() {{ kill(@s); }}"))]);
        let c = compile(&strict.0, &Options { namespace: Some("t".into()), scenarios: true, strict_commands: Some(true), ..Options::default() }).unwrap_or_else(|e| panic!("{}", e.render()));
        assert!(!c.pack.functions().any(|(_, f)| f.render().contains("a command failed")));
    }

    #[test]
    fn scenarios_are_checked_like_tests() {
        let err = |src: &str| {
            let d = Dir::new("se", &[("main.slab", &format!("{PRELUDE}import testing::*; {src}"))]);
            match compile(&d.0, &Options { namespace: Some("t".into()), scenarios: true, ..Options::default() }) {
                Ok(_) => panic!("expected an error"),
                Err(e) => e.render(),
            }
        };
        assert!(err("#[scenario] fn s(x: int) {}").contains("scenario `s` takes no parameters"));
        assert!(err("#[scenario] fn s() -> int { return 1; }").contains("scenario `s` returns nothing"));
        assert!(err("#[scenario] #[tick] fn s() {}").contains("scenario `s` cannot also be an entry point"));
        assert!(err("#[scenario] fn s() {} fn f() { s(); }").contains("is a scenario: `slab bench` starts it"));
        assert!(err("#[scenario(fast)] fn s() {}").contains("#[scenario] takes no options"));
        assert!(err("#[scenario] #[test] fn s() {}").contains("both a test and a scenario"));
        assert!(err("#[scenario] fn s() { as @a { wait(5); } }").contains("cannot be inside a context block"));
        // `slab check` builds scenarios too, so it finds what only shows when they are made
        let d = Dir::new("sk", &[("main.slab", &format!("{PRELUDE}import testing::*; #[scenario] fn s() {{ wait(1); assert(true, \"fine\"); }}"))]);
        assert!(check(&d.0).is_ok());
    }

    fn project_err(files: &[(&str, &str)]) -> String {
        let d = Dir::new("pe", files);
        match compile(&d.0, &Options { namespace: Some("t".into()), ..Options::default() }) {
            Ok(_) => panic!("expected an error"),
            Err(e) => e.render(),
        }
    }

    #[test]
    fn named_selectors_are_pasted_in_where_they_are_used() {
        let c = build_main("selector guards = @e[tag=guard]; selector near(r) = @e[tag=guard, distance=..$r]; fn f(n: int) { kill(guards); kill(near(n * 2)); as near(5) { say(\"hi\"); } } #[load] fn boot() { f(1); }");
        let all: String = c.pack.functions().map(|(_, f)| f.render()).collect::<Vec<_>>().join("\n");
        assert!(all.contains("kill @e[tag=guard]"), "{all}");
        assert!(all.contains("kill @e[tag=guard,distance=..$(h0)]"), "{all}");
        assert!(all.contains("execute as @e[tag=guard,distance=..5] run"), "{all}");
        // no two names alike: a variable cannot be named like a selector
        let msg = build_err("selector guards = @e[tag=guard]; #[load] fn boot() { let guards = 4; print(guards); }");
        assert!(msg.contains("`guards` is already the name of a selector"), "{msg}");
    }

    #[test]
    fn macros_are_pasted_in_with_their_arguments_in_a_block_of_their_own() {
        let c = build_main("global n: int = 0; macro twice(var, by) { let each = by; var += each; var += each; } #[load] fn boot() { let step = 7; twice!(n, 3); n += step; let each = 1; n += each; }");
        let all: String = c.pack.functions().map(|(_, f)| f.render()).collect::<Vec<_>>().join("\n");
        // the macro's `each` is its own variable, gone after the call: the caller can use the name again
        assert!(all.contains("scoreboard players add #g.n t 3") || all.matches("#g.n").count() >= 3, "{all}");
        // across modules: names in a macro mean what they mean where it was written
        let c = build(&[
            ("main.slab", &format!("{PRELUDE}import util::{{shout}}; #[load] fn boot() {{ shout!(\"hi\"); }}")),
            ("util.slab", "import std::*; import game::*; macro say_it(m) { say(m); } pub macro shout(m) { say_it!(m); }"),
        ]);
        let all: String = c.pack.functions().map(|(_, f)| f.render()).collect::<Vec<_>>().join("\n");
        assert!(all.contains("say hi"), "{all}");
    }

    #[test]
    fn selector_and_macro_mistakes_are_reported_at_the_call() {
        assert!(build_err("macro m(a) { say(a); } #[load] fn boot() { m!(); }").contains("macro `m!` takes 1 argument, but 0 were given"));
        assert!(build_err("#[load] fn boot() { nope!(1); }").contains("unknown macro"));
        assert!(build_err("macro m(a) { say(a); } #[load] fn boot() { nope!(1); }").contains("unknown macro `nope!`"));
        assert!(build_err("selector near(r) = @e[distance=..$r]; #[load] fn boot() { kill(near()); }").contains("selector `near` takes 1 argument, but 0 were given"));
        assert!(build_err("selector near(r) = @e[distance=..$r]; #[load] fn boot() { kill(near); }").contains("selector `near` takes 1 argument"));
        assert!(build_err("macro m() { m!(); } #[load] fn boot() { m!(); }").contains("expanded too deeply"));
        // no two names alike
        assert!(build_err("macro m() { let x = 1; print(x); } #[load] fn boot() { let x = 2; m!(); print(x); }").contains("`x` is already declared in this function"));
        assert!(build_err("macro m(f) { } fn f() { } #[load] fn boot() { }").contains("already the name of an item"));
        assert!(build_err("selector s(a) = @e[tag=$a]; macro s2() { let s = 1; print(s); } #[load] fn boot() { }").contains("already the name of an item or a macro or selector"));
        assert!(build_err("selector near = @e; macro near() { } #[load] fn boot() { }").contains("`near` is declared twice"));
        assert!(build_err("macro m(a, a) { } #[load] fn boot() { }").contains("declared twice"));
        assert!(build_err("macro f() { } fn f() { } #[load] fn boot() { }").contains("same name as another item"));
        assert!(build_err("selector s = @e; selector s = @a; #[load] fn boot() { }").contains("`s` is declared twice"));
        // a mistake in the pasted code shows where it was pasted
        let msg = build_err("macro bad(x) { let y: int = \"no\"; } #[load] fn boot() { bad!(1); }");
        assert!(msg.contains("main.slab:1") && msg.contains("expected"), "{msg}");
        // a private macro is not shared
        let msg = project_err(&[("main.slab", "import std::*; import util::{hidden}; #[load] fn boot() { hidden!(); }"), ("util.slab", "macro hidden() { }")]);
        assert!(msg.contains("private to `util`"), "{msg}");
    }

    #[test]
    fn break_and_continue_become_guarded_flags() {
        let c = build_main("fn f() { let mut s = 0; for i in 0..10 { if i == 3 { continue; } if i == 7 { break; } s += i; } print(s); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("scoreboard players set #f.v_brk t 0") && f.contains("scoreboard players set #f.v_cont t 0"), "{f}");
        // the counter increment is outside the guard so `continue` still advances the loop
        let body = fn_text(&c, "t:f/b0");
        assert!(body.contains("scoreboard players set #f.v_cont t 0"), "{body}");
        assert!(body.contains("scoreboard players add #f.v_i t 1"), "{body}");
    }

    #[test]
    fn loops_without_jumps_get_no_flags() {
        let c = build_main("fn f() { let mut i = 0; while i < 3 { i += 1; } print(i); }");
        assert!(!fn_text(&c, "t:f").contains("brk"));
    }

    #[test]
    fn names_are_mangled_and_kept_unique() {
        // without inlining, which would copy these empty functions into `main`
        let c = build_at(optimize::Level::None, &[
            ("main.slab", "import a; fn helper() {} fn Helper() {} fn main() { a::helper(); helper(); Helper(); }"),
            ("a.slab", "pub fn helper() {}"),
        ]);
        for id in ["t:helper", "t:helper_2", "t:a__helper", "t:main"] {
            assert!(c.pack.function(&ResourceLocation::parse(id).unwrap()).is_some(), "missing {id}");
        }
    }

    #[test]
    fn every_n_becomes_a_counter_and_a_tick_function() {
        let c = build_main("global n: int = 0; #[every(1s)] fn sec() { n += 1; } #[every(1)] fn each() { n += 1; }");
        let tick = fn_text(&c, "t:sec__every_tick");
        assert!(tick.contains("scoreboard players add #g.sec__every t 1"), "{tick}");
        assert!(tick.contains("matches 20.."), "{tick}");
        // every(1) is just a tick function
        let files = c.pack.files().unwrap();
        let tick_tag = String::from_utf8_lossy(&files["data/minecraft/tags/function/tick.json"]).into_owned();
        assert!(tick_tag.contains("t:each") && tick_tag.contains("t:sec__every_tick") && !tick_tag.contains("\"t:sec\""), "{tick_tag}");
    }

    #[test]
    fn scalars_are_converted_at_storage_boundaries() {
        let c = build_main("struct P { x: int } fn f() { let mut p = P { x: 1 }; let n = 5; p.x = n + 1; let y = p.x; print(y); }");
        let f = fn_text(&c, "t:f");
        // storing an int into a field converts it to a tag in a temporary, then copies it in
        // (fusing these into one `execute store` is a possible optimisation)
        assert!(f.contains("execute store result storage t:vars f.t_0 int 1 run scoreboard players get #f.t_0 t"), "{f}");
        assert!(f.contains("data modify storage t:vars f.v_p.x set from storage t:vars f.t_0"), "{f}");
        // reading goes back through a score
        assert!(f.contains("execute store result score #f.v_y t run data get storage t:vars f.v_p.x"), "{f}");
    }

    #[test]
    fn nonconstant_aggregates_are_built_in_a_temporary() {
        let c = build_main("fn f(a: int) { let xs = [a, a + 1]; print(xs.len()); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("data modify storage t:vars f.v_tmp set value []"), "{f}");
        assert_eq!(f.matches("append").count(), 2, "{f}");
        // an all-constant literal is emitted directly
        let c = build_main("fn f() { let xs = [1, 2]; print(xs.len()); }");
        assert!(fn_text(&c, "t:f").contains("set value [1,2]"));
    }

    #[test]
    fn context_blocks_become_execute_calls() {
        let c = build_main("fn f() { as @a[tag=x] at @s positioned ~ ~1 ~ { say(\"hi\"); } }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("execute as @a[tag=x] at @s positioned ~ ~1 ~ run function t:f/b0"), "{f}");
        assert_eq!(fn_text(&c, "t:f/b0"), "say hi\n");
    }

    #[test]
    fn builtins_become_typed_commands() {
        let c = build_main("fn f() { effect::give(@s, \"speed\", 10s, 1); tp(@s, ~, ~2, ~); setblock(1, 64, -3, \"stone\"); tag::add(@s, \"x\"); kill(@e[type=zombie]); }");
        let f = fn_text(&c, "t:f");
        for line in [
            "effect give @s minecraft:speed 10 1",
            "teleport @s ~ ~2 ~",
            "setblock 1 64 -3 minecraft:stone",
            "tag @s add x",
            "kill @e[type=minecraft:zombie]",
        ] {
            assert!(f.contains(line), "missing `{line}` in\n{f}");
        }
    }

    #[test]
    fn backend_limits_have_clear_messages() {
        assert!(build_err("objective o = \"dummy\"; fn f(n: str) { o[n] = 1; }").contains("score holder must be a selector or a string literal"));
        assert!(build_err("fn f() { tp(@s, ~, ^, ~); }").contains("cannot mix world"));
    }

    #[test]
    fn a_match_on_numbers_jumps() {
        let c = build_main("const B: int = 2; global g: int = 0; fn f(n: int) { match n { 1 => g = 10, B | 3 => g = 20, 7 => {}, _ => g = 30 } }");
        assert_eq!(fn_text(&c, "t:f").trim(), "function t:f/b3");
        assert_eq!(
            fn_text(&c, "t:f/b3").lines().collect::<Vec<_>>(),
            [
                "execute if score #f.v_n t matches 1 run return run function t:f/b0",
                "execute if score #f.v_n t matches 2..3 run return run function t:f/b1",
                "execute if score #f.v_n t matches 7 run return 0",
                "return run function t:f/b2"
            ]
        );
        // an arm that returns leaves the function, not just the match
        let c = build_main("fn f(n: int) -> int { match n { 1 => return 5, 2 => return 6, _ => {} } return 7; }");
        assert!(fn_text(&c, "t:f").starts_with("execute if function t:f/b2 run return 1\n"), "{}", fn_text(&c, "t:f"));
        // many arms are split into groups
        let arms: String = (0..40).map(|i| format!("{i} => g = {i}, ")).collect();
        let c = build_main(&format!("global g: int = 0; fn f(n: int) {{ match n {{ {arms} _ => g = 99 }} }}"));
        let top = fn_text(&c, fn_text(&c, "t:f").trim().trim_start_matches("function "));
        assert!(top.lines().count() <= 8 && top.lines().next().unwrap().contains("matches ..6 run return run function"), "{top}");
    }

    #[test]
    fn and_or_branch_only_when_the_right_side_does_something() {
        let c = build_calls("fn h() -> bool { return true; } fn f(a: int) -> bool { return a > 1 && a < 5; } fn g(a: int) -> bool { return a > 1 && h(); }");
        assert!(!fn_text(&c, "t:f").contains("function"), "{}", fn_text(&c, "t:f"));
        let g = fn_text(&c, "t:g");
        assert!(g.contains("execute store success score #g.v_both t if score #g.v_a t matches 2..\nexecute if score #g.v_both t matches 1 run function t:g/b0"), "{g}");
        assert!(fn_text(&c, "t:g/b0").starts_with("function t:h\n"));
    }

    #[test]
    fn a_branch_removes_its_own_locals() {
        let c = build_main("fn f(n: int) { if n == 1 { let s = \"a\"; print(s); } let t = \"b\"; print(t); }");
        assert!(fn_text(&c, "t:f/b0").ends_with("data remove storage t:vars f.v_s\n"));
        assert!(!fn_text(&c, "t:f").contains("v_s") && fn_text(&c, "t:f").ends_with("data remove storage t:vars f.v_t\n"), "{}", fn_text(&c, "t:f"));
        // an early return removes what exists by then
        let c = build_main("fn f(n: int) { let a = \"a\"; if n == 1 { let s = a; print(s); return; } let t = \"b\"; print(t); }");
        let b = fn_text(&c, "t:f/b0");
        assert!(b.contains("remove storage t:vars f.v_s") && b.contains("remove storage t:vars f.v_a") && !b.contains("v_t") && !b.contains("_drop"), "{b}");
        // in a loop the function cleans up, once
        let c = build_main("fn f(n: int) { for i in 0..n { if i == 1 { let s = \"a\"; print(s); } } }");
        assert!(fn_text(&c, "t:f").ends_with("data remove storage t:vars f.v_s\n"), "{}", fn_text(&c, "t:f"));
    }

    #[test]
    fn check_reports_what_build_rejects() {
        let d = Dir::new("checkbackend", &[("main.slab", "objective o = \"dummy\"; fn f(n: str) { o[n] = 1; }")]);
        let Err(e) = check(&d.0) else { panic!("expected an error") };
        assert!(e.render().contains("score holder must be a selector or a string literal"), "{}", e.render());
    }

    #[test]
    fn list_methods_are_one_command_when_the_result_is_not_used() {
        let c = build_main("global xs: list<int> = []; fn f() { xs.pop(); xs.remove(0); xs.insert(1, 5); xs.extend(xs); }");
        assert_eq!(
            fn_text(&c, "t:f").lines().collect::<Vec<_>>(),
            ["data remove storage t:globals xs[-1]", "data remove storage t:globals xs[0]", "data modify storage t:globals xs insert 1 value 5", "data modify storage t:globals xs append from storage t:globals xs[]"]
        );
        // used: the element is copied, and only removed when there was one
        let c = build_main("global xs: list<int> = []; fn f() -> int { return xs.pop().unwrap_or(0); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("data modify storage t:vars f.v_opt.f0 set from storage t:globals xs[-1]\nexecute if data storage t:vars f.v_opt.f0 run function t:f/b0"), "{f}");
        assert!(fn_text(&c, "t:f/b0").contains("data remove storage t:globals xs[-1]"));
    }

    #[test]
    fn a_list_chosen_by_a_variable_index_is_changed_in_place() {
        let c = build_main("global xs: list<list<int>> = []; fn f(i: int) { xs[i].push(2); xs[i].pop(); xs[i].insert(i, 3); xs[i].extend([4]); }");
        assert_eq!(fn_text(&c, "t:f/m0").trim(), "$data modify storage t:globals xs[$(h0)] append value 2");
        assert_eq!(fn_text(&c, "t:f/m1").trim(), "$data remove storage t:globals xs[$(h0)][-1]");
        assert_eq!(fn_text(&c, "t:f/m2").trim(), "$data modify storage t:globals xs[$(h0)] insert $(h1) value 3");
        assert_eq!(fn_text(&c, "t:f/m3").trim(), "$data modify storage t:globals xs[$(h0)] append from storage t:vars f.v_tmp[]");
    }

    #[test]
    fn a_slice_only_checks_its_range_when_it_can_miss() {
        // one character, or everything after an index: a failure means there is nothing to take
        for (range, args) in [("0..1", "0 1"), ("2..", "2"), ("0..-1", "0 -1"), ("1..=-1", "1")] {
            let c = build_main(&format!("global s: str = \"\"; global c: str = \"\"; fn f() {{ c = s[{range}]; }}"));
            let f = fn_text(&c, "t:f");
            assert!(f.contains(&format!("set value \"\"\ndata modify storage t:vars f.v_cut set string storage t:globals s {args}\n")), "{range}: {f}");
            assert!(!f.contains("execute"), "{range}: {f}");
        }
        let c = build_main("global s: str = \"\"; global c: str = \"\"; fn f() { c = s[1..9]; }");
        assert!(fn_text(&c, "t:f").contains("execute if score #f.v_ok t matches 0 run function t:f/b0"));
        assert_eq!(fn_text(&c, "t:f/b0").trim(), "data modify storage t:vars f.v_cut set string storage t:globals s 1");
    }

    #[test]
    fn random_and_parse_int() {
        let c = build_main("fn f() -> int { return random(1..7); } fn g(s: str) -> int { return s.parse_int().unwrap_or(0); } fn h(n: int) -> int { return random(n..=n); }");
        assert!(fn_text(&c, "t:f").contains("run random value 1..6"));
        assert_eq!(fn_text(&c, "t:g/m0").trim(), "$return run scoreboard players set #slab.parse t $(h0)");
        // the game refuses a range of one number, so the first number is the fallback
        assert_eq!(fn_text(&c, "t:h/b0").trim(), "scoreboard players operation #h.v_val t = #h.v_n t");
    }

    #[test]
    fn summoned_entities_are_owned_and_removed_by_uninstall() {
        let c = build_main("fn f() { summon(\"minecraft:marker\"); summon(\"minecraft:pig\", 1, 64, 2); tag::add(@s, \"seen\"); tag::add(@a, \"seen\"); tag::add(@s, \"other\"); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("summon minecraft:marker ~ ~ ~ {Tags:[\"t.owned\"]}"), "{f}");
        assert!(f.contains("summon minecraft:pig 1 64 2 {Tags:[\"t.owned\"]}"), "{f}");
        let u = fn_text(&c, "t:_uninstall");
        assert!(u.contains("kill @e[tag=t.owned]"), "{u}");
        // each added tag is removed once, however often it was added
        assert_eq!(u.matches("tag @e[tag=seen] remove seen").count(), 1, "{u}");
        assert!(u.contains("tag @e[tag=other] remove other"), "{u}");
    }

    #[test]
    fn a_program_that_summons_and_tags_nothing_removes_no_entities() {
        let c = build_main("fn f() { print(1); }");
        let u = fn_text(&c, "t:_uninstall");
        assert!(!u.contains("kill") && !u.contains("tag @e"), "{u}");
    }

    #[test]
    fn locals_of_every_function_are_dropped() {
        let c = build_calls("fn f(s: str) -> str { let t = s; return t; } fn main() { let r = f(\"a\"); print(r); }");
        // two locals (`s`, `t`) share a drop function, called after the return value has been copied out
        let f = fn_text(&c, "t:f");
        assert!(f.find("data modify storage t:ret v").unwrap() < f.find("function t:f/_drop").unwrap(), "{f}");
        let d = fn_text(&c, "t:f/_drop");
        assert!(d.contains("data remove storage t:vars f.v_s") && d.contains("data remove storage t:vars f.v_t"), "{d}");
        // `main` cleans up its own local (`r`) after the print that reads it
        let main = fn_text(&c, "t:main");
        let print = main.find("tellraw").expect(&main);
        let drop = main.rfind("data remove storage t:vars main.v_r").expect(&main);
        assert!(print < drop, "{main}");
    }

    #[test]
    fn variable_coordinates_go_through_a_macro_function() {
        let c = build_main("fn f(x: int) { tp(@s, x, 64, x + 1); }");
        let f = fn_text(&c, "t:f");
        // the values are written to the scratch storage, the helper called with them, and the keys removed
        assert!(f.contains("execute store result storage t:macro h0 int 1 run scoreboard players get #f.v_x t"), "{f}");
        assert!(f.contains("execute store result storage t:macro h1 int 1 run scoreboard players get #f.v_hv t"), "{f}");
        assert!(f.contains("function t:f/m0 with storage t:macro"), "{f}");
        assert!(f.contains("data remove storage t:macro h0") && f.contains("data remove storage t:macro h1"), "{f}");
        assert_eq!(fn_text(&c, "t:f/m0"), "$teleport @s $(h0) 64 $(h1)\n");
        // constants keep compiling to plain commands
        let c = build_main("fn f() { tp(@s, 1, 64, 2); }");
        assert_eq!(fn_text(&c, "t:f"), "teleport @s 1 64 2\n");
    }

    #[test]
    fn variable_list_indices_read_and_write_through_macros() {
        let c = build_main("fn f(i: int) -> int { let mut xs = [10, 20, 30]; xs[i] = 5; xs[i] += 1; return xs[i + 1]; }");
        let f = fn_text(&c, "t:f");
        assert_eq!(fn_text(&c, "t:f/m0"), "$data modify storage t:vars f.v_xs[$(h0)] set value 5\n", "constant write");
        assert_eq!(fn_text(&c, "t:f/m2"), "$data modify storage t:vars f.v_xs[$(h0)] set from storage t:vars f.t_0\n", "write back after +=");
        // `+=` reads the element and writes it back with the same index value
        assert!(fn_text(&c, "t:f/m1").starts_with("$data modify storage t:vars f.v_tmp set from storage t:vars f.v_xs[$(h0)]"), "read in +=");
        assert!(f.matches("function t:f/m").count() >= 4, "{f}");
        // reading comes back through a score
        assert!(f.contains("execute store result score"), "{f}");
    }

    #[test]
    fn context_blocks_accept_variable_coordinates() {
        let c = build_main("fn f(x: int, z: int) { positioned x 64 z { say(\"here\"); } }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("function t:f/m0 with storage t:macro"), "{f}");
        assert_eq!(fn_text(&c, "t:f/m0"), "$execute positioned $(h0) 64 $(h1) run function t:f/b0\n");
    }

    #[test]
    fn effect_values_can_be_variables() {
        let c = build_main("fn f(secs: int, level: int) { effect::give(@s, \"speed\", secs * 20, level); effect::give(@s, \"speed\", 10s, 1); }");
        let f = fn_text(&c, "t:f");
        // a variable duration is in ticks and rounded up to seconds: (ticks + 19) / 20
        assert_eq!(fn_text(&c, "t:f/m0"), "$effect give @s minecraft:speed $(h0) $(h1)\n");
        assert!(f.contains("scoreboard players add #f.t_0 t 19") && f.contains("scoreboard players operation #f.v_hv t /= #c_20 t"), "{f}");
        // literals stay static
        assert!(f.contains("effect give @s minecraft:speed 10 1"), "{f}");
    }

    #[test]
    fn a_literal_dollar_in_text_is_not_a_macro() {
        let c = build_main("fn f() { print(\"cost $(5)\"); say(\"cost $5\"); }");
        let f = fn_text(&c, "t:f");
        assert!(!f.contains("$(") || f.contains("\\u0024("), "{f}");
        assert!(!f.lines().any(|l| l.starts_with('$')), "{f}");
        assert!(build_err("fn f() { say(\"a $(b)\"); }").contains("`$(`"));
    }

    #[test]
    fn f_strings_become_one_tellraw_component_list() {
        let c = build_main("fn f(n: int, name: str, xs: list<int>) { print(f\"{name} has {n + 1} items {xs} {{ok}}\"); }");
        let f = fn_text(&c, "t:f");
        // ints are read through a `score` component, strings and lists through `nbt` ones
        assert!(f.contains("tellraw @a {text:\"\",extra:["), "{f}");
        assert!(f.contains(r#"{nbt:"f.v_name",storage:"t:vars"}"#), "{f}");
        assert!(f.contains(r##"{score:{name:"#f.t_0",objective:"t"}}"##), "{f}");
        assert!(f.contains(r#"{nbt:"f.v_xs",storage:"t:vars"}"#), "{f}");
        assert!(f.contains("\" has \"") && f.contains("\" items \"") && f.contains("\" {ok}\""), "{f}");
        // one message, and a single `tellraw`
        assert_eq!(f.matches("tellraw").count(), 1, "{f}");
    }

    #[test]
    fn f_string_temporaries_live_until_the_message_is_sent() {
        let c = build_calls("fn g() -> str { return \"x\"; } fn f() { print(f\"{g()}{g()}\"); }");
        let f = fn_text(&c, "t:f");
        let tellraw = f.find("tellraw").expect(&f);
        // the two results sit in different temporaries (not reused too early) and are removed after
        let removes: Vec<usize> = f.match_indices("data remove storage t:vars f.t_").map(|(i, _)| i).collect();
        assert!(removes.len() >= 2 && removes.iter().rev().take(2).all(|i| *i > tellraw), "{f}");
        assert!(f.contains("f.t_0") && f.contains("f.t_1"), "{f}");
    }

    #[test]
    fn an_ignored_result_costs_nothing_and_a_used_one_stores_success() {
        // ignored: exactly the plain command
        let c = build_main("fn f() { tp(@s, 1, 64, 2); }");
        assert_eq!(fn_text(&c, "t:f"), "teleport @s 1 64 2\n");
        // used: cleared, then `execute store success` around the same command
        let c = build_main("fn f() -> bool { return tp(@s, 1, 64, 2); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("scoreboard players set #f.t_0 t 0\nexecute store success score #f.t_0 t run teleport @s 1 64 2\n"), "{f}");
        assert!(f.contains("scoreboard players operation #ret t = #f.t_0 t"), "{f}");
    }

    #[test]
    fn a_used_result_with_variables_goes_through_a_return_run_helper() {
        let c = build_main("fn f(x: int) -> bool { let ok = tp(@s, x, 64, 2); return ok; }");
        let f = fn_text(&c, "t:f");
        // the helper forwards the command's own success, and the call stores it
        assert_eq!(fn_text(&c, "t:f/m0"), "$return run teleport @s $(h0) 64 2\n");
        assert!(f.contains("execute store success score #f.t_0 t run function t:f/m0 with storage t:macro"), "{f}");
    }

    #[test]
    fn equality_of_stored_values_copies_one_side_then_sets_it_from_the_other() {
        // `set` fails when it changes nothing, so "did it change" is "are they different"
        let c = build_main("fn f(a: str, b: str) -> bool { return a == b; }");
        let f = fn_text(&c, "t:f");
        assert!(
            f.contains("data modify storage t:vars f.t_0 set from storage t:vars f.v_a\nexecute store success score #f.t_0 t run data modify storage t:vars f.t_0 set from storage t:vars f.v_b\ndata remove storage t:vars f.t_0\nexecute store success score #ret t unless score #f.t_0 t matches 1\n"),
            "{f}"
        );
        let c = build_main("fn f(a: list<int>) -> bool { return a != [1, 2]; }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("run data modify storage t:vars f.t_0 set value [1,2]\ndata remove storage t:vars f.t_0\nexecute store success score #ret t if score #f.t_0 t matches 1\n"), "{f}");
        // a variable against a text literal is a single `if data` test, no scratch copy
        let c = build_main("fn f(a: str) -> bool { if a == \"hi\" { return true; } return a != \"yo\"; }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("execute if data storage t:vars {f:{v_a:\"hi\"}} if function t:f/b0"), "{f}");
        assert!(f.contains("execute store success score #ret t unless data storage t:vars {f:{v_a:\"yo\"}}"), "{f}");
        assert!(!f.contains("f.t_0"), "{f}");
        // two literals are compared by the compiler
        let c = build_main("fn f(a: str) -> bool { return a != \"b\" && \"a\" == \"a\"; }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("unless data storage t:vars {f:{v_a:\"b\"}}") && !f.contains("data modify") && f.matches("execute").count() == 1, "the literal comparison folds away: {f}");
        // an entity and a one-entity selector are compared as handles
        let c = build_main("fn f(e: Entity) -> bool { return e == @s; }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("execute as @s run function t:_ensure_id") && f.contains("if score #f.v_e t = #f.t_0 t"), "{f}");
    }

    fn build_with(src: &str, abort_on_unwrap: bool, pack_id: Option<&str>) -> Compiled {
        let d = Dir::new("t", &[("main.slab", &format!("{PRELUDE}{src}"))]);
        match compile(&d.0, &Options { namespace: Some("t".into()), abort_on_unwrap, pack_id: pack_id.map(str::to_owned), ..Options::default() }) {
            Ok(c) => c,
            Err(e) => panic!("{}", e.render()),
        }
    }

    #[test]
    fn methods_are_functions_named_after_their_type_and_called_with_the_receiver_first() {
        let c = build_calls("struct P { x: int } impl P { fn new(x: int) -> P { return P { x: x }; } fn get(self, k: int) -> int { return self.x + k; } } fn f() -> int { let p = P::new(1); return p.get(2); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("scoreboard players set #p__new.v_x t 1\nfunction t:p__new\n"), "{f}");
        // `self` is the first parameter: the receiver is copied into it, then the other arguments
        assert!(f.contains("data modify storage t:vars p__get.v_self set from storage t:vars f.v_p\nscoreboard players set #p__get.v_k t 2\nfunction t:p__get\n"), "{f}");
        assert!(fn_text(&c, "t:p__get").contains("get storage t:vars p__get.v_self.x"), "{}", fn_text(&c, "t:p__get"));
    }

    #[test]
    fn option_methods_read_the_variant_tag() {
        let c = build_main("fn f(o: Option<int>, r: Result<int, str>) -> bool { return o.is_some() && o.is_none() || r.is_ok() && r.is_err(); }");
        let f = fn_text(&c, "t:f");
        // the tag is read into a score, then compared with the variant's index
        assert!(f.contains("run data get storage t:vars f.v_o.t\n") && f.contains("run data get storage t:vars f.v_r.t\n"), "{f}");
        for want in ["if score #f.t_1 t matches 1 if score #f.t_2 t matches 0", "if score #f.t_1 t matches 0 if score #f.t_2 t matches 1"] {
            assert!(f.contains(want), "{want}: {f}");
        }
        // unwrap_or evaluates the default, then takes the value when there is one
        let c = build_main("fn f(o: Option<int>) -> int { return o.unwrap_or(9); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("scoreboard players set #f.v_or t 9\n") && f.contains("execute if score #f.t_0 t matches 1 run function t:f/b0"), "{f}");
        assert_eq!(fn_text(&c, "t:f/b0"), "execute store result score #f.v_or t run data get storage t:vars f.v_o.f0\n");
        // ok() / err() convert between the two enums
        let c = build_main("fn f(r: Result<int, str>) { let a = r.ok(); let b = r.err(); print(a); print(b); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("f.v_opt set value {t:0}") && f.contains("f.v_opt_2 set value {t:0}"), "{f}");
        assert!(fn_text(&c, "t:f/b0").contains("f.v_opt set value {t:1}\ndata modify storage t:vars f.v_opt.f0 set from storage t:vars f.v_r.f0"), "{}", fn_text(&c, "t:f/b0"));
        assert!(fn_text(&c, "t:f/b1").contains("f.v_opt_2.f0 set from storage t:vars f.v_r.f0"), "{}", fn_text(&c, "t:f/b1"));
    }

    #[test]
    fn a_failed_unwrap_tells_the_players_and_returns() {
        let c = build_main("fn f(o: Option<int>) -> int { return o.unwrap(); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("execute unless score #f.t_0 t matches 1 if function t:f/b0 run return 1\nexecute store result score #ret t run data get storage t:vars f.v_o.f0\n"), "{f}");
        let b = fn_text(&c, "t:f/b0");
        assert!(b.contains("tellraw @a {text:\"\",extra:[\"slab: unwrap on None (main.slab:1)\"]}\n") && b.contains("scoreboard players set #ret t 0\n") && b.ends_with("return 1\n"), "{b}");
        // the message of `expect`, a string that may be computed
        let c = build_main("fn f(o: Result<str, int>, why: str) -> str { return o.expect(why); }");
        let b = fn_text(&c, "t:f/b0");
        assert!(b.contains("tellraw @a {text:\"\",extra:[\"slab: \",{nbt:\"f.v_why\",storage:\"t:vars\"},\" (main.slab:1)\"]}"), "{b}");
        assert!(b.contains("data modify storage t:ret v set value \"\""), "a string function returns an empty string: {b}");
        // a function that returns nothing just returns
        let c = build_main("fn f(o: Option<int>) { o.unwrap(); }");
        let b = fn_text(&c, "t:f/b0");
        assert!(!b.contains("#ret") && b.ends_with("return 1\n"), "{b}");
        // a context block cannot be left: it only reports
        let c = build_main("fn f(o: Option<int>) { as @a { print(o.unwrap()); } }");
        let all: String = (0..3).filter_map(|i| c.pack.function(&ResourceLocation::parse(&format!("t:f/b{i}")).unwrap()).map(|f| f.render())).collect();
        assert!(all.contains("unwrap on None") && !all.contains("return"), "{all}");
    }

    #[test]
    fn a_failed_unwrap_can_stop_the_pack() {
        let c = build_with("fn f(o: Option<int>) { o.unwrap(); }", true, None);
        assert!(fn_text(&c, "t:f/b0").contains("datapack disable \"file/t\"\n"), "{}", fn_text(&c, "t:f/b0"));
        let c = build_with("fn f(o: Option<int>) { o.unwrap(); }", true, Some("file/my pack.zip"));
        assert!(fn_text(&c, "t:f/b0").contains("datapack disable \"file/my pack.zip\"\n"), "{}", fn_text(&c, "t:f/b0"));
        let c = build_with("fn f(o: Option<int>) { o.unwrap(); }", false, None);
        assert!(!fn_text(&c, "t:f/b0").contains("datapack"), "{}", fn_text(&c, "t:f/b0"));
    }

    #[test]
    fn enum_values_are_compounds_with_a_variant_tag_and_numbered_fields() {
        let c = build_main("enum Shape { Dot, Line(int, int), Named(str) } fn f(n: int) { let a: Option<int> = None; let b = Some(7); let c = Some(n + 1); let d = Shape::Line(1, n); let e = Shape::Named(\"x\"); let u: Result<(), str> = Ok(()); let r: Result<int, str> = Err(\"no\"); }");
        let f = fn_text(&c, "t:f");
        // constant payloads are one literal; the tag is the variant's index in declaration order
        assert!(f.contains("f.v_a set value {t:0}\n"), "{f}");
        assert!(f.contains("f.v_b set value {t:1,f0:7}\n"), "{f}");
        assert!(f.contains("f.v_e set value {t:2,f0:\"x\"}\n"), "{f}");
        // `()` stores nothing; `Ok` is variant 0 and `Err` variant 1
        assert!(f.contains("f.v_u set value {t:0}\n"), "{f}");
        assert!(f.contains("f.v_r set value {t:1,f0:\"no\"}\n"), "{f}");
        // a payload that is only known at run time is set into a temporary built from `{t:N}`
        assert!(f.contains("data modify storage t:vars f.v_tmp set value {t:1}\n"), "{f}");
        assert!(f.contains("data modify storage t:vars f.v_tmp.f0 set from storage t:vars f.t_0"), "{f}");
        assert!(f.contains("data modify storage t:vars f.v_tmp_2 set value {t:1,f0:1}\n") || f.contains("v_tmp_2 set value {t:1}"), "{f}");
        // globals and constants render the same layout
        let c = build_main("global g: Option<int> = Some(3); global h: Result<(), int> = Ok(());");
        let init = fn_text(&c, "t:_init");
        assert!(init.contains("storage t:globals g run data modify storage t:globals g set value {t:1,f0:3}"), "{init}");
        assert!(init.contains("set value {t:0}"), "{init}");
    }

    #[test]
    fn selector_variables_become_macro_holes() {
        let c = build_main("fn f(t: str, r: int) { for e in @e[tag=$t, distance=..${r + 1}] { kill(e); } kill(@a[tag=$t, limit=1]); if exists(@e[type=$t]) { print(1); } }");
        let f = fn_text(&c, "t:f");
        // the loop runs `as` through a macro; the strings and numbers are passed in storage
        assert!(f.contains("data modify storage t:macro h0 set from storage t:vars f.v_t"), "{f}");
        let helpers: Vec<String> = (0..6).filter_map(|i| c.pack.function(&ResourceLocation::parse(&format!("t:f/m{i}")).unwrap()).map(|h| h.render())).collect();
        let has = |line: &str| helpers.iter().any(|h| h.contains(line));
        assert!(has("$execute as @e[tag=$(h0),distance=..$(h1)] run function t:f/b0\n"), "{helpers:?}");
        assert!(has("$kill @a[tag=$(h0),limit=1]\n"), "{helpers:?}");
        assert!(has("$return run execute if entity @e[type=$(h0)]"), "{helpers:?}");
        // a selector without variables is unchanged
        let c = build_main("fn f() { kill(@e[tag=a]); }");
        assert_eq!(fn_text(&c, "t:f"), "kill @e[tag=a]\n");
    }

    #[test]
    fn exists_and_tag_has_still_test_directly() {
        let c = build_main("fn f() -> bool { return exists(@e[tag=a]) && tag::has(@s, \"b\"); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("execute store success score") && f.contains("if entity @e[tag=a] if entity @s[tag=b]"), "{f}");
    }

    #[test]
    fn run_command_stores_the_success_and_the_result_and_builds_a_result() {
        let c = build_main("fn f() { run_command(\"time set day\"); let r = run_command(\"scoreboard players get #a t\"); print(r.unwrap_or(0 - 1)); }");
        let f = fn_text(&c, "t:f");
        assert!(f.starts_with("time set day\nexecute store success score #f.v_ok t store result score #f.v_val t run scoreboard players get #a t\n"), "{f}");
        assert!(f.contains("data modify storage t:vars f.v_res set value {t:1}\nexecute unless score #f.v_ok t matches 0 run function t:f/b0"), "{f}");
        // computed text is a macro line holding the whole command, called with both stores
        let c = build_main("fn f(n: int) { let r = run_command(f\"say {n}\"); print(r.is_ok()); }");
        assert_eq!(fn_text(&c, "t:f/m1").trim_end(), "$return run $(h0)");
        assert!(fn_text(&c, "t:f").contains("execute store success score #f.v_ok t store result score #f.v_val t run function t:f/m1 with storage t:macro"));
        // a literal command is checked at compile time
        assert!(build_err("fn f() { run_command(\"/say hi\"); }").contains("a command has no `/` in front here"));
    }

    #[test]
    fn particle_is_a_typed_command_with_optional_coordinates() {
        let c = build_main("fn f(kind: str) { particle(\"campfire_signal_smoke\"); particle(\"end_rod\", ^, ^1, ^); particle(kind, ~, ~, ~); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("particle minecraft:campfire_signal_smoke\n"), "{f}");
        assert!(f.contains("particle minecraft:end_rod ^ ^1 ^\n"), "{f}");
        assert!(fn_text(&c, "t:f/m0").contains("$particle $(h0) ~ ~ ~"), "{}", fn_text(&c, "t:f/m0"));
        assert!(build_err("fn f() { particle(\"Bad Id\"); }").contains("invalid id"));
    }

    #[test]
    fn particles_take_data_a_spread_a_mode_and_viewers() {
        let c = build_main("fn f(n: int) { particle(\"item\", { item: { id: \"minecraft:diamond\", count: 1 } }, ~, ~1, ~, 0.2, 0.2, 0.2, 0.1, 20, \"force\"); particle(\"dust\", { color: [1.0, 0.0, 0.0], scale: 1.5 }, ~, ~, ~, 0, 0, 0, 0, n, \"normal\", @a[distance=..20]); particle(\"block\", { block_state: \"minecraft:stone\" }, ^, ^, ^2, -0.5, 0.25, 1, 0.01, 5); particle(\"entity_effect\", { color: [0.2, 0.4, 1.0, 1.0] }); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("particle minecraft:item{item:{id:\"minecraft:diamond\",count:1}} ~ ~1 ~ 0.2 0.2 0.2 0.1 20 force\n"), "{f}");
        assert!(f.contains("particle minecraft:block{block_state:\"minecraft:stone\"} ^ ^ ^2 -0.5 0.25 1 0.01 5\n"), "{f}");
        assert!(f.contains("particle minecraft:entity_effect{color:[0.2f,0.4f,1f,1f]}\n"), "{f}");
        // a count chosen at run time is a macro argument
        assert!(fn_text(&c, "t:f/m0").contains("$particle minecraft:dust{color:[1f,0f,0f],scale:1.5f} ~ ~ ~ 0 0 0 0 $(h0) normal @a[distance=..20]"));
        // mistakes: wrong group of arguments, a variable where a number is written out, a variable in
        // the data, options stuck to the name, a bad mode, a negative speed or count
        assert!(build_err("fn f() { particle(\"end_rod\", ~, ~, ~, 1, 2); }").contains("takes 1, 4, 9, 10 or 11 arguments"));
        assert!(build_err("fn f(d: int) { particle(\"end_rod\", ~, ~, ~, d, 0, 0, 0, 1); }").contains("expected a number written out"));
        assert!(build_err("fn f(d: int) { particle(\"item\", { count: d }); }").contains("not a constant"));
        assert!(build_err("fn f() { particle(\"item{count:1}\"); }").contains("their own argument"));
        assert!(build_err("fn f() { particle(\"end_rod\", ~, ~, ~, 0, 0, 0, 0, 1, \"loud\"); }").contains("`\"force\"` or `\"normal\"`"));
        assert!(build_err("fn f() { particle(\"end_rod\", ~, ~, ~, 0, 0, 0, -1, 1); }").contains("negative"));
        assert!(build_err("fn f() { particle(\"end_rod\", ~, ~, ~, 0, 0, 0, 0, -3); }").contains("negative"));
    }

    #[test]
    fn entity_movement_methods_are_slab_code_over_run_command() {
        let c = build_calls("fn f(e: Entity) { e.move_local(0, 0, 5); e.set_rotation(90, 0); }");
        // the library functions are generated because they are called, and nothing else of Entity is
        for used in ["game__entity__move_local", "game__entity__set_rotation"] {
            assert!(c.pack.function(&ResourceLocation::parse(&format!("t:{used}")).unwrap()).is_some(), "{used}");
        }
        assert!(c.pack.function(&ResourceLocation::parse("t:game__entity__set_velocity").unwrap()).is_none());
    }

    fn limit_warnings_of(src: &str) -> Vec<String> {
        build_main(src).warnings.into_iter().filter(|w| w.message.contains("commands in one tick")).map(|w| format!("{} | {}", w.message, w.hint.unwrap_or_default())).collect()
    }

    #[test]
    fn an_entry_point_that_surely_runs_too_many_commands_is_warned_about() {
        // 30,000 trips of a body of several commands: far past 65,536
        let w = limit_warnings_of("#[load] fn boot() { for i in 0..30000 { say(\"x\"); } }");
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("`boot` runs about") && w[0].contains("30000 times"), "{w:?}");
        // a loop that fits, or one whose length the compiler cannot tell, says nothing
        assert!(limit_warnings_of("#[load] fn boot() { for i in 0..100 { say(\"x\"); } }").is_empty());
        assert!(limit_warnings_of("global n: int = 5; #[load] fn boot() { n = 40000; let mut i = 0; while i < n { say(\"x\"); i += 1; } }").is_empty(), "the bound can change");
        assert!(limit_warnings_of("#[load] fn boot() { loop { say(\"x\"); break; } }").is_empty());
        // the same size through a called function still counts
        let w = limit_warnings_of("fn work() { for i in 0..30000 { say(\"x\"); } } #[tick] fn each() { work(); }");
        assert_eq!(w.len(), 1, "{w:?}");
    }

    #[test]
    fn counting_while_loops_are_understood_only_when_nothing_can_change_the_count() {
        let big = "say(\"x\");";
        // `while i < N { ...; i += k; }`, with a literal or an unassigned global as the bound
        for (src, expect) in [
            (format!("#[load] fn boot() {{ let mut i = 0; while i < 30000 {{ {big} i += 1; }} }}"), true),
            (format!("global n: int = 30000; #[load] fn boot() {{ let mut i = 0; while i < n {{ {big} i += 1; }} }}"), true),
            (format!("#[load] fn boot() {{ let mut i = 0; while i <= 29999 {{ {big} i += 1; }} }}"), true),
            (format!("#[load] fn boot() {{ let mut i = 0; while i < 60000 {{ {big} i += 2; }} }}"), true),
            // a `break`, a second change of the counter, a counter set from something unknown
            (format!("#[load] fn boot() {{ let mut i = 0; while i < 30000 {{ {big} if i == 7 {{ break; }} i += 1; }} }}"), false),
            (format!("#[load] fn boot() {{ let mut i = 0; while i < 30000 {{ {big} i += 1; i += 1; }} }}"), false),
            (format!("#[load] fn boot() {{ let mut i = 0; while i < 30000 {{ {big} if i > 3 {{ i = 0; }} i += 1; }} }}"), false),
            (format!("fn start() -> int {{ return 0; }} #[load] fn boot() {{ let mut i = start(); while i < 30000 {{ {big} i += 1; }} }}"), false),
        ] {
            assert_eq!(!limit_warnings_of(&src).is_empty(), expect, "{src}");
        }
    }

    #[test]
    fn a_command_limit_is_set_by_the_first_load_function_and_put_back_by_uninstall() {
        let d = Dir::new("limit", &[("main.slab", &format!("{PRELUDE}#[load] fn boot() {{ say(\"hi\"); }}"))]);
        let c = match compile(&d.0, &Options { namespace: Some("t".into()), command_limit: Some(900000), ..Options::default() }) {
            Ok(c) => c,
            Err(e) => panic!("{}", e.render()),
        };
        let setup = fn_text(&c, "t:_limit_setup");
        // the old value is read once (a stored query), then the rule is set
        let remember = fn_text(&c, "t:_limit_setup/b0");
        assert!(remember.contains("store result score") && remember.contains("run gamerule minecraft:max_command_sequence_length\n"), "{remember}");
        assert!(setup.contains("gamerule minecraft:max_command_sequence_length 900000"), "{setup}");
        assert!(fn_text(&c, "t:_limit_restore/m0").contains("$gamerule minecraft:max_command_sequence_length $(h0)"));
        assert!(fn_text(&c, "t:_uninstall").contains("function t:_limit_restore"));
        // `_init` no longer calls the load functions: each is its own entry of the load tag, after the setup
        assert!(!fn_text(&c, "t:_init").contains("function t:boot"));
        let files = c.pack.files().unwrap();
        let tag = String::from_utf8_lossy(&files["data/minecraft/tags/function/load.json"]).into_owned();
        let order: Vec<usize> = ["t:_init", "t:_limit_setup", "t:boot"].iter().map(|n| tag.find(n).unwrap_or_else(|| panic!("{n} in {tag}"))).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{tag}");
        // not asked for: nothing of it
        let c = build_main("#[load] fn boot() { say(\"hi\"); }");
        assert!(c.pack.function(&ResourceLocation::parse("t:_limit_setup").unwrap()).is_none());
        assert!(fn_text(&c, "t:_init").contains("function t:boot"));
    }

    #[test]
    fn a_task_is_a_state_machine_that_suspends_when_its_budget_is_spent() {
        let c = build_main("task fn work(n: int) { let mut i = 0; while i < n { i += 1; } say(\"done\"); } #[load] fn boot() { start work(100000); }");
        // `start` stores the arguments, resets the state and asks for the first slice; it does not run anything itself
        let start = fn_text(&c, "t:work");
        assert!(start.contains("#g.work__arg_n t") && start.contains("#g.work__state t 0") && start.contains("#g.work__running t 1"), "{start}");
        assert!(start.contains("schedule function t:work__step 1t"), "{start}");
        // the step is guarded like an entry point, and the body asks for the next tick when its budget is gone
        assert!(fn_text(&c, "t:work__step").contains("function t:work__step__run"));
        let all: String = c.pack.functions().filter(|(id, _)| id.path().starts_with("work__step__run")).map(|(_, f)| f.render()).collect();
        assert!(all.contains("schedule function t:work__step 1t") && all.contains("return 1"), "{all}");
        assert!(all.contains("scoreboard players remove") || all.contains("scoreboard players operation"), "{all}");
        // the loop is in a block of its own, so a resumed task does not run its set-up again
        assert!(c.pack.function(&ResourceLocation::parse("t:_watchdog").unwrap()).is_some());
        // a task cannot be entered any other way
        assert!(build_err("task fn work() {} #[load] fn boot() { work(); }").contains("is a task"));
    }

    #[test]
    fn entry_points_are_guarded_against_a_silent_cut_off() {
        let c = build_calls("#[load] fn boot() { say(\"hi\"); } #[tick] fn each() { say(\"t\"); } fn plain() { say(\"p\"); }");
        // the entry point sets a flag, runs the body, and clears the flag: a body cut short leaves it set
        assert_eq!(fn_text(&c, "t:boot").lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>(), ["scoreboard players set #g.boot__cut t 1", "function t:boot__run", "scoreboard players set #g.boot__cut t 0"]);
        assert!(fn_text(&c, "t:boot__run").contains("say hi"));
        // a function nobody enters is not guarded, and `_watchdog` (a tick function) reports flags still set
        assert!(c.pack.function(&ResourceLocation::parse("t:plain__run").unwrap()).is_none());
        let w = fn_text(&c, "t:_watchdog");
        assert!(w.contains("execute if score #g.boot__cut t matches 1") && w.contains("execute if score #g.each__cut t matches 1"), "{w}");
        let b = (0..4).map(|i| c.pack.function(&ResourceLocation::parse(&format!("t:_watchdog/b{i}")).unwrap()).map(|f| f.render()).unwrap_or_default()).collect::<String>();
        assert!(b.contains("was cut off") && b.contains("#g._cutoffs t"), "{b}");
        // no entry points, no watchdog
        let c = build_calls("fn plain() { say(\"p\"); }");
        assert!(c.pack.function(&ResourceLocation::parse("t:_watchdog").unwrap()).is_none());
    }

    #[test]
    fn rotated_as_makes_local_coordinates_follow_that_entitys_facing() {
        let c = build_main("fn f() { as @e[tag=ring] at @p rotated as @s { tp(@s, ^, ^, ^5); } }");
        assert!(fn_text(&c, "t:f").contains("execute as @e[tag=ring] at @p rotated as @s run function t:f/b0"), "{}", fn_text(&c, "t:f"));
        assert!(fn_text(&c, "t:f/b0").contains("teleport @s ^ ^ ^5"));
    }

    #[test]
    fn be_is_as_and_at_with_one_lookup() {
        let c = build_main("fn f(e: Entity) { be e { tp(@s, ~, ~1, ~); } be @a[tag=x] positioned ~ ~2 ~ { say(\"hi\"); } }");
        let m = fn_text(&c, "t:f/m0");
        assert!(m.contains("execute as @e[scores={t_id=$(h0)},limit=1] at @s run function t:f/b0"), "{m}");
        assert!(fn_text(&c, "t:f").contains("execute as @a[tag=x] at @s positioned ~ ~2 ~ run function t:f/b1"), "{}", fn_text(&c, "t:f"));
        // the entity value is stored once for `be`; `as e at e` needs it twice
        let twice = build_main("fn f(e: Entity) { as e at e { tp(@s, ~, ~1, ~); } }");
        let count = |c: &Compiled| fn_text(c, "t:f").matches("store result storage t:macro").count();
        assert_eq!((count(&c), count(&twice)), (1, 2));
    }

    #[test]
    fn a_selector_becomes_a_handle_through_the_id_helper() {
        let c = build_main("fn f() -> Entity { let me = @p; return me; }");
        let f = fn_text(&c, "t:f");
        // the id is read back from #new_id after the helper ran for the matched entity
        assert!(f.contains("scoreboard players set #new_id t 0\nexecute as @p run function t:_ensure_id\n"), "{f}");
        assert!(f.contains("execute as @p run function t:_ensure_id\nscoreboard players operation #f.v_me t = #new_id t\n"), "{f}");
        assert_eq!(
            fn_text(&c, "t:_ensure_id").lines().collect::<Vec<_>>(),
            ["# generated by slab: the executing entity's id, allocated on first use", "execute unless score @s t_id matches 1.. run function t:_alloc_id", "scoreboard players operation #new_id t = @s t_id"]
        );
        assert!(fn_text(&c, "t:_alloc_id").contains("scoreboard players operation @s t_id = #next_id t"));
        let init = fn_text(&c, "t:_init");
        assert!(init.contains("scoreboard objectives add t_id dummy"), "{init}");
        assert!(init.contains("execute unless score #next_id t matches -2147483648..2147483647 run scoreboard players set #next_id t 0"), "{init}");
        assert!(fn_text(&c, "t:_uninstall").contains("scoreboard objectives remove t_id"));
    }

    #[test]
    fn library_functions_written_in_slab_are_only_generated_when_used() {
        let c = build_main("fn f() { kill(@s); }");
        assert!(c.pack.function(&ResourceLocation::parse("t:game__entity__position").unwrap()).is_none());
        let c = build_main("fn f(e: Entity) { let p = e.position(); print(p.is_ok()); }");
        assert!(c.pack.function(&ResourceLocation::parse("t:game__entity__position").unwrap()).is_some());
        // it is built on run_command with the handle's selector as text
        let f = fn_text(&c, "t:game__entity__position/m0");
        assert!(f.contains("@e[scores={t_id=$(h0)},limit=1]"), "{f}");
        assert!(c.pack.function(&ResourceLocation::parse("t:game__entity__fetch").unwrap()).is_none());
    }

    #[test]
    fn programs_without_entities_get_no_entity_machinery() {
        let c = build_main("fn f() { kill(@e[tag=x]); }");
        assert!(c.pack.function(&ResourceLocation::parse("t:_ensure_id").unwrap()).is_none());
        assert!(!fn_text(&c, "t:_init").contains("t_id"));
    }

    #[test]
    fn summon_as_a_value_creates_and_numbers_the_entity() {
        let c = build_main("fn f(x: int) -> Entity { return summon(\"minecraft:zombie\", x, 64, 3); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("scoreboard players set #new_id t 0"), "{f}");
        assert_eq!(fn_text(&c, "t:f/m0"), "$execute positioned $(h0) 64 3 summon minecraft:zombie run function t:_new_entity\n");
        let new = fn_text(&c, "t:_new_entity");
        assert!(new.contains("function t:_alloc_id") && new.contains("tag @s add t.owned") && new.contains("scoreboard players operation #new_id t = @s t_id"), "{new}");
        // the player/ownership tag is only put on entities the program created
        assert!(!fn_text(&c, "t:_ensure_id").contains("t.owned"));
        assert!(fn_text(&c, "t:_uninstall").contains("kill @e[tag=t.owned]"));
    }

    #[test]
    fn a_handle_is_found_again_by_its_id() {
        let c = build_main("fn f(b: Entity) -> bool { tp(b, 1, 2, 3); effect::give(b, \"speed\", 10s); return kill(b); }");
        let f = fn_text(&c, "t:f");
        assert_eq!(fn_text(&c, "t:f/m0"), "$teleport @e[scores={t_id=$(h0)},limit=1] 1 2 3\n");
        assert_eq!(fn_text(&c, "t:f/m1"), "$effect give @e[scores={t_id=$(h0)},limit=1] minecraft:speed 10\n");
        assert_eq!(fn_text(&c, "t:f/m2"), "$return run kill @e[scores={t_id=$(h0)},limit=1]\n");
        // every use feeds the handle's value in
        assert!(f.contains("execute store result storage t:macro h0 int 1 run scoreboard players get #f.v_b t"), "{f}");
    }

    #[test]
    fn handles_work_as_context_targets_scores_and_existence_tests() {
        let c = build_main("objective pts = \"dummy\"; fn f(b: Entity) { as b at b { say(\"x\"); } pts[b] += 2; print(exists(b)); }");
        let f = fn_text(&c, "t:f");
        assert!(f.contains("function t:f/m0 with storage t:macro"), "{f}");
        assert_eq!(fn_text(&c, "t:f/m0"), "$execute as @e[scores={t_id=$(h0)},limit=1] at @e[scores={t_id=$(h1)},limit=1] run function t:f/b0\n");
        assert_eq!(fn_text(&c, "t:f/m1"), "$scoreboard players add @e[scores={t_id=$(h0)},limit=1] pts 2\n");
        assert_eq!(fn_text(&c, "t:f/m2"), "$return run execute if entity @e[scores={t_id=$(h0)},limit=1]\n");
    }

    #[test]
    fn handles_are_ints_inside_lists_and_structs() {
        let c = build_main("struct S { e: Entity } fn f(a: Entity) { let xs = [a, a]; let s = S { e: a }; kill(xs[0]); kill(s.e); }");
        let f = fn_text(&c, "t:f");
        // stored as int tags like any int
        assert!(f.contains("execute store result storage t:vars f.t_0 int 1 run scoreboard players get #f.v_a t") || f.contains("int 1 run scoreboard players get #f.v_a t"), "{f}");
    }

    #[test]
    fn namespaces() {
        assert_eq!(default_namespace(Path::new("/tmp/My-Cool Game")), "my_cool_game");
        assert!(validate_namespace("ok_name").is_ok());
        assert!(validate_namespace("Bad").is_err());
        assert!(validate_namespace("a b").is_err());
        let d = Dir::new("ns", &[("main.slab", "fn main() {}")]);
        let Err(e) = compile(&d.0, &Options { namespace: Some("Bad".into()), ..Options::default() }) else { panic!() };
        assert!(e.render().contains("invalid namespace"));
    }

    #[test]
    fn backend_limits_are_reported_with_spans() {
        let d = Dir::new("limit", &[("main.slab", "objective o = \"dummy\"; fn f(n: str) { o[n] = 1; }")]);
        let Err(e) = compile(&d.0, &Options::default()) else { panic!() };
        let text = e.render();
        assert!(text.contains("score holder must be a selector or a string literal"), "{text}");
        assert!(text.contains("main.slab:1:"), "{text}");
    }

    #[test]
    fn check_without_generating() {
        let d = Dir::new("check", &[("main.slab", "import u; fn main() { u::f(); }"), ("u.slab", "pub fn f() {}")]);
        let c = check(&d.0).ok().unwrap();
        assert_eq!((c.modules, c.functions), (2, 2));
    }

    #[test]
    fn functions_named_in_raw_commands_keep_their_files() {
        // `helper` and `other` have one call each, so they are copied into it; the raw commands
        // name them too, and the game runs those by name
        let c = build(&[("main.slab", "import game::*;\nfn helper() { say(\"a\"); }\nfn other() { say(\"b\"); }\nfn gone() { say(\"c\"); }\npub fn go() { helper(); other(); gone(); /execute as @e[type=interaction] on target run function t:helper; /schedule function t:other 1t; }")]);
        let has = |name: &str| c.pack.function(&ResourceLocation::parse(name).unwrap()).is_some();
        assert!(has("t:helper") && has("t:other"), "named in raw commands");
        assert!(!has("t:gone"), "named nowhere: copied into its caller and left out");
    }

    #[test]
    fn objectives_of_modules_have_the_namespace_in_front() {
        let c = build(&[("main.slab", "import maps::arena; objective kills = \"dummy\"; fn f() { arena::points[\"#a\"] = 1; kills[\"#a\"] = 2; }"), ("maps/arena.slab", "pub objective points = \"dummy\";")]);
        let init = fn_text(&c, "t:_init");
        assert!(init.contains("scoreboard objectives add kills dummy\n") && init.contains("scoreboard objectives add t.maps__arena_points dummy\n"), "{init}");
        assert_eq!(fn_text(&c, "t:f"), "scoreboard players set #a t.maps__arena_points 1\nscoreboard players set #a kills 2\n");
    }

    /// The project `app`, which lists `lib = { path = "../lib" }` (and maybe more) in its Slab.toml.
    fn app_with(files: &[(&str, &str)]) -> (Dir, Result<Compiled, String>) {
        let d = Dir::new("deps", files);
        let c = compile(&d.0.join("app"), &Options { tests: true, scenarios: true, ..Options::default() }).map_err(|e| e.render());
        (d, c)
    }

    const APP: &str = "[project]\nname = \"app\"\n[dependencies]\nlib = { path = \"../lib\" }\n";

    #[test]
    fn a_dependency_is_compiled_into_the_pack_with_its_names_in_front() {
        let (_d, c) = app_with(&[
            ("app/Slab.toml", APP),
            ("app/src/main.slab", "import lib; import lib::util as lu; import util; global total: int = 1; objective kills = \"dummy\";\n#[load] fn boot() { total = lib::started; }\nfn go() { lu::bump(); util::bump(); start lu::slow(3); }\n#[test] fn mine() {}\n#[scenario] fn mine_measured() {}"),
            ("app/src/util.slab", "pub global count: int = 0; pub objective points = \"dummy\"; pub fn bump() { count += 1; points[\"#a\"] = 1; }"),
            ("lib/Slab.toml", "[project]\nname = \"lib\"\n[build]\ntask-budget = 2000\ncommand-limit = 500000\n"),
            ("lib/src/main.slab", "import util; pub global started: int = 0; global total: int = 5; objective kills = \"dummy\";\n#[load] fn setup() { started = 42; kills[\"#k\"] = 1; }\n#[tick] fn tick() { total += 1; }\npub fn unused() { util::bump(); }\n#[test] fn theirs() {}\n#[scenario] fn theirs_measured() {}"),
            ("lib/src/util.slab", "pub global count: int = 0; pub objective points = \"dummy\"; pub fn bump() { count += 1; points[\"#a\"] = 1; }\npub task fn slow(n: int) { let mut i = 0; while i < n { i += 1; } }"),
        ]);
        let c = c.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.namespace, "app");
        let init = fn_text(&c, "app:_init");
        for objective in ["app", "kills", "app.util_points", "app.lib_kills", "app.lib__util_points"] {
            assert!(init.contains(&format!("scoreboard objectives add {objective} dummy\n")), "{objective}: {init}");
        }
        for global in ["total", "lib__total", "util__count", "lib__util__count", "lib__started"] {
            assert!(init.contains(&format!("score #g.{global} app ")), "{global}: {init}");
        }
        assert_eq!(fn_text(&c, "app:lib__util__bump"), "scoreboard players add #g.lib__util__count app 1\nscoreboard players set #a app.lib__util_points 1\n");
        assert_eq!(fn_text(&c, "app:util__bump"), "scoreboard players add #g.util__count app 1\nscoreboard players set #a app.util_points 1\n");
        // the library's #[load] runs first (here as entries of their own in the load tag, because
        // of the command limit), and its #[tick] too
        let files = c.pack.files().unwrap();
        let load = String::from_utf8_lossy(&files["data/minecraft/tags/function/load.json"]).into_owned();
        let at = |f: &str| load.find(&format!("\"app:{f}\"")).unwrap_or_else(|| panic!("{f}: {load}"));
        assert!(at("_init") < at("lib__setup") && at("lib__setup") < at("boot"), "{load}");
        assert!(String::from_utf8_lossy(&files["data/minecraft/tags/function/tick.json"]).contains("\"app:lib__tick\""));
        // what nothing reaches is left out, and so are the library's tests and scenarios
        assert!(c.pack.function(&ResourceLocation::parse("app:lib__unused").unwrap()).is_none());
        assert_eq!(c.tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["mine", "mine_measured"]);
        // the library's task keeps its budget; the pack takes the library's larger command limit
        assert!(fn_text(&c, "app:lib__util__slow__step__run").contains("scoreboard players set #lib__util__slow__step__run.v_budget app 2000\n"));
        assert!(c.pack.functions().any(|(_, f)| f.render().contains("max_command_sequence_length 500000")));
    }

    #[test]
    fn settings_and_mistakes_of_dependencies() {
        let lib = |toml: &str, main: &str| app_with(&[("app/Slab.toml", APP), ("app/src/main.slab", "import lib; fn f() { lib::f(); }"), ("lib/Slab.toml", toml), ("lib/src/main.slab", main)]).1;
        let plain = "[project]\nname = \"lib\"\n";
        assert!(lib(plain, "pub fn f() {}").is_ok());
        // a dependency is for every version the project is built for
        let e = lib("[project]\nname = \"lib\"\nminecraft = \"26.3\"\n", "pub fn f() {}").err().unwrap();
        assert!(e.contains("the dependency `lib`") && e.contains("is for Minecraft 26.3, not 26.4"), "{e}");
        // its own storage is not there once it is part of another pack
        let e = lib(plain, "pub fn f() { run_command(\"data get storage lib:globals x\"); }").err().unwrap();
        assert!(e.contains("names the storage `lib:..` of the dependency") && e.contains("main.slab:1:"), "{e}");
        assert!(lib("[project]\nname = \"lib\"\n[lint]\nown-storage = \"off\"\n", "pub fn f() { run_command(\"data get storage lib:globals x\"); }").is_err(), "also when its own build is told not to warn");
        // the mods it uses count for its code
        assert!(lib(plain, "import game::*; pub fn f() { summon(\"create:thing\"); }").is_err());
        assert!(lib("[project]\nname = \"lib\"\nuses = [\"create\"]\n", "import game::*; pub fn f() { summon(\"create:thing\"); }").is_ok());
        // warnings about its code are for its own build, not for the project that uses it
        let c = lib(plain, "pub fn f() { let badName = 1; }").unwrap();
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
        // its build command does not run yet, so it is an error instead of a pack without what it makes
        for build in ["command = [\"tools/make.sh\"]", "include-pack = [\"extra\"]"] {
            let e = lib(&format!("[project]\nname = \"lib\"\n[build]\n{build}\n"), "pub fn f() {}").err().unwrap();
            assert!(e.contains("the dependency `lib`") && e.contains("the build commands and packs of dependencies come in a later version"), "{e}");
        }
        let e = lib(plain, "pub fn f() { let badName = 1; let x: int = \"no\"; }").err().unwrap();
        assert!(e.contains("mismatched types") && !e.contains("unused variable"), "{e}");
    }

    #[test]
    fn a_dependency_of_a_dependency_is_its_own() {
        let files = |app_main: &str| {
            app_with(&[
                ("app/Slab.toml", APP),
                ("app/src/main.slab", app_main),
                ("lib/Slab.toml", "[project]\nname = \"lib\"\n[dependencies]\ninner = { path = \"../inner\" }\n"),
                ("lib/src/main.slab", "import inner; pub fn f() -> int { return inner::g(); }"),
                ("inner/Slab.toml", "[project]\nname = \"inner\"\n"),
                ("inner/src/main.slab", "pub global hits: int = 0; pub fn g() -> int { hits += 1; return hits; }"),
            ])
            .1
        };
        let c = files("import lib; fn go() { let x = lib::f(); }").unwrap_or_else(|e| panic!("{e}"));
        assert!(fn_text(&c, "app:lib__inner__g").contains("#g.lib__inner__hits app"));
        // only what the project lists itself can be named
        assert!(files("import lib::inner; fn go() {}").err().unwrap().contains("`lib::inner` is a dependency of `lib`, not one of its modules"));
        assert!(files("import lib::*; fn go() { inner::g(); }").err().unwrap().contains("cannot find module `inner`"));
        assert!(files("import lib::{inner}; fn go() {}").err().unwrap().contains("has no item `inner`"));
        assert!(files("import lib; fn go() { lib::inner::g(); }").is_err());
    }
}
