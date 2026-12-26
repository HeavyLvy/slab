//! `slab test`: runs the `#[test]` functions of a project on a real Minecraft server.
//!
//! The compiler can check a program, but not what the game does with it: an entity that never
//! spawns, a command that fails, an error that only reaches the server log. So the tests run in
//! the game. The project is built with its tests, a throw-away flat world is created in
//! `build/test-server/`, the real server starts, and each test is started in turn after the world
//! and the pack's state have been reset. A test passes when it ends, none of its assertions
//! failed, and the server logged no error while it ran.
//!
//! The test functions are tasks (see `docs/lang/tasks.md`), so they can `wait` for ticks. They
//! report through the log: `[slab-test] FAIL <message>` for a failed assertion and
//! `[slab-test] end <name>` when they are done.
//!
//! Runs are meant to be repeatable. The world has a fixed seed, noon and clear weather, every
//! random sequence starts over before each test, and the game is frozen and moved forward with
//! `tick sprint` while a test waits, so the ticks a test sees do not depend on how fast the
//! computer is. (Randomness inside the game's own mob behaviour is not controlled.) `--hold` and
//! `--serve` keep the server for you, with a console, to look at a failure yourself.
//!
//! `slab bench` (`bench.rs`) runs the `#[scenario]` functions on the same kind of server and
//! measures them. Both start it with [`Session::start`] and run a case with [`Session::run`], which
//! gives what the game reported about that one run ([`Run`]).

pub mod bench;
mod commands;
mod fetch;
mod server;

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use crate::compile::{self, CompileError, Options as BuildOptions, TestCase};
use crate::datapack::{ResourceLocation, WriteFor, write_for};
use crate::manifest;
use server::Server;

#[derive(Default)]
pub struct Options {
    pub path: PathBuf,
    /// The game version (`--minecraft`; default: the newest one the project lists).
    pub minecraft: Option<String>,
    /// Only the tests whose name contains this.
    pub filter: Option<String>,
    /// Print the tests without running them.
    pub list: bool,
    /// The user agrees to the Minecraft EULA (`--accept-eula`, `SLAB_ACCEPT_EULA=1`, `[test] accept-eula`).
    pub accept_eula: bool,
    pub java: Option<PathBuf>,
    pub jar: Option<PathBuf>,
    /// Seconds one test may take (`--timeout`, `[test] timeout`; default 60).
    pub timeout: Option<u64>,
    /// Show the server's log lines of every test.
    pub verbose: bool,
    /// The world seed (`--seed`, `[test] seed`; default 0).
    pub seed: Option<i64>,
    /// `--memory`: gigabytes for the server (else `[test] memory`, else 1).
    pub memory: Option<u32>,
    /// Every test is strict about failed commands (`--strict-commands`).
    pub strict_commands: bool,
    /// Let game time pass by itself instead of stepping it (`--realtime`).
    pub realtime: bool,
    /// After the tests, keep the server running for you (`--hold`).
    pub hold: bool,
    /// Start the server with the pack and no tests, for you (`--serve`).
    pub serve: bool,
    /// The port of the server (`--port`; with `--hold`/`--serve` the default is 25565 when free).
    pub port: Option<u16>,
    /// The optimization level of the pack (`--optimize`; default: `Slab.toml`, else normal).
    pub optimize: Option<crate::optimize::Level>,
    /// Do not run the `[build]` command (`--no-build-command`).
    pub no_build_command: bool,
}

/// What one run of a test or a scenario gave.
pub struct Run {
    /// Failed assertions, as the test wrote them.
    pub failures: Vec<String>,
    /// Errors the server logged (with their stack traces).
    pub problems: Vec<String>,
    pub finished: bool,
    pub log: Vec<String>,
    /// Wall-clock time of the whole run, the reset before it included.
    pub took: Duration,
    /// Wall-clock time from the command that starts the case to the end of the last sprint, as
    /// this program saw it (the console and the log add up to 150 ms to each sprint).
    pub wall: Duration,
    /// For a scenario: the ticks from its first to its last, both counted, as it said at its end.
    pub ticks: Option<u32>,
    /// What the game reported about each `tick sprint` of the run, in order.
    pub sprints: Vec<Sprint>,
}

impl Run {
    pub fn passed(&self) -> bool {
        self.finished && self.failures.is_empty() && self.problems.is_empty()
    }
}

/// One `tick sprint`: how many ticks it ran, and how long the game says they took.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprint {
    pub ticks: u32,
    /// Milliseconds the ticks took together, measured by the server around each tick.
    pub ms: f64,
    /// How far `ms` can be off because the game rounds what it reports (half the possible range).
    pub error_ms: f64,
}

/// How a run moves the game's time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// `slab test`: the test is called from the console, and time moves 10 ticks at a time until it
    /// ends (or by itself with `--realtime`).
    Test,
    /// `slab bench`: the case starts in the first tick of one `tick sprint` of `ticks` ticks, so the
    /// game measures every one of its ticks. When it is not over by then, more sprints follow, but
    /// the first tick of each further sprint is not measured.
    Measure { ticks: u32 },
}

const FAIL_MARK: &str = "[slab-test] FAIL ";
const END_MARK: &str = "[slab-test] end ";
/// How `slab bench` begins what it has to say about a run that it cannot measure.
const BENCH_NOTE: &str = "slab bench: ";
/// What the server says when a `tick sprint` is over.
const SPRINT_DONE: &str = "Sprint completed";

/// What a log line says, without the time and thread (`[12:00:00] [Server thread/INFO]: text`).
fn message(line: &str) -> &str {
    let text = match line.find("]: ") {
        Some(i) if line.starts_with('[') => &line[i + 3..],
        _ => line,
    };
    // what a command reports to the console comes as `System chat: <text>`
    text.strip_prefix("System chat: ").unwrap_or(text)
}

/// Whether a log line is the game complaining: an error, or one of the messages it uses for
/// commands and data it could not run or read.
fn is_problem(line: &str) -> bool {
    if !line.starts_with('[') {
        return false;
    }
    let text = message(line);
    line.contains("/ERROR]")
        // `Failed to instantiate function ns:f: While instantiating macro ... caused error: ..`: a
        // command built at run time (a macro) that the game rejected, or a missing macro argument
        || text.starts_with("Failed to")
        || text.starts_with("Couldn't")
        || text.contains("Exception")
        || text.contains("Whilst parsing")
        || text.contains("Command execution stopped")
        || text.contains("Unknown or incomplete command")
}

/// The log of one test, sorted.
#[derive(Debug, Default, PartialEq)]
struct Analysis {
    /// Failed assertions.
    failures: Vec<String>,
    /// Server problems, each with the indented lines of its stack trace.
    problems: Vec<String>,
    finished: bool,
    /// A scenario's end says how many ticks it took: `[slab-test] end <fn> after 12 ticks`.
    ticks: Option<u32>,
}

/// Sorts the log of one test into failed assertions and server problems.
fn analyse(lines: &[String], name: &str) -> Analysis {
    let mut a = Analysis::default();
    let (failures, problems) = (&mut a.failures, &mut a.problems);
    let end = format!("{END_MARK}{name}");
    let mut in_problem = false;
    for line in lines {
        let text = message(line);
        if let Some(rest) = text.split(FAIL_MARK).nth(1).filter(|_| text.contains(FAIL_MARK)) {
            failures.push(rest.trim().to_owned());
            in_problem = false;
        } else if let Some(i) = text.find(&end) {
            a.finished = true;
            // ` after 12 ticks`
            let rest = &text[i + end.len()..];
            a.ticks = rest.strip_prefix(" after ").and_then(|r| r.strip_suffix(" ticks")).and_then(|n| n.trim().parse().ok());
            in_problem = false;
        } else if is_problem(line) {
            problems.push(text.to_owned());
            in_problem = true;
        } else if in_problem && !line.starts_with('[') {
            // a stack trace: keep the first few lines
            if problems.last().is_some_and(|p| p.lines().count() < 6) {
                let last = problems.len() - 1;
                problems[last].push('\n');
                problems[last].push_str(line.trim_end());
            }
        } else {
            in_problem = false;
        }
    }
    a
}

/// The time of a sprint from the server's report, `Sprint completed with 5234 ticks per second, or
/// 0.19 ms per tick`. The game rounds both numbers: the ticks per second down to a whole number, the
/// milliseconds per tick to two decimals. Each says the time lies in some range, so the answer is
/// the middle of the part both ranges share.
fn sprint_time(line: &str, ticks: u32) -> Option<Sprint> {
    let rest = message(line).strip_prefix("Sprint completed with ")?;
    let (per_second, rest) = rest.split_once(" ticks per second, or ")?;
    let per_tick = rest.strip_suffix(" ms per tick")?;
    let (per_second, per_tick): (f64, f64) = (per_second.trim().parse().ok()?, per_tick.trim().parse().ok()?);
    let n = f64::from(ticks.max(1));
    let (mut lo, mut hi) = (((per_tick - 0.005) * n).max(0.0), (per_tick + 0.005) * n);
    if per_second >= 1.0 {
        // ticks per second = floor(1000 * ticks / ms)
        let (a, b) = (1000.0 * n / (per_second + 1.0), 1000.0 * n / per_second);
        if a <= hi && b >= lo {
            (lo, hi) = (lo.max(a), hi.min(b));
        } else if b - a < hi - lo {
            (lo, hi) = (a, b);
        }
    }
    Some(Sprint { ticks, ms: (lo + hi) / 2.0, error_ms: (hi - lo) / 2.0 })
}

/// Builds the project's tests and runs them. `Ok(true)` when every test passed.
pub fn run(opts: &Options) -> Result<bool, String> {
    let build = BuildOptions { tests: true, minecraft: opts.minecraft.clone(), strict_commands: opts.strict_commands.then_some(true), optimize: opts.optimize, ..BuildOptions::default() };
    let compiled = compile::build(&opts.path, &build, opts.no_build_command).map_err(|e| render_error(&e))?;
    for w in &compiled.warnings {
        eprintln!("{}", compiled.sources.render(w));
    }
    let manifest = load_manifest(&compiled)?;
    // a build for tests has no scenarios, and `slab test` never runs one anyway: `slab bench` does
    let all: Vec<&TestCase> = compiled.tests.iter().filter(|t| !t.scenario && opts.filter.as_ref().is_none_or(|f| t.name.contains(f.as_str()))).collect();
    let tests: Vec<&TestCase> = if opts.serve { Vec::new() } else { all.clone() };
    if opts.list {
        for t in &all {
            println!("{}  ({})", t.name, short(&compiled.project_dir, &t.at));
        }
        return Ok(true);
    }
    let holding = opts.hold || opts.serve;
    if tests.is_empty() && !holding {
        println!("no tests found{}", if opts.filter.is_some() { " matching the filter" } else { " (mark a function with #[test])" });
        return Ok(true);
    }

    let timeout = Duration::from_secs(opts.timeout.or_else(|| manifest.as_ref().and_then(|m| m.test_timeout).map(|t| t as u64)).unwrap_or(60));
    let settings = ServerOptions { java: opts.java.clone(), jar: opts.jar.clone(), accept_eula: opts.accept_eula, seed: opts.seed, memory: opts.memory, port: opts.port, for_player: holding, stepped: !opts.realtime, folder: "test-server" };
    let mode = if opts.realtime { "real time" } else { "stepped time" };
    let mut session = Session::start(&compiled, manifest.as_ref(), &settings, |dir, seed| {
        println!(
            "running {} test{} of `{}` on Minecraft {} (seed {seed}, {mode}; server log: {})",
            tests.len(),
            if tests.len() == 1 { "" } else { "s" },
            compiled.namespace,
            compiled.target.server,
            dir.join("logs").join("latest.log").display()
        );
    })?;

    let mut failed = Vec::new();
    for t in &tests {
        let outcome = session.run(t, Pace::Test, timeout);
        report(t, &short(&compiled.project_dir, &t.at), &outcome, opts.verbose);
        if !outcome.passed() {
            failed.push(t.name.clone());
        }
        if !session.alive() {
            return Err("the server stopped while the tests were running; see its log".to_owned());
        }
    }

    if !tests.is_empty() {
        let passed = tests.len() - failed.len();
        if failed.is_empty() {
            println!("\ntest result: ok. {passed} passed");
        } else {
            println!("\nfailures:\n    {}\n\ntest result: FAILED. {passed} passed; {} failed", failed.join("\n    "), failed.len());
            let first = &failed[0];
            println!("\nto look at it yourself: slab test --filter {first} --hold{}{}   (same seed: --seed {})", if opts.realtime { " --realtime" } else { "" }, opts.minecraft.as_ref().map(|v| format!(" --minecraft {v}")).unwrap_or_default(), session.seed);
        }
    }
    if holding {
        interact(&mut session.server, &all, &session.reset, session.port, session.stepped);
    }
    session.stop();
    Ok(failed.is_empty())
}

/// The project's `Slab.toml`, when it has one.
fn load_manifest(compiled: &compile::Compiled) -> Result<Option<manifest::Manifest>, String> {
    compiled.project_dir.join(manifest::FILE).is_file().then(|| manifest::load(&compiled.project_dir)).transpose()
}

/// How `slab test` and `slab bench` want their server.
pub struct ServerOptions {
    pub java: Option<PathBuf>,
    pub jar: Option<PathBuf>,
    /// `--accept-eula`; `[test] accept-eula` in `Slab.toml` and `SLAB_ACCEPT_EULA=1` count too.
    pub accept_eula: bool,
    /// `--seed`; else `[test] seed`, else 0.
    pub seed: Option<i64>,
    /// `--memory`, in gigabytes; else `[test] memory`, else 1.
    pub memory: Option<u32>,
    /// `--port`; else a free one (25565 when someone is going to connect and it is free).
    pub port: Option<u16>,
    /// Someone is going to join the server (`--hold`, `--serve`).
    pub for_player: bool,
    /// Time stands still unless a run moves it (the default; `--realtime` lets it run).
    pub stepped: bool,
    /// The server's folder inside the build folder: `test-server`, `bench-server`.
    pub folder: &'static str,
}

/// A real server running the built pack, ready for runs: a flat world, the chunks around the
/// origin loaded, and (stepped) time frozen. `slab test` and `slab bench` run their cases on it with
/// [`Session::run`].
pub struct Session {
    server: Server,
    /// `<ns>:_test_reset`, which puts the pack back to how it is after loading.
    reset: ResourceLocation,
    stepped: bool,
    pub port: u16,
    pub seed: i64,
    /// The server's folder; `logs/latest.log` in it has everything the game said.
    pub dir: PathBuf,
    // the console commands are written in the server's own dialect
    _dialect: WriteFor,
}

impl Session {
    /// Prepares a fresh server folder with the pack and starts the server. `announce` is called
    /// with the folder and the seed just before the (slow) start.
    pub fn start(compiled: &compile::Compiled, manifest: Option<&manifest::Manifest>, o: &ServerOptions, announce: impl FnOnce(&Path, i64)) -> Result<Session, String> {
        let accepted = o.accept_eula || manifest.and_then(|m| m.accept_eula).unwrap_or(false) || std::env::var_os("SLAB_ACCEPT_EULA").is_some_and(|v| v != "0" && !v.is_empty());
        let seed = o.seed.or_else(|| manifest.and_then(|m| m.test_seed)).unwrap_or(0);
        // checked first: it is the more basic requirement, and needs no Java
        let jar = fetch::server_jar(compiled.target.server, o.jar.as_deref(), accepted)?;
        // a jar in our cache was downloaded after the EULA was accepted
        let from_cache = jar.starts_with(fetch::cache_root());
        if !accepted && !from_cache {
            return Err(format!("running a Minecraft server means accepting the Minecraft EULA ({}): pass `--accept-eula` to agree", fetch::EULA_URL));
        }
        // the server runs in its own folder, so the jar's path must not depend on where we are
        let jar = crate::project::resolve(&jar);
        let java = fetch::find_java(o.java.as_deref(), compiled.target)?;
        let dialect = write_for(compiled.target);
        let reset = ResourceLocation::new(&compiled.namespace, "_test_reset").map_err(|e| e.to_string())?;

        let port = pick_port(o.port, o.for_player)?;
        let dir = compiled.build_dir.join(o.folder);
        prepare_server_dir(&dir, compiled, accepted || from_cache, seed, port, o.for_player)?;
        announce(&dir, seed);

        let memory = o.memory.or_else(|| manifest.and_then(|m| m.test_memory)).unwrap_or(1);
        let mut server = Server::start(&java, &jar, &dir, memory)?;
        let (startup, up) = server.read_until(Duration::from_secs(180), |l| message(l).starts_with("Done ("));
        if !up {
            return Err(format!("the server did not start:\n{}", startup.iter().rev().take(15).rev().cloned().collect::<Vec<_>>().join("\n")));
        }
        let broken: Vec<&String> = startup.iter().filter(|l| is_problem(l)).collect();
        if !broken.is_empty() {
            server.stop();
            let list: Vec<String> = broken.iter().map(|l| format!("  {}", message(l))).collect();
            return Err(format!("the server logged errors while loading the pack (so no test was run):\n{}", list.join("\n")));
        }

        for c in commands::setup() {
            server.send(&c);
        }
        // forced chunks load a little after the command (and not while time stands still): wait until
        // the middle of the arena is there
        let ready = Instant::now() + Duration::from_secs(60);
        loop {
            server.send(&commands::ready_probe("[slab-test-ready]"));
            let (_, found) = server.read_until(Duration::from_secs(2), |l| l.contains("[slab-test-ready]"));
            if found {
                break;
            }
            if Instant::now() > ready || !server.alive() {
                server.stop();
                return Err("the chunks around the origin did not load".to_owned());
            }
        }
        server.sync(Duration::from_secs(10));
        if o.stepped {
            server.send(&commands::freeze());
            server.sync(Duration::from_secs(10));
        }
        Ok(Session { server, reset, stepped: o.stepped, port, seed, dir, _dialect: dialect })
    }

    pub fn alive(&mut self) -> bool {
        self.server.alive()
    }

    /// Stops the server.
    pub fn stop(mut self) {
        self.server.stop();
    }
}

/// A free port for the server; the usual 25565 when someone is going to connect.
fn pick_port(wanted: Option<u16>, holding: bool) -> Result<u16, String> {
    let free = |p: u16| std::net::TcpListener::bind(("127.0.0.1", p)).is_ok();
    if let Some(p) = wanted {
        return if free(p) { Ok(p) } else { Err(format!("port {p} is already in use")) };
    }
    if holding && free(25565) {
        return Ok(25565);
    }
    std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| format!("no free port: {e}"))
}

fn render_error(e: &CompileError) -> String {
    e.render().trim_end().to_owned()
}

/// The server's folder: a flat world with the pack in it. Everything from a previous run goes.
fn prepare_server_dir(dir: &Path, compiled: &compile::Compiled, eula: bool, seed: i64, port: u16, for_player: bool) -> Result<(), String> {
    let io = |e: std::io::Error| format!("cannot prepare {}: {e}", dir.display());
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(io)?;
    }
    std::fs::create_dir_all(dir).map_err(io)?;
    std::fs::write(dir.join("eula.txt"), format!("eula={eula}\n")).map_err(io)?;
    // bedrock, two dirt and one grass: the surface is at `commands::GROUND`
    const FLAT: &str = r#"{"biome":"minecraft:plains","features":false,"lakes":false,"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:dirt","height":2},{"block":"minecraft:grass_block","height":1}],"structure_overrides":[]}"#;
    let mut props = format!(
        "online-mode=false\nlevel-type=minecraft:flat\ngenerator-settings={FLAT}\nlevel-seed={seed}\ndifficulty=normal\ngamemode=survival\ngenerate-structures=false\n\
         view-distance=4\nsimulation-distance=4\nspawn-protection=0\nfunction-permission-level=2\nmax-tick-time=-1\nserver-ip=127.0.0.1\nserver-port={port}\n\
         spawn-monsters=false\nspawn-animals=false\nspawn-npcs=false\nsync-chunk-writes=false\nenable-jmx-monitoring=false\nmax-players=4\n\
         pause-when-empty-seconds=-1\nenable-status={for_player}\n"
    );
    if for_player {
        // someone is going to walk around in it; newer servers turn the white list on by default,
        // and it is empty
        props.push_str("gamemode=creative\nforce-gamemode=true\nallow-flight=true\nwhite-list=false\n");
    }
    std::fs::write(dir.join("server.properties"), props).map_err(io)?;
    let pack_dir = dir.join("world").join("datapacks").join(&compiled.namespace);
    std::fs::create_dir_all(&pack_dir).map_err(io)?;
    compiled.pack.write_dir(&pack_dir, false).map_err(|e| format!("cannot write the test pack: {e}"))?;
    Ok(())
}

/// The pack as it is after loading, the same sky, the same random numbers, and an empty arena.
fn reset_all(server: &mut Server, reset: &ResourceLocation) {
    server.send(&commands::call(reset));
    for c in commands::fix_world().into_iter().chain(commands::clean_arena()) {
        server.send(&c);
    }
}

/// The same start for every test: the pack as it is after loading, the same sky, the same random
/// numbers, an empty arena, and what the test asked for.
fn start_state(server: &mut Server, test: &TestCase, reset: &ResourceLocation) {
    reset_all(server, reset);
    if test.strict_commands
        && let Ok(on) = ResourceLocation::new(reset.namespace(), "_test_strict_on")
    {
        server.send(&commands::call(&on));
    }
    if let Some(n) = test.max_commands {
        server.send(&commands::command_limit(n));
    }
}

impl Session {
    /// Runs one test or scenario, from the same start as every other (see [`start_state`]), and
    /// says what happened. A run that does not end within `timeout` of game time (stepped) or of
    /// real time (`--realtime`) is stopped and did not finish.
    pub fn run(&mut self, test: &TestCase, pace: Pace, timeout: Duration) -> Run {
        let started = Instant::now();
        let server = &mut self.server;
        let mut log = Vec::new();
        // the same start every time: the pack as it is after loading, the same sky, the same
        // random numbers, an empty arena
        start_state(server, test, &self.reset);
        log.extend(server.sync(Duration::from_secs(20)));

        let end = format!("{END_MARK}{}", test.function.path());
        // a test the game cut off (too many commands in a tick) can never end: stop waiting for it
        let over = |l: &str| l.contains(&end) || message(l).contains("Command execution stopped");
        let mut sprints = Vec::new();
        let ran = Instant::now();
        let ended = if self.stepped {
            // game time only moves when we say so: a few ticks at a time, as fast as the server can
            let mut step = match pace {
                Pace::Test => {
                    server.send(&commands::call(&test.function));
                    10
                }
                // `tick sprint` runs one tick before the ticks it measures: the start runs in that
                // one, so the first tick of the case is the first measured one
                Pace::Measure { ticks } => {
                    server.send(&commands::schedule(&test.function));
                    ticks.max(1)
                }
            };
            let limit = timeout.as_secs().saturating_mul(20);
            let mut ticks = 0u64;
            loop {
                server.send(&commands::sprint(step));
                // ticks that take long are the pack's business: allow each 100 ms of real time
                let (lines, done) = server.read_until(Duration::from_secs(30) + Duration::from_millis(100) * step, |l| l.contains(SPRINT_DONE));
                if done && let Some(s) = lines.last().and_then(|l| sprint_time(l, step)) {
                    sprints.push(s);
                }
                let stop = lines.iter().any(|l| over(l));
                log.extend(lines);
                ticks += u64::from(step);
                if stop || !done || ticks >= limit {
                    break;
                }
                if let Pace::Measure { .. } = pace {
                    // longer than expected: each further sprint costs a round trip, so they grow
                    step = step.saturating_mul(2).clamp(10, 1000);
                }
                step = step.min(u32::try_from(limit - ticks).unwrap_or(u32::MAX));
            }
            log.iter().any(|l| l.contains(&end))
        } else {
            server.send(&commands::call(&test.function));
            let (lines, found) = server.read_until(timeout, over);
            let ended = found && lines.last().is_some_and(|l| l.contains(&end));
            log.extend(lines);
            ended
        };
        let wall = ran.elapsed();
        // whatever the server printed right after the end belongs to the test too
        log.extend(server.sync(Duration::from_secs(10)));

        if test.max_commands.is_some() {
            server.send(&commands::command_limit(commands::DEFAULT_COMMAND_LIMIT));
        }
        // a test that did not finish must not go on in the next one
        if let Ok(step) = ResourceLocation::new(test.function.namespace(), &format!("{}__step", test.function.path())) {
            server.send(&commands::clear_schedule(&step));
        }
        let mut a = analyse(&log, test.function.path());
        a.failures.dedup();
        Run { failures: a.failures, problems: a.problems, finished: ended, log, took: started.elapsed(), wall, ticks: a.ticks, sprints }
    }

    /// What one tick costs when the pack is loaded and reset but nothing was started, in
    /// milliseconds: the median of a few sprints of `ticks` ticks.
    pub fn empty_tick(&mut self, ticks: u32) -> Option<f64> {
        reset_all(&mut self.server, &self.reset);
        self.server.sync(Duration::from_secs(20));
        let mut each = Vec::new();
        for _ in 0..5 {
            self.server.send(&commands::sprint(ticks));
            let (lines, done) = self.server.read_until(Duration::from_secs(60), |l| l.contains(SPRINT_DONE));
            if let Some(s) = lines.last().filter(|_| done).and_then(|l| sprint_time(l, ticks)) {
                each.push(s.ms / f64::from(ticks.max(1)));
            }
        }
        each.sort_by(f64::total_cmp);
        each.get(each.len() / 2).copied()
    }

    /// Sends a console command to the server.
    fn send(&mut self, command: &str) {
        self.server.send(command);
    }
}

const HELP: &str = "\
  anything         is sent to the server console (`time query gametime`, `summon ...`)
  !tests           list the tests
  !run NAME        reset the world and run the test whose name contains NAME
  !reset           reset the world and the pack, as before every test
  !step N          let N ticks pass (the game stands still otherwise, unless started with --realtime)
  !freeze          stop time          !unfreeze   let time run
  !help            this text          !quit / stop   stop the server";

/// Keeps the server for you: its log is shown, and what you type goes to its console. Lines that
/// start with `!` are slab's own commands (`!help`).
fn interact(server: &mut Server, tests: &[&TestCase], reset: &ResourceLocation, port: u16, stepped: bool) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    if stepped {
        // somebody is looking: let time run
        server.send(&commands::unfreeze());
    }
    println!("\nThe server is running: join it from Minecraft with the address `localhost:{port}` (any name; you start in creative mode).");
    println!("Type commands here. `!help` lists slab's. `!quit` (or Ctrl-D) stops the server.");
    loop {
        while let Some(line) = server.next_line(Duration::from_millis(50)) {
            println!("{line}");
        }
        match rx.try_recv() {
            Ok(line) => {
                let line = line.trim();
                let (word, arg) = line.split_once(' ').map_or((line, ""), |(w, a)| (w, a.trim()));
                match word {
                    "" => {}
                    "!quit" | "stop" => break,
                    "!help" => println!("{HELP}"),
                    "!tests" => tests.iter().for_each(|t| println!("  {}", t.name)),
                    "!reset" => reset_all(server, reset),
                    "!run" => match tests.iter().filter(|t| t.name.contains(arg)).collect::<Vec<_>>().as_slice() {
                        [t] => {
                            start_state(server, t, reset);
                            server.send(&commands::call(&t.function));
                        }
                        [] => println!("no test matches `{arg}` (`!tests` lists them)"),
                        many => println!("`{arg}` matches {} tests; be more exact", many.len()),
                    },
                    "!step" => match arg.parse::<u32>() {
                        Ok(n) if n >= 1 => server.send(&commands::sprint(n)),
                        _ => println!("!step needs a number of ticks"),
                    },
                    "!freeze" => server.send(&commands::freeze()),
                    "!unfreeze" => server.send(&commands::unfreeze()),
                    _ => server.send(line),
                }
            }
            Err(TryRecvError::Empty) => {}
            // the input ended (Ctrl-D, or no terminal): nothing more can be asked of the server
            Err(TryRecvError::Disconnected) => break,
        }
        if !server.alive() {
            break;
        }
    }
}

/// `file:line` relative to the project folder.
fn short(project: &Path, at: &str) -> String {
    let root = project.to_string_lossy();
    at.strip_prefix(root.as_ref()).map_or_else(|| at.to_owned(), |rest| rest.trim_start_matches(['/', '\\']).to_owned())
}

fn report(test: &TestCase, at: &str, o: &Run, verbose: bool) {
    let budget = test.max_commands;
    let secs = format!("{:.1}s", o.took.as_secs_f32());
    if o.passed() {
        println!("  ok      {}  ({secs})", test.name);
    } else {
        println!("  FAILED  {}  ({secs})  at {at}", test.name);
        if !o.finished {
            println!("          did not finish: it never reached its end (a wait too long, or the server stopped it)");
        }
        for f in &o.failures {
            match (f.strip_prefix("a command failed at "), f.starts_with(BENCH_NOTE)) {
                (Some(rest), _) => println!("          command failed: {rest}"),
                (None, true) => println!("          {f}"),
                (None, false) => println!("          assertion failed: {f}"),
            }
        }
        for p in &o.problems {
            let mut lines = p.lines();
            let first = lines.next().unwrap_or("");
            println!("          server logged: {first}");
            if let (true, Some(n)) = (first.contains("Command execution stopped"), budget) {
                println!("                         (this test allows {n} commands per tick: `#[test(max_commands({n}))]`)");
            }
            for l in lines {
                println!("                         {l}");
            }
        }
    }
    if verbose || !o.passed() && o.failures.is_empty() && o.problems.is_empty() {
        for l in &o.log {
            println!("          | {l}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| (*l).to_owned()).collect()
    }

    #[test]
    fn a_log_is_sorted_into_failures_problems_and_the_end() {
        let lines = log(&[
            "[12:00:00] [Server thread/INFO]: [Server] [slab-test] FAIL ring has 3 markers: expected 4, got 3",
            "[12:00:01] [Server thread/ERROR]: Failed to run function t:step",
            "\tat net.minecraft.Foo.bar(Foo.java:1)",
            "\tat net.minecraft.Foo.baz(Foo.java:2)",
            "[12:00:01] [Server thread/INFO]: Killed Pig",
            "[12:00:02] [Server thread/INFO]: [Server] [slab-test] end ring_closes",
        ]);
        let a = analyse(&lines, "ring_closes");
        assert_eq!(a.failures, ["ring has 3 markers: expected 4, got 3"]);
        assert_eq!(a.problems.len(), 1);
        assert!(a.problems[0].starts_with("Failed to run function t:step\n\tat net.minecraft.Foo.bar"), "{:?}", a.problems);
        assert!(a.finished);
        assert_eq!(a.ticks, None);
        // another test's end does not count
        assert!(!analyse(&lines, "other").finished);
    }

    #[test]
    fn a_scenario_says_how_many_ticks_it_took() {
        let lines = log(&["[12:00:02] [Server thread/INFO]: [Not Secure] [Server] [slab-test] end count_up after 37 ticks"]);
        let a = analyse(&lines, "count_up");
        assert!(a.finished && a.failures.is_empty() && a.problems.is_empty());
        assert_eq!(a.ticks, Some(37));
    }

    #[test]
    fn the_time_of_a_sprint_is_read_from_both_numbers() {
        let at = |l: &str| format!("[22:00:36] [Server thread/INFO]: System chat: {l}");
        // 1000 ticks: 0.50 ms per tick says 495 to 505 ms, 2000 per second says 499.75 to 500
        let s = sprint_time(&at("Sprint completed with 2000 ticks per second, or 0.50 ms per tick"), 1000).unwrap();
        assert!((s.ms - 499.875).abs() < 0.001 && (s.error_ms - 0.125).abs() < 0.001, "{s:?}");
        // one heavy tick: 30.12 ms is the narrower range
        let s = sprint_time(&at("Sprint completed with 33 ticks per second, or 30.12 ms per tick"), 1).unwrap();
        assert!((s.ms - 30.12).abs() < 0.0001 && s.error_ms <= 0.0051, "{s:?}");
        // one light tick, as 1.21.1 writes it (no `System chat:`)
        let s = sprint_time("[22:00:34] [Server thread/INFO]: Sprint completed with 25264 ticks per second, or 0.04 ms per tick", 1).unwrap();
        assert!((s.ms - 0.03958).abs() < 0.0001 && s.error_ms < 0.00001, "{s:?}");
        assert_eq!(sprint_time(&at("The game is sprinting"), 10), None);
    }

    #[test]
    fn what_counts_as_a_problem() {
        for bad in ["[12:00:00] [Server thread/ERROR]: oops", "[12:00:00] [Server thread/INFO]: Failed to load function a:b", "[12:00:00] [main/WARN]: java.lang.NullPointerException", "[12:00:00] [Server thread/INFO]: Command execution stopped due to limit (executed 65536 commands)", "[12:00:00] [Server thread/INFO]: System chat: Failed to instantiate function t:f: While instantiating macro t:f: Command 'summon minecraft:nope' caused error: Can't find element", "[12:00:00] [Server thread/INFO]: System chat: Failed to instantiate function t:f: Missing argument msg to function t:f"] {
            assert!(is_problem(bad), "{bad}");
        }
        for fine in ["[12:00:00] [Server thread/INFO]: Killed Pig", "[12:00:00] [Server thread/INFO]: System chat: No entity was found", "[12:00:00] [Server thread/INFO]: System chat: Running function t:f", "[12:00:00] [Server thread/WARN]: Can't keep up! Is the server overloaded?", "[12:00:00] [Server thread/INFO]: [Server] [slab-test] FAIL x", "\tat Foo.bar(Foo.java:1)"] {
            assert!(!is_problem(fine), "{fine}");
        }
    }
}
