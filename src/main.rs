use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slab::compile::{self, Options};
use slab::diag::SourceFile;
use slab::syntax::parse;

const USAGE: &str = "usage:
  slab new NAME                 create a project: NAME/Slab.toml and NAME/src/main.slab
  slab init                     make the current directory a project (moves .slab files into src/)
  slab build [PATH] [options]   compile a project to a data pack
  slab check [PATH]             parse and type-check a project, reporting errors and warnings
  slab fmt [PATH...] [options]  format source files in place (a project, a directory or files)
  slab test [PATH] [options]    run the project's #[test] functions on a real Minecraft server
  slab bench [PATH] [FILTER]    measure the project's #[scenario] functions on a real Minecraft server
  slab mods PATH... [options]   read the ids of your mods from their jars (PATH: the mods folder)
  slab parse <file.slab>        parse one file and print its syntax tree
  slab --version                print the version

A project is a directory with a Slab.toml and its code in src/, where src/main.slab is the root
module. PATH is that directory, or any directory inside it (default: .), or the path of main.slab.
Other .slab files are modules: `import a::b;` loads src/a/b.slab. (A bare directory with a
main.slab and no Slab.toml also works.)

test options (needs Java 25+; the server is downloaded once from Mojang):
  --accept-eula          you accept the Minecraft EULA (https://aka.ms/MinecraftEULA), needed to download the server
  --filter TEXT          only the tests whose name contains TEXT
  --list                 list the tests without running them
  --timeout SECS         seconds one test may take (default 60, or [test] timeout in Slab.toml)
  --java PATH            the Java to run the server with
  --jar PATH             use this server jar instead of downloading one
  --seed N               the world seed (default 0, or [test] seed); the same seed, the same run
  --strict-commands      every test fails when a command whose result it ignores fails (see #[test(lenient)])
  --realtime             let game time pass by itself (default: it is stepped, so it does not depend on speed)
  --hold                 after the tests, keep the server running for you, with a console
  --serve                start the server with the pack and no tests, for you to join and use
  --port N               the server port (--hold/--serve use 25565 when it is free)
  --memory N             gigabytes of memory for the server (default 1, or [test] memory)
  --optimize LEVEL       build the pack with this optimization level (none or normal, as for build)
  --no-build-command     do not run the command of [build] in Slab.toml
  -v, --verbose          show the server log of every test

bench options (and --accept-eula, --java, --jar, --seed, --memory, --optimize, --no-build-command and -v of test):
  --runs N               measured runs of each scenario (default 10)
  --warmup N             runs of each scenario before those, not measured (default 5, at least 1)
  --timeout SECS         seconds of game time one run may take (default 600)
  --list                 list the scenarios without running them
  FILTER                 only the scenarios whose name contains it (with no PATH: `slab bench . NAME`)

fmt options:
  --check                change nothing; list the files that are not formatted and exit with 1
  --stdin                read one file from standard input and write it formatted to standard output

build options (they override Slab.toml):
  -o, --out DIR          write the data pack folder here (default: <project>/build/<namespace>)
  --zip                  also write DIR.zip
  -w, --watch            keep running and build again whenever a source file is saved
  --namespace NAME       data pack namespace (default: from Slab.toml, else the directory's name)
  --description TEXT     description shown by /datapack list
  --abort-on-unwrap      a failed unwrap()/expect() also runs `datapack disable` for the pack
  --pack-id ID           the pack id for that (default: file/<namespace>)
  --task-budget N        commands a `task fn` may use per tick (default 30000)
  --command-limit N      set the game's commands-per-tick limit to N when the pack loads (see docs)
  --optimize LEVEL       none, or normal (the default): copy small functions into their callers
  --no-build-command     do not run the command of [build] in Slab.toml (include-pack still is merged)

mods options:
  --minecraft VERSION    the version the mods are for (default: the one in Slab.toml)

version options, for build, test and bench (Slab.toml lists the versions: minecraft = [\"26.3\", \"26.4\"]):
  --minecraft VERSION    this Minecraft version, listed or not (default: the newest one listed, else the newest there is)
  --all                  every version listed, one after the other";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match cmd.as_str() {
        "new" => match rest {
            [name] => new_project(Path::new(name)),
            _ => usage_error("`slab new` takes the name of the project"),
        },
        "init" => match rest {
            [] => init_project(Path::new(".")),
            _ => usage_error("`slab init` takes no arguments"),
        },
        "build" => build(rest),
        "check" => match rest {
            [] => check(Path::new(".")),
            [path] => check(Path::new(path)),
            _ => usage_error("`slab check` takes at most one path"),
        },
        "fmt" => fmt(rest),
        "test" => test(rest),
        "bench" => bench(rest),
        "mods" => mods(rest),
        "parse" => match rest {
            [path] => parse_file(path),
            _ => usage_error("`slab parse` takes one file"),
        },
        "-V" | "--version" | "version" => {
            println!("slab {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => usage_error(&format!("unknown command `{other}`")),
    }
}

/// `slab mods PATH.. [--minecraft VERSION]`: writes the ids of mods next to `Slab.toml`.
fn mods(args: &[String]) -> ExitCode {
    let (mut paths, mut version) = (Vec::new(), None);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--minecraft" => match args.next() {
                Some(v) => version = Some(v.clone()),
                None => return usage_error("`--minecraft` needs a version"),
            },
            flag if flag.starts_with('-') => return usage_error(&format!("unknown option `{flag}`")),
            path => paths.push(std::path::PathBuf::from(path)),
        }
    }
    if paths.is_empty() {
        return usage_error("`slab mods` takes the folder with your mods, or some jars");
    }
    let fail = |message: String| {
        eprintln!("error: {message}");
        ExitCode::FAILURE
    };
    let Some(dir) = slab::manifest::find_dir(Path::new(".")) else { return fail("there is no Slab.toml here: run `slab mods` in the project".to_owned()) };
    let target = match version {
        Some(v) => slab::datapack::Target::parse(&v),
        None => match slab::manifest::load(&dir).map(|m| m.minecraft).as_deref() {
            Err(m) => Err(m.clone()),
            Ok([]) => Ok(slab::datapack::Target::LATEST),
            Ok([one]) => slab::datapack::Target::parse(one),
            Ok([first, ..]) => Err(format!("the project is for several versions: say which one the mods are for, such as `--minecraft {first}`")),
        },
    };
    let target = match target {
        Ok(t) => t,
        Err(m) => return fail(m),
    };
    let report = match slab::mods::read(&paths) {
        Ok(r) => r,
        Err(m) => return fail(m),
    };
    for (path, why) in &report.broken {
        eprintln!("warning: cannot read {}: {why}", path.display());
    }
    let file = dir.join(slab::mods::file_name(target));
    if let Err(e) = std::fs::write(&file, report.mods.to_text()) {
        return fail(format!("cannot write {}: {e}", file.display()));
    }
    println!("wrote {}: {} from {}, for Minecraft {target}", file.display(), plural(report.mods.count(), "id"), plural(report.jars, "jar"));
    ExitCode::SUCCESS
}

fn usage_error(msg: &str) -> ExitCode {
    eprintln!("error: {msg}\n\n{USAGE}");
    ExitCode::from(2)
}

fn print_warnings(sources: &slab::diag::SourceMap, warnings: &[slab::diag::Diagnostic]) {
    for w in warnings {
        eprintln!("{}", sources.render(w));
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn check(path: &Path) -> ExitCode {
    match compile::check(path) {
        Ok(c) => {
            print_warnings(&c.sources, &c.warnings);
            let versions: Vec<&str> = c.targets.iter().map(|t| t.name).collect();
            println!("ok for Minecraft {}: {}, {}, {}", versions.join(", "), plural(c.modules, "module"), plural(c.functions, "function"), plural(c.warnings.len(), "warning"));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprint!("{}", e.render());
            ExitCode::from(1)
        }
    }
}

#[derive(Clone)]
struct BuildArgs {
    path: PathBuf,
    out: Option<PathBuf>,
    zip: bool,
    /// Rebuild whenever a source file changes (`--watch`).
    watch: bool,
    /// Every version `Slab.toml` lists (`--all`).
    all: bool,
    /// Do not run the `[build]` command (`--no-build-command`).
    no_build_command: bool,
    opts: Options,
}

fn parse_build_args(args: &[String]) -> Result<BuildArgs, String> {
    let mut b = BuildArgs { path: PathBuf::from("."), out: None, zip: false, watch: false, all: false, no_build_command: false, opts: Options::default() };
    let mut path_set = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("`{name}` needs a value"));
        match a.as_str() {
            "-o" | "--out" => b.out = Some(PathBuf::from(value(a)?)),
            "--zip" => b.zip = true,
            "--all" => b.all = true,
            "-w" | "--watch" => b.watch = true,
            "--no-build-command" => b.no_build_command = true,
            "--namespace" => b.opts.namespace = Some(value(a)?),
            "--description" => b.opts.description = Some(value(a)?),
            "--abort-on-unwrap" => b.opts.abort_on_unwrap = true,
            "--pack-id" => b.opts.pack_id = Some(value(a)?),
            "--minecraft" => b.opts.minecraft = Some(value(a)?),
            "--task-budget" => b.opts.task_budget = Some(value(a)?.parse::<i32>().ok().filter(|n| *n >= 100).ok_or("`--task-budget` needs a number of commands, at least 100")?),
            "--command-limit" => b.opts.command_limit = Some(value(a)?.parse::<i32>().ok().filter(|n| *n >= 1).ok_or("`--command-limit` needs a number from 1 to 2147483647")?),
            "--optimize" => b.opts.optimize = Some(optimize_level(&value(a)?)?),
            flag if flag.starts_with('-') => return Err(format!("unknown option `{flag}`")),
            p => {
                if path_set {
                    return Err("`slab build` takes one project path".into());
                }
                b.path = PathBuf::from(p);
                path_set = true;
            }
        }
    }
    if b.all && b.opts.minecraft.is_some() {
        return Err(ALL_AND_ONE.into());
    }
    Ok(b)
}

/// The value of `--optimize`.
fn optimize_level(text: &str) -> Result<slab::optimize::Level, String> {
    slab::optimize::Level::parse(text).map_err(|e| format!("`--optimize`: {e}"))
}

const ALL_AND_ONE: &str = "`--all` and `--minecraft` cannot be used together: one is every version, the other is one";

fn build(args: &[String]) -> ExitCode {
    let b = match parse_build_args(args) {
        Ok(b) => b,
        Err(m) => return usage_error(&m),
    };
    if b.watch { watch(&b) } else { build_once(&b) }
}

/// The files a build reads: every `.slab` file under the source root, `Slab.toml` and the
/// `includes`, with their modification times and sizes. A change in this list means "build again".
fn source_snapshot(path: &Path, includes: &[PathBuf]) -> Vec<(PathBuf, Option<std::time::SystemTime>, u64)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                // build output and tool folders are not source
                if !name.starts_with('.') && !matches!(name.as_str(), "build" | "target" | "node_modules") {
                    walk(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "slab") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    // when the entry cannot be found there is nothing to watch yet; the build says why
    if let Ok(root_file) = slab::project::find_root_file(path)
        && let Some(root) = root_file.parent()
    {
        walk(root, &mut files);
        if let Some(manifest) = root.parent().map(|p| p.join(slab::manifest::FILE)).filter(|m| m.is_file()) {
            files.push(manifest);
        }
    }
    files.extend_from_slice(includes);
    files.sort();
    files
        .into_iter()
        .map(|p| {
            let meta = std::fs::metadata(&p).ok();
            let (modified, len) = meta.map_or((None, 0), |m| (m.modified().ok(), m.len()));
            (p, modified, len)
        })
        .collect()
}

/// `slab build --watch`: build, then build again whenever a source file is saved, added or
/// removed. Mistakes are shown and watching goes on; stop it with Ctrl+C.
fn watch(b: &BuildArgs) -> ExitCode {
    let mut runs = 0;
    // the build command runs before the files are noted, so that what it writes is no change
    let after_command = BuildArgs { no_build_command: true, ..b.clone() };
    loop {
        let started = std::time::Instant::now();
        let commands = b.no_build_command || build_commands(b);
        // taken before the build, so a save during the build triggers the next one
        let includes = slab::project::included_files(&b.path);
        let snapshot = source_snapshot(&b.path, &includes);
        runs += 1;
        let status = if commands { build_once(&after_command) } else { ExitCode::FAILURE };
        if status == ExitCode::SUCCESS {
            println!("[watch {runs}] done in {} ms; `/reload` in the game to load it", started.elapsed().as_millis());
        } else {
            eprintln!("[watch {runs}] failed, fix the errors above and save again");
        }
        if runs == 1 {
            println!("watching {} source file(s); Ctrl+C stops", snapshot.len());
        }
        loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if source_snapshot(&b.path, &includes) != snapshot {
                // an editor may write several files; let it finish before building
                std::thread::sleep(std::time::Duration::from_millis(150));
                break;
            }
        }
    }
}

/// Runs the `[build]` command for each version `b` builds, when it is due. False when one failed.
fn build_commands(b: &BuildArgs) -> bool {
    let versions = if b.all { compile::targets(&b.path).map(|ts| ts.iter().map(|t| Some(t.name.to_owned())).collect()) } else { Ok(vec![b.opts.minecraft.clone()]) };
    let result = versions.and_then(|vs| vs.into_iter().try_for_each(|minecraft| compile::run_build_command(&b.path, &Options { minecraft, ..b.opts.clone() }).map(|_| ())));
    match result {
        Ok(()) => true,
        Err(e) => {
            eprint!("{}", e.render());
            false
        }
    }
}

fn build_once(b: &BuildArgs) -> ExitCode {
    if !b.all {
        return build_version(b, &b.opts, b.out.clone());
    }
    let targets = match compile::targets(&b.path) {
        Ok(t) => t,
        Err(e) => {
            eprint!("{}", e.render());
            return ExitCode::from(1);
        }
    };
    let mut status = ExitCode::SUCCESS;
    for t in targets {
        let opts = Options { minecraft: Some(t.name.to_owned()), ..b.opts.clone() };
        // one after the other in the same folder would leave only the last
        let result = build_version(b, &opts, b.out.as_ref().map(|o| o.join(t.name)));
        if result != ExitCode::SUCCESS {
            eprintln!("error: not built for Minecraft {t}\n");
            status = result;
        }
    }
    status
}

/// Builds the pack for one version, into `out` or the project's build folder.
fn build_version(b: &BuildArgs, opts: &Options, out: Option<PathBuf>) -> ExitCode {
    let compiled = match compile::build(&b.path, opts, b.no_build_command) {
        Ok(c) => c,
        Err(e) => {
            eprint!("{}", e.render());
            return ExitCode::from(1);
        }
    };
    print_warnings(&compiled.sources, &compiled.warnings);

    let out = out.unwrap_or_else(|| compiled.build_dir.join(&compiled.namespace));
    if let Err(e) = compiled.pack.write_dir(&out, true) {
        eprintln!("error: {e}");
        return ExitCode::from(1);
    }
    let functions = compiled.pack.functions().count();
    let included: Vec<String> = compiled.pack.included().iter().map(|p| format!(" + {} from {}", plural(p.len(), "file"), p.name)).collect();
    println!("built `{}` for Minecraft {}: {}{} -> {}", compiled.namespace, compiled.target, plural(functions, "function"), included.concat(), out.display());
    if b.zip {
        let zip = PathBuf::from(format!("{}.zip", out.display()));
        if let Err(e) = compiled.pack.write_zip(&zip) {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
        println!("zipped: {}", zip.display());
    }
    ExitCode::SUCCESS
}

fn test(args: &[String]) -> ExitCode {
    let mut opts = slab::testrun::Options { path: PathBuf::from("."), ..Default::default() };
    let mut it = args.iter();
    let mut path_given = false;
    let mut all = false;
    while let Some(a) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or_else(|| format!("`{a}` needs {what}"));
        let result: Result<(), String> = match a.as_str() {
            "--accept-eula" => {
                opts.accept_eula = true;
                Ok(())
            }
            "--all" => {
                all = true;
                Ok(())
            }
            "--minecraft" => value("a version").map(|v| opts.minecraft = Some(v)),
            "--list" => {
                opts.list = true;
                Ok(())
            }
            "-v" | "--verbose" => {
                opts.verbose = true;
                Ok(())
            }
            "--strict-commands" => {
                opts.strict_commands = true;
                Ok(())
            }
            "--realtime" => {
                opts.realtime = true;
                Ok(())
            }
            "--no-build-command" => {
                opts.no_build_command = true;
                Ok(())
            }
            "--hold" => {
                opts.hold = true;
                Ok(())
            }
            "--serve" => {
                opts.serve = true;
                Ok(())
            }
            "--seed" => value("a number").and_then(|v| v.parse::<i64>().map_err(|_| format!("`--seed` needs a whole number, not `{v}`"))).map(|v| opts.seed = Some(v)),
            "--memory" => value("gigabytes").and_then(|v| v.parse::<u32>().ok().filter(|n| (1..=64).contains(n)).ok_or_else(|| format!("`--memory` needs gigabytes from 1 to 64, not `{v}`"))).map(|v| opts.memory = Some(v)),
            "--port" => value("a port number").and_then(|v| v.parse::<u16>().ok().filter(|p| *p >= 1024).ok_or_else(|| format!("`--port` needs a port from 1024 to 65535, not `{v}`"))).map(|v| opts.port = Some(v)),
            "--filter" => value("some text").map(|v| opts.filter = Some(v)),
            "--optimize" => value("a level").and_then(|v| optimize_level(&v)).map(|v| opts.optimize = Some(v)),
            "--java" => value("a path").map(|v| opts.java = Some(PathBuf::from(v))),
            "--jar" => value("a path").map(|v| opts.jar = Some(PathBuf::from(v))),
            "--timeout" => value("a number of seconds").and_then(|v| v.parse::<u64>().ok().filter(|n| *n >= 1).ok_or_else(|| format!("`--timeout` needs a whole number of seconds, not `{v}`"))).map(|v| opts.timeout = Some(v)),
            flag if flag.starts_with('-') => Err(format!("unknown option `{flag}` for `slab test`")),
            path if !path_given => {
                opts.path = PathBuf::from(path);
                path_given = true;
                Ok(())
            }
            _ => Err("`slab test` takes at most one path".to_owned()),
        };
        if let Err(msg) = result {
            return usage_error(&msg);
        }
    }
    if all {
        return test_all(opts);
    }
    match slab::testrun::run(&opts) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            eprintln!("error: {}", message.trim_start_matches("error: "));
            ExitCode::from(1)
        }
    }
}

/// `slab test --all`: the tests on a server of every version the project lists.
fn test_all(mut opts: slab::testrun::Options) -> ExitCode {
    if opts.minecraft.is_some() {
        return usage_error(ALL_AND_ONE);
    }
    if opts.hold || opts.serve {
        return usage_error("`--hold` and `--serve` keep one server: choose its version with `--minecraft` instead of `--all`");
    }
    if opts.jar.is_some() || std::env::var_os("SLAB_SERVER_JAR").is_some() {
        return usage_error("a server jar (`--jar`, SLAB_SERVER_JAR) is one version: leave it out with `--all`, or choose the version with `--minecraft`");
    }
    let targets = match compile::targets(&opts.path) {
        Ok(t) => t,
        Err(e) => {
            eprint!("{}", e.render());
            return ExitCode::from(1);
        }
    };
    let mut results = Vec::new();
    for t in targets {
        opts.minecraft = Some(t.name.to_owned());
        let ok = slab::testrun::run(&opts).unwrap_or_else(|message| {
            eprintln!("error: {}", message.trim_start_matches("error: "));
            false
        });
        println!();
        results.push((t, ok));
    }
    for (t, ok) in &results {
        println!("Minecraft {t}: {}", if *ok { "ok" } else { "FAILED" });
    }
    if results.iter().all(|r| r.1) { ExitCode::SUCCESS } else { ExitCode::from(1) }
}

/// `slab bench [PATH] [FILTER] [options]`: measures the scenarios on a real server.
fn bench(args: &[String]) -> ExitCode {
    let mut opts = slab::testrun::bench::Options { path: PathBuf::from("."), ..Default::default() };
    let (mut positional, mut all) = (0, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or_else(|| format!("`{a}` needs {what}"));
        let count = |v: String, least: usize| v.parse::<usize>().ok().filter(|n| *n >= least).ok_or_else(|| format!("`{a}` needs a whole number of at least {least}, not `{v}`"));
        let result: Result<(), String> = match a.as_str() {
            "--accept-eula" => {
                opts.accept_eula = true;
                Ok(())
            }
            "--all" => {
                all = true;
                Ok(())
            }
            "--list" => {
                opts.list = true;
                Ok(())
            }
            "--no-build-command" => {
                opts.no_build_command = true;
                Ok(())
            }
            "-v" | "--verbose" => {
                opts.verbose = true;
                Ok(())
            }
            "--optimize" => value("a level").and_then(|v| optimize_level(&v)).map(|v| opts.optimize = Some(v)),
            "--minecraft" => value("a version").map(|v| opts.minecraft = Some(v)),
            "--runs" => value("a number").and_then(|v| count(v, 1)).map(|n| opts.runs = Some(n)),
            "--warmup" => value("a number").and_then(|v| count(v, 1)).map(|n| opts.warmup = Some(n)),
            "--filter" => value("some text").map(|v| opts.filter = Some(v)),
            "--seed" => value("a number").and_then(|v| v.parse::<i64>().map_err(|_| format!("`--seed` needs a whole number, not `{v}`"))).map(|v| opts.seed = Some(v)),
            "--memory" => value("gigabytes").and_then(|v| v.parse::<u32>().ok().filter(|n| (1..=64).contains(n)).ok_or_else(|| format!("`--memory` needs gigabytes from 1 to 64, not `{v}`"))).map(|v| opts.memory = Some(v)),
            "--java" => value("a path").map(|v| opts.java = Some(PathBuf::from(v))),
            "--jar" => value("a path").map(|v| opts.jar = Some(PathBuf::from(v))),
            "--timeout" => value("a number of seconds").and_then(|v| v.parse::<u64>().ok().filter(|n| *n >= 1).ok_or_else(|| format!("`--timeout` needs a whole number of seconds, not `{v}`"))).map(|v| opts.timeout = Some(v)),
            flag if flag.starts_with('-') => Err(format!("unknown option `{flag}` for `slab bench`")),
            word => {
                positional += 1;
                match positional {
                    1 => opts.path = PathBuf::from(word),
                    2 => opts.filter = Some(word.to_owned()),
                    _ => return usage_error("`slab bench` takes a path and a filter"),
                }
                Ok(())
            }
        };
        if let Err(msg) = result {
            return usage_error(&msg);
        }
    }
    if all && opts.minecraft.is_some() {
        return usage_error(ALL_AND_ONE);
    }
    let run = |opts: &slab::testrun::bench::Options| {
        slab::testrun::bench::run(opts).unwrap_or_else(|message| {
            eprintln!("error: {}", message.trim_start_matches("error: "));
            if positional == 1 && !opts.path.exists() {
                eprintln!("(to measure only some scenarios of the project here: `slab bench . {}`)", opts.path.display());
            }
            false
        })
    };
    if !all {
        return if run(&opts) { ExitCode::SUCCESS } else { ExitCode::from(1) };
    }
    if opts.jar.is_some() || std::env::var_os("SLAB_SERVER_JAR").is_some() {
        return usage_error("a server jar (`--jar`, SLAB_SERVER_JAR) is one version: leave it out with `--all`, or choose the version with `--minecraft`");
    }
    let targets = match compile::targets(&opts.path) {
        Ok(t) => t,
        Err(e) => {
            eprint!("{}", e.render());
            return ExitCode::from(1);
        }
    };
    let mut results = Vec::new();
    for t in targets {
        opts.minecraft = Some(t.name.to_owned());
        let ok = run(&opts);
        println!();
        results.push((t, ok));
    }
    for (t, ok) in &results {
        println!("Minecraft {t}: {}", if *ok { "ok" } else { "FAILED" });
    }
    if results.iter().all(|r| r.1) { ExitCode::SUCCESS } else { ExitCode::from(1) }
}

/// The `.slab` files under `path`: the file itself, or every file in the directory (a project's
/// `src/`, when it has a `Slab.toml`), without descending into hidden folders, `build` or `target`.
fn slab_files(path: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if path.is_file() {
        out.push(path.to_path_buf());
        return Ok(());
    }
    let dir = if path.join(slab::manifest::FILE).is_file() { path.join(slab::manifest::SOURCE_DIR) } else { path.to_path_buf() };
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for entry in entries {
        let name = entry.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if entry.is_dir() {
            if !name.starts_with('.') && name != "build" && name != "target" {
                slab_files(&entry, out)?;
            }
        } else if entry.extension().is_some_and(|e| e == "slab") {
            out.push(entry);
        }
    }
    Ok(())
}

fn fmt(args: &[String]) -> ExitCode {
    let (mut check, mut stdin, mut paths) = (false, false, Vec::new());
    for a in args {
        match a.as_str() {
            "--check" => check = true,
            "--stdin" => stdin = true,
            flag if flag.starts_with('-') => return usage_error(&format!("unknown option `{flag}` for `slab fmt`")),
            path => paths.push(PathBuf::from(path)),
        }
    }
    if stdin {
        if !paths.is_empty() || check {
            return usage_error("`slab fmt --stdin` reads standard input and takes no paths or --check");
        }
        let mut text = String::new();
        if let Err(e) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut text) {
            eprintln!("error: cannot read standard input: {e}");
            return ExitCode::from(1);
        }
        return match slab::fmt::format(&text) {
            Ok(formatted) => {
                let _ = write!(std::io::stdout(), "{formatted}");
                ExitCode::SUCCESS
            }
            Err(d) => {
                eprint!("{}", SourceFile::new("<stdin>", text).render(&d));
                ExitCode::from(1)
            }
        };
    }
    if paths.is_empty() {
        paths.push(PathBuf::from("."));
    }
    let mut files = Vec::new();
    for path in &paths {
        if let Err(e) = slab_files(path, &mut files) {
            eprintln!("error: cannot read {}: {e}", path.display());
            return ExitCode::from(1);
        }
    }
    if files.is_empty() {
        eprintln!("error: no .slab files found");
        return ExitCode::from(1);
    }
    let (mut changed, mut failed) = (0, 0);
    for file in &files {
        let text = match std::fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: cannot read {}: {e}", file.display());
                failed += 1;
                continue;
            }
        };
        match slab::fmt::format(&text) {
            Ok(formatted) if formatted == text => {}
            Ok(formatted) => {
                changed += 1;
                if check {
                    println!("would reformat {}", file.display());
                } else if let Err(e) = std::fs::write(file, formatted) {
                    eprintln!("error: cannot write {}: {e}", file.display());
                    failed += 1;
                } else {
                    println!("formatted {}", file.display());
                }
            }
            Err(d) => {
                eprint!("{}", SourceFile::new(file.display().to_string(), text).render(&d));
                failed += 1;
            }
        }
    }
    let unchanged = files.len() - changed - failed;
    let verb = if check { "would change" } else { "formatted" };
    println!("{verb} {}, {unchanged} already formatted{}", plural(changed, "file"), if failed > 0 { format!(", {} with errors", plural(failed, "file")) } else { String::new() });
    if failed > 0 || (check && changed > 0) { ExitCode::from(1) } else { ExitCode::SUCCESS }
}

fn parse_file(path: &str) -> ExitCode {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: cannot read {path}: {e}");
            return ExitCode::from(1);
        }
    };
    let file = SourceFile::new(path, text);
    match parse(&file.text) {
        Ok(program) => {
            // ignore a closed pipe (`slab parse x.slab | head`)
            let _ = writeln!(std::io::stdout(), "{program:#?}");
            ExitCode::SUCCESS
        }
        Err(d) => {
            eprint!("{}", file.render(&d));
            ExitCode::from(1)
        }
    }
}

const HELLO: &str = "import std::print;

#[load]
fn hello() {
    print(\"hello from NAME\");
}
";

fn write_new(dir: &Path, name: &str) -> Result<(), String> {
    let write = |path: PathBuf, text: String| std::fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()));
    std::fs::create_dir_all(dir.join(slab::manifest::SOURCE_DIR)).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    write(dir.join(slab::manifest::FILE), slab::manifest::template(name))?;
    let main = dir.join(slab::manifest::SOURCE_DIR).join(slab::project::ROOT_FILE);
    if !main.exists() {
        write(main, HELLO.replace("NAME", name))?;
    }
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        write(ignore, "/build\n".to_owned())?;
    }
    Ok(())
}

fn new_project(dir: &Path) -> ExitCode {
    let Some(name) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) else { return usage_error("give the project a name: `slab new my_pack`") };
    if dir.exists() {
        eprintln!("error: {} already exists (use `slab init` inside it to make it a project)", dir.display());
        return ExitCode::from(1);
    }
    match write_new(dir, &name) {
        Ok(()) => {
            println!("created project `{name}` in {}\nbuild it with: cd {} && slab build", dir.display(), dir.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

/// Whether the directory (or something below it) holds a `.slab` file.
fn has_slab_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let p = e.path();
        if p.is_dir() { has_slab_files(&p) } else { p.extension().is_some_and(|x| x == "slab") }
    })
}

fn init_project(dir: &Path) -> ExitCode {
    if dir.join(slab::manifest::FILE).exists() {
        eprintln!("error: {} already has a {}", dir.display(), slab::manifest::FILE);
        return ExitCode::from(1);
    }
    let canonical = slab::project::resolve(dir);
    let name = canonical.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "slab".to_owned());
    // an existing flat project: its .slab files and the folders of modules move into src/
    let src = dir.join(slab::manifest::SOURCE_DIR);
    let mut moved = Vec::new();
    if dir.join(slab::project::ROOT_FILE).is_file() {
        if let Err(e) = std::fs::create_dir_all(&src) {
            eprintln!("error: cannot create {}: {e}", src.display());
            return ExitCode::from(1);
        }
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = entry.path();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let is_module = if p.is_dir() { !matches!(file_name.as_str(), "src" | "build" | "target") && !file_name.starts_with('.') && has_slab_files(&p) } else { p.extension().is_some_and(|x| x == "slab") };
            if is_module {
                if let Err(e) = std::fs::rename(&p, src.join(&file_name)) {
                    eprintln!("error: cannot move {}: {e}", p.display());
                    return ExitCode::from(1);
                }
                moved.push(file_name);
            }
        }
    }
    match write_new(dir, &name) {
        Ok(()) => {
            println!("created {} for `{name}`", slab::manifest::FILE);
            if !moved.is_empty() {
                moved.sort();
                println!("moved into {}/: {}", slab::manifest::SOURCE_DIR, moved.join(", "));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}
