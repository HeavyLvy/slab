//! `slab bench`: measures the `#[scenario]` functions of a project on a real Minecraft server.
//!
//! A scenario is real use of the pack: a task like a test (it may `wait`, and its assertions
//! work), started on the same server as the tests and from the same start. How it is measured
//! (`docs/guide/bench.md` says the same for users):
//!
//! * **Time stands still and moves in sprints**, as for tests: `tick sprint N` runs N ticks back to
//!   back, as fast as the server can. So a run takes as long as the work in its ticks, and a `wait`
//!   costs what an empty tick costs instead of 50 ms.
//! * **The game measures the time.** A sprint times each of its ticks with the system's nanosecond
//!   clock and reports the total as `Sprint completed with 2000 ticks per second, or 0.50 ms per
//!   tick`. Both numbers are rounded, but each bounds the total, and together they give it to
//!   better than 0.1% ([`super::sprint_time`]).
//! * **One sprint covers one run exactly.** `tick sprint` first runs one tick that it does not
//!   measure, so the scenario is started with `schedule function <it> 1t` just before: its start
//!   runs in that tick, and its first slice in the first measured one. The sprint is as long as the
//!   scenario took before, so its last tick is the last measured one. A run that turns out shorter
//!   leaves empty ticks at the end, which are taken off at the cost of an empty tick; a run that
//!   turns out longer is run again with the longer sprint.
//! * **Ticks are exact**: the scenario notes the game time in its first and its last tick, and its
//!   end says the difference (`[slab-test] end <fn> after 12 ticks`).
//! * **Not used: wall-clock time on our side.** A frozen server reads the console once per 50 ms
//!   tick, and the report comes back through its log, so every sprint takes 100 to 150 ms more than
//!   its ticks. It is kept in the results file, for comparison.
//! * **Not measured: commands.** The game counts none. (`/debug function` traces one call, not the
//!   ticks after it, and slows it down; a profiling build is step 3 of `docs/lang/plan-optimize.md`.)
//!
//! Warm-up runs come first, because the server's Java code gets faster over the first runs (the
//! JIT compiler). The measured runs go round the scenarios, so a disturbance from outside (another
//! program using the processor) meets all of them alike. The median and the spread of the middle
//! half are reported, and saved in `build/bench/<version>/results.json` to compare with next time.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::*;
use crate::datapack::Json;
use crate::datapack::Json as Out;

/// What `slab bench` was asked.
#[derive(Default)]
pub struct Options {
    pub path: PathBuf,
    /// The game version (`--minecraft`; default: the newest one the project lists).
    pub minecraft: Option<String>,
    /// Only the scenarios whose name contains this.
    pub filter: Option<String>,
    /// Measured runs of each scenario (`--runs`).
    pub runs: Option<usize>,
    /// Runs of each scenario before those, not measured (`--warmup`; at least 1).
    pub warmup: Option<usize>,
    /// Print the scenarios without running them.
    pub list: bool,
    pub accept_eula: bool,
    pub java: Option<PathBuf>,
    pub jar: Option<PathBuf>,
    /// Seconds of game time one run may take (`--timeout`).
    pub timeout: Option<u64>,
    pub seed: Option<i64>,
    /// `--memory`: gigabytes for the server (else `[test] memory`, else 1).
    pub memory: Option<u32>,
    /// Show every run, and the server's log of a failed one.
    pub verbose: bool,
    /// The optimization level of the pack (`--optimize`; default: `Slab.toml`, else normal).
    pub optimize: Option<crate::optimize::Level>,
    /// Do not run the `[build]` command (`--no-build-command`).
    pub no_build_command: bool,
}

/// Measured runs of each scenario, unless `--runs` says otherwise. With 10 the median of the
/// slab-lua scenarios moved by less than the spread between repeated benches.
pub const DEFAULT_RUNS: usize = 10;
/// Warm-up runs of each scenario. The first runs after the server starts are slower (2 to 5 times
/// for slab-lua) until Java has compiled the game's hot code; after 5 they were steady.
pub const DEFAULT_WARMUP: usize = 5;
/// Seconds of game time one run may take: scenarios are real use and may run long.
pub const DEFAULT_TIMEOUT: u64 = 600;

/// How many runs, and how long each may take.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub warmup: usize,
    pub runs: usize,
    /// Game time one run may take.
    pub timeout: Duration,
}

/// Which kind of run [`measure`] is reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Warmup,
    Measured,
    /// It took more ticks than its sprint had, so it is run again with a longer one.
    TooLong,
}

/// The runs of one scenario.
pub struct Measured<'a> {
    pub case: &'a TestCase,
    /// The measured runs, each covered by exactly one sprint.
    pub runs: Vec<Run>,
    /// The run that failed, if one did; then nothing more was run.
    pub failed: Option<Run>,
}

/// Everything [`measure`] found.
pub struct Measurement<'a> {
    pub scenarios: Vec<Measured<'a>>,
    /// Milliseconds an empty tick took (the pack loaded, nothing started), measured after the
    /// warm-up.
    pub empty_tick_ms: Option<f64>,
}

/// Runs each scenario `plan.warmup` times to warm up (at least once, which also tells how many
/// ticks it takes) and then `plan.runs` times measured. Every run starts from the same state, as a
/// test does. `progress` hears of every run. This is the runner that `slab profile` is meant to
/// reuse.
pub fn measure<'a>(session: &mut Session, cases: &[&'a TestCase], plan: &Plan, mut progress: impl FnMut(&TestCase, Phase, &Run)) -> Measurement<'a> {
    let mut out: Vec<Measured<'a>> = cases.iter().map(|c| Measured { case: c, runs: Vec::new(), failed: None }).collect();
    // how long each sprint is: the most ticks a run of the scenario took so far (0: not known yet)
    let mut length = vec![0u32; cases.len()];
    let mut too_long = vec![0usize; cases.len()];
    for _ in 0..plan.warmup.max(1) {
        for (i, m) in out.iter_mut().enumerate().filter(|(_, m)| m.failed.is_none()) {
            let run = checked(session.run(m.case, Pace::Measure { ticks: if length[i] == 0 { 10 } else { length[i] } }, plan.timeout));
            progress(m.case, Phase::Warmup, &run);
            if !run.passed() {
                m.failed = Some(run);
                continue;
            }
            length[i] = length[i].max(run.ticks.unwrap_or(0));
        }
    }
    let empty_tick_ms = session.empty_tick(100);
    for _ in 0..plan.runs {
        for (i, m) in out.iter_mut().enumerate().filter(|(_, m)| m.failed.is_none()) {
            loop {
                let mut run = checked(session.run(m.case, Pace::Measure { ticks: length[i] }, plan.timeout));
                if !run.passed() {
                    progress(m.case, Phase::Measured, &run);
                    m.failed = Some(run);
                    break;
                }
                let ticks = run.ticks.unwrap_or(0);
                if whole(&run) {
                    progress(m.case, Phase::Measured, &run);
                    m.runs.push(run);
                    break;
                }
                progress(m.case, Phase::TooLong, &run);
                length[i] = length[i].max(ticks);
                too_long[i] += 1;
                if too_long[i] > plan.runs {
                    run.failures.push(format!("{BENCH_NOTE}it took more ticks than in any run before {} times (last {ticks}), so it cannot be measured", too_long[i]));
                    m.failed = Some(run);
                    break;
                }
            }
        }
    }
    Measurement { scenarios: out, empty_tick_ms }
}

/// A scenario's end says how many ticks it took; one that did not say is not measurable.
fn checked(mut run: Run) -> Run {
    if run.passed() && run.ticks.is_none() {
        run.failures.push(format!("{BENCH_NOTE}its end did not say how many ticks it took"));
    }
    run
}

/// Whether one sprint covered the whole run.
fn whole(run: &Run) -> bool {
    matches!((run.sprints.as_slice(), run.ticks), ([s], Some(t)) if t <= s.ticks)
}

/// The milliseconds of a run that one sprint covered: what the game measured, less the empty ticks
/// after its end.
pub fn run_ms(run: &Run, empty_tick_ms: Option<f64>) -> Option<f64> {
    let ([s], Some(ticks)) = (run.sprints.as_slice(), run.ticks) else { return None };
    let after = f64::from(s.ticks.checked_sub(ticks)?);
    Some((s.ms - after * empty_tick_ms.unwrap_or(0.0)).max(0.0))
}

/// The measured runs of a scenario, as saved and compared.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    /// When it was measured, in seconds since 1970.
    pub when: u64,
    pub warmup: usize,
    pub empty_tick_ms: Option<f64>,
    /// Each measured run, in the order they ran.
    pub runs: Vec<RunData>,
}

/// One measured run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunData {
    /// Milliseconds, as the game measured them.
    pub ms: f64,
    pub ticks: u32,
    /// Milliseconds on our clock, from the start command to the sprint's report.
    pub wall_ms: f64,
}

impl Summary {
    fn new(runs: &[Run], warmup: usize, empty_tick_ms: Option<f64>) -> Summary {
        let when = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let runs = runs.iter().filter_map(|r| Some(RunData { ms: run_ms(r, empty_tick_ms)?, ticks: r.ticks?, wall_ms: r.wall.as_secs_f64() * 1000.0 })).collect();
        Summary { when, warmup, empty_tick_ms, runs }
    }

    fn times(&self) -> Vec<f64> {
        let mut t: Vec<f64> = self.runs.iter().map(|r| r.ms).collect();
        t.sort_by(f64::total_cmp);
        t
    }

    pub fn median(&self) -> f64 {
        quantile(&self.times(), 0.5)
    }

    /// The middle half of the runs: the 25th and the 75th percentile.
    pub fn middle_half(&self) -> (f64, f64) {
        let t = self.times();
        (quantile(&t, 0.25), quantile(&t, 0.75))
    }

    /// The ticks of the runs, when all took the same; else the median.
    pub fn ticks(&self) -> u32 {
        let mut t: Vec<u32> = self.runs.iter().map(|r| r.ticks).collect();
        t.sort_unstable();
        t.get(t.len() / 2).copied().unwrap_or(0)
    }

    fn same_ticks(&self) -> bool {
        self.runs.windows(2).all(|w| w[0].ticks == w[1].ticks)
    }

    fn to_json(&self) -> Out {
        let (p25, p75) = self.middle_half();
        let runs = self.runs.iter().map(|r| Out::object([("ms", Out::Float(round(r.ms, 4))), ("ticks", Out::Int(i64::from(r.ticks))), ("wall_ms", Out::Float(round(r.wall_ms, 1)))])).collect();
        Out::object([
            ("when", Out::Int(i64::try_from(self.when).unwrap_or(0))),
            ("warmup", Out::Int(self.warmup as i64)),
            ("empty_tick_ms", self.empty_tick_ms.map_or(Out::Null, |e| Out::Float(round(e, 5)))),
            ("median_ms", Out::Float(round(self.median(), 4))),
            ("p25_ms", Out::Float(round(p25, 4))),
            ("p75_ms", Out::Float(round(p75, 4))),
            ("ticks", Out::Int(i64::from(self.ticks()))),
            ("runs", Out::Array(runs)),
        ])
    }

    fn from_json(j: &Json) -> Option<Summary> {
        let runs = j.get("runs")?.items()?.iter().map(|r| Some(RunData { ms: r.get("ms")?.num()?, ticks: r.get("ticks")?.num()? as u32, wall_ms: r.get("wall_ms").and_then(Json::num).unwrap_or(0.0) })).collect::<Option<Vec<_>>>()?;
        if runs.is_empty() {
            return None;
        }
        Some(Summary { when: j.get("when").and_then(Json::num).unwrap_or(0.0) as u64, warmup: j.get("warmup").and_then(Json::num).unwrap_or(0.0) as usize, empty_tick_ms: j.get("empty_tick_ms").and_then(Json::num), runs })
    }
}

fn round(x: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    (x * f).round() / f
}

/// The `q` quantile of sorted numbers, between the two nearest ones.
fn quantile(sorted: &[f64], q: f64) -> f64 {
    match sorted.len() {
        0 => 0.0,
        n => {
            let at = q * (n - 1) as f64;
            let (lo, hi) = (at.floor() as usize, at.ceil() as usize);
            sorted[lo] + (sorted[hi] - sorted[lo]) * (at - lo as f64)
        }
    }
}

/// How a scenario changed since its last measurement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// The middle halves of the runs overlap: the difference may be noise.
    Noise(f64),
    /// Every run of the middle half is slower than the middle half of last time.
    Slower(f64),
    Faster(f64),
}

/// A change of the median smaller than this, in percent, is never called slower or faster. Within
/// one bench the runs of slab-lua's scenarios spread by about 1%, but from one bench to the next
/// of the same code their medians moved by up to 3.9% (on a desktop with a game running), which
/// the spread alone called slower.
pub const MIN_CHANGE: f64 = 5.0;

/// The change of the median, in percent, and whether it stands out: past the spread of both
/// benches, and by at least [`MIN_CHANGE`].
pub fn change(old: &Summary, new: &Summary) -> Change {
    let pct = (new.median() / old.median() - 1.0) * 100.0;
    let ((old_lo, old_hi), (new_lo, new_hi)) = (old.middle_half(), new.middle_half());
    if pct.abs() < MIN_CHANGE {
        Change::Noise(pct)
    } else if new_lo > old_hi {
        Change::Slower(pct)
    } else if new_hi < old_lo {
        Change::Faster(pct)
    } else {
        Change::Noise(pct)
    }
}

/// The results file: per scenario the last measurement and the one before.
#[derive(Debug, Default, PartialEq)]
pub struct Results {
    pub scenarios: Vec<(String, Summary, Option<Summary>)>,
}

impl Results {
    pub fn file(project_dir: &Path, version: &str) -> PathBuf {
        project_dir.join("build").join("bench").join(version).join("results.json")
    }

    /// The file's contents; nothing when it is missing or unreadable (it is only for comparing).
    pub fn load(path: &Path) -> Results {
        let Some(j) = std::fs::read_to_string(path).ok().and_then(|t| Json::parse(&t).ok()) else { return Results::default() };
        let scenarios = j
            .get("scenarios")
            .and_then(Json::items)
            .unwrap_or_default()
            .iter()
            .filter_map(|s| Some((s.get("name")?.text()?.to_owned(), Summary::from_json(s.get("latest")?)?, s.get("previous").and_then(Summary::from_json))))
            .collect();
        Results { scenarios }
    }

    pub fn latest(&self, name: &str) -> Option<&Summary> {
        self.scenarios.iter().find(|s| s.0 == name).map(|s| &s.1)
    }

    /// Adds a new measurement: the old one becomes the previous.
    pub fn record(&mut self, name: &str, summary: Summary) {
        match self.scenarios.iter_mut().find(|s| s.0 == name) {
            Some(s) => s.2 = Some(std::mem::replace(&mut s.1, summary)),
            None => self.scenarios.push((name.to_owned(), summary, None)),
        }
    }

    pub fn to_json(&self, minecraft: &str) -> String {
        let scenarios = self
            .scenarios
            .iter()
            .map(|(name, latest, previous)| Out::object([("name", Out::str(name.as_str())), ("latest", latest.to_json()), ("previous", previous.as_ref().map_or(Out::Null, Summary::to_json))]))
            .collect();
        Out::object([("slab", Out::str(env!("CARGO_PKG_VERSION"))), ("minecraft", Out::str(minecraft)), ("scenarios", Out::Array(scenarios))]).pretty()
    }
}

/// `81.2 ms`, with about three significant digits.
fn ms(x: f64) -> String {
    match x {
        x if x >= 100.0 => format!("{x:.0} ms"),
        x if x >= 10.0 => format!("{x:.1} ms"),
        x if x >= 1.0 => format!("{x:.2} ms"),
        x => format!("{x:.3} ms"),
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Builds the project's scenarios, measures them and reports. `Ok(true)` when none failed.
pub fn run(opts: &Options) -> Result<bool, String> {
    let build = BuildOptions { scenarios: true, minecraft: opts.minecraft.clone(), optimize: opts.optimize, ..BuildOptions::default() };
    let compiled = compile::build(&opts.path, &build, opts.no_build_command).map_err(|e| render_error(&e))?;
    for w in &compiled.warnings {
        eprintln!("{}", compiled.sources.render(w));
    }
    let manifest = load_manifest(&compiled)?;
    let all: Vec<&TestCase> = compiled.tests.iter().filter(|t| t.scenario && opts.filter.as_ref().is_none_or(|f| t.name.contains(f.as_str()))).collect();
    if opts.list {
        for t in &all {
            println!("{}  ({})", t.name, short(&compiled.project_dir, &t.at));
        }
        return Ok(true);
    }
    if all.is_empty() {
        println!("no scenarios found{}", if opts.filter.is_some() { " matching the filter" } else { " (mark a function with #[scenario])" });
        return Ok(true);
    }
    let plan = Plan { warmup: opts.warmup.unwrap_or(DEFAULT_WARMUP).max(1), runs: opts.runs.unwrap_or(DEFAULT_RUNS).max(1), timeout: Duration::from_secs(opts.timeout.unwrap_or(DEFAULT_TIMEOUT)) };
    let settings = ServerOptions { java: opts.java.clone(), jar: opts.jar.clone(), accept_eula: opts.accept_eula, seed: opts.seed, memory: opts.memory, port: None, for_player: false, stepped: true, folder: "bench-server" };
    let began = Instant::now();
    let mut session = Session::start(&compiled, manifest.as_ref(), &settings, |dir, seed| {
        println!(
            "benchmarking {} of `{}` on Minecraft {} ({} and {} of each; seed {seed}; server log: {})",
            plural(all.len(), "scenario"),
            compiled.namespace,
            compiled.target.server,
            plural(plan.warmup, "warm-up run"),
            plural(plan.runs, "measured run"),
            dir.join("logs").join("latest.log").display()
        );
    })?;
    session.send(&commands::save_off());
    let width = all.iter().map(|t| t.name.len()).max().unwrap_or(0);
    let mut last_phase = None;
    let measurement = measure(&mut session, &all, &plan, |case, phase, run| {
        if opts.verbose {
            let what = match phase {
                Phase::Warmup => "warm-up",
                Phase::Measured => "measured",
                Phase::TooLong => "too long",
            };
            let time = run.sprints.iter().map(|s| s.ms).sum::<f64>();
            let ticks = run.ticks.map_or_else(|| "?".to_owned(), |t| t.to_string());
            println!("  {what:<9} {:<width$}  {} in {} sprint(s), {ticks} ticks{}", case.name, ms(time), run.sprints.len(), if run.passed() { "" } else { ", FAILED" });
        } else if last_phase != Some(phase) && phase != Phase::TooLong {
            println!("{}", if phase == Phase::Warmup { "warming up..." } else { "measuring..." });
        }
        if phase != Phase::TooLong {
            last_phase = Some(phase);
        }
    });
    let alive = session.alive();
    session.stop();
    if !alive {
        return Err(format!("the server stopped while the scenarios were running; see its log in {}", session_log(&compiled)));
    }

    let file = Results::file(&compiled.project_dir, compiled.target.name);
    let mut results = Results::load(&file);
    let mut rows = vec![["scenario".to_owned(), "median".to_owned(), "spread".to_owned(), "ticks".to_owned(), "per tick".to_owned(), "since the last run".to_owned()]];
    let mut failed = Vec::new();
    for m in &measurement.scenarios {
        if let Some(run) = &m.failed {
            failed.push((m.case, run));
            continue;
        }
        let summary = Summary::new(&m.runs, plan.warmup, measurement.empty_tick_ms);
        let median = summary.median();
        let (lo, hi) = summary.middle_half();
        let spread = if median > 0.0 { format!("±{:.1}%", (hi - lo) / 2.0 / median * 100.0) } else { "-".to_owned() };
        let ticks = if summary.same_ticks() { summary.ticks().to_string() } else { format!("~{}", summary.ticks()) };
        let per_tick = ms(median / f64::from(summary.ticks().max(1)));
        let since = match results.latest(&m.case.name) {
            None => "first run".to_owned(),
            Some(old) => {
                let mut text = match change(old, &summary) {
                    Change::Noise(p) => format!("{p:+.1}%, within the noise"),
                    Change::Slower(p) => format!("{p:+.1}%: SLOWER"),
                    Change::Faster(p) => format!("{p:+.1}%: faster"),
                };
                if old.ticks() != summary.ticks() {
                    text.push_str(&format!(" (ticks were {})", old.ticks()));
                }
                text
            }
        };
        rows.push([m.case.name.clone(), ms(median), spread, ticks, per_tick, since]);
        results.record(&m.case.name, summary);
    }
    println!();
    print_table(&rows);
    for (case, run) in &failed {
        report(case, &short(&compiled.project_dir, &case.at), run, opts.verbose);
    }
    if let Some(e) = measurement.empty_tick_ms {
        println!("\nan empty tick took {} (the pack loaded, no scenario running)", ms(e));
    }
    if rows.len() > 1 {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        std::fs::write(&file, results.to_json(compiled.target.server)).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
        println!("results: {}", file.display());
    }
    let measured = rows.len() - 1;
    let took = began.elapsed().as_secs();
    if failed.is_empty() {
        println!("\nbench result: ok. {measured} measured in {}m {:02}s", took / 60, took % 60);
    } else {
        let names: Vec<&str> = failed.iter().map(|(c, _)| c.name.as_str()).collect();
        println!("\nbench result: FAILED. {measured} measured; {} failed: {}", failed.len(), names.join(", "));
    }
    Ok(failed.is_empty())
}

fn session_log(compiled: &compile::Compiled) -> String {
    compiled.build_dir.join("bench-server").join("logs").join("latest.log").display().to_string()
}

/// Columns: the first and the last on the left, the others on the right.
fn print_table(rows: &[[String; 6]]) {
    let mut width = [0usize; 6];
    for r in rows {
        for (w, cell) in width.iter_mut().zip(r) {
            *w = (*w).max(cell.chars().count());
        }
    }
    for r in rows {
        let mut line = String::from(" ");
        for (i, (cell, w)) in r.iter().zip(width).enumerate() {
            let pad = " ".repeat(w - cell.chars().count());
            line.push_str("  ");
            if i == 0 || i == 5 {
                line.push_str(cell);
                line.push_str(&pad);
            } else {
                line.push_str(&pad);
                line.push_str(cell);
            }
        }
        println!("{}", line.trim_end());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_of(ms: f64, sprint_ticks: u32, ticks: u32) -> Run {
        Run { failures: Vec::new(), problems: Vec::new(), finished: true, log: Vec::new(), took: Duration::ZERO, wall: Duration::from_millis(150), ticks: Some(ticks), sprints: vec![Sprint { ticks: sprint_ticks, ms, error_ms: 0.01 }] }
    }

    fn summary(times: &[f64]) -> Summary {
        Summary { when: 0, warmup: 5, empty_tick_ms: Some(0.05), runs: times.iter().map(|&ms| RunData { ms, ticks: 20, wall_ms: 200.0 }).collect() }
    }

    #[test]
    fn a_run_is_whole_when_one_sprint_covered_it() {
        assert!(whole(&run_of(10.0, 20, 20)));
        assert!(whole(&run_of(10.0, 20, 18)));
        assert!(!whole(&run_of(10.0, 20, 21)));
        let mut two = run_of(10.0, 20, 25);
        two.sprints.push(Sprint { ticks: 10, ms: 1.0, error_ms: 0.0 });
        assert!(!whole(&two));
        // the empty ticks after the end come off
        assert_eq!(run_ms(&run_of(10.0, 20, 20), Some(0.5)), Some(10.0));
        assert_eq!(run_ms(&run_of(10.0, 20, 18), Some(0.5)), Some(9.0));
        assert_eq!(run_ms(&run_of(10.0, 20, 21), Some(0.5)), None);
    }

    #[test]
    fn medians_and_the_middle_half() {
        assert_eq!(quantile(&[1.0, 2.0, 3.0, 4.0], 0.5), 2.5);
        assert_eq!(quantile(&[1.0, 2.0, 3.0, 4.0, 5.0], 0.25), 2.0);
        assert_eq!(quantile(&[7.0], 0.75), 7.0);
        let s = summary(&[12.0, 10.0, 11.0, 13.0, 30.0]);
        assert_eq!(s.median(), 12.0);
        assert_eq!(s.middle_half(), (11.0, 13.0));
    }

    #[test]
    fn a_change_stands_out_only_beyond_the_spread() {
        let old = summary(&[10.0, 10.2, 10.4, 10.6, 10.8]);
        assert!(matches!(change(&old, &summary(&[10.1, 10.3, 10.5, 10.7, 10.9])), Change::Noise(p) if p > 0.0));
        assert!(matches!(change(&old, &summary(&[11.5, 11.6, 11.7, 11.8, 11.9])), Change::Slower(p) if (p - 12.5).abs() < 0.1));
        assert!(matches!(change(&old, &summary(&[9.0, 9.1, 9.2, 9.3, 9.4])), Change::Faster(p) if p < -10.0));
        // past the spread, but by less than MIN_CHANGE: what two benches of the same code can differ by
        let tight = summary(&[10.0, 10.01, 10.02, 10.03, 10.04]);
        assert!(matches!(change(&tight, &summary(&[10.3, 10.31, 10.32, 10.33, 10.34])), Change::Noise(p) if (p - 3.0).abs() < 0.1));
    }

    #[test]
    fn results_are_saved_and_read_back() {
        let mut r = Results::default();
        r.record("count", summary(&[1.5, 1.25]));
        r.record("sort", summary(&[3.0]));
        r.record("count", summary(&[2.0]));
        assert_eq!(r.scenarios.len(), 2);
        assert_eq!(r.latest("count").unwrap().median(), 2.0);
        assert_eq!(r.scenarios[0].2.as_ref().unwrap().median(), 1.375);
        let dir = std::env::temp_dir().join(format!("slab-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("results.json");
        std::fs::write(&file, r.to_json("26.4.1")).unwrap();
        let back = Results::load(&file);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(back, r);
        // a missing or broken file is no results
        assert_eq!(Results::load(&dir.join("none.json")), Results::default());
    }

    #[test]
    fn times_are_shown_with_about_three_digits() {
        assert_eq!((ms(1234.4), ms(81.24), ms(1.234), ms(0.03958)), ("1234 ms".to_owned(), "81.2 ms".to_owned(), "1.23 ms".to_owned(), "0.040 ms".to_owned()));
    }
}
