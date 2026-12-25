# Measuring real use

Tests say whether a pack works. A **scenario** says how fast it is when it is used: it does what a player or another pack would do, and `slab bench` measures it on a real Minecraft server.

This one is from [slab-lua](https://github.com/HeavyLvy/slab-lua): it runs a Lua program from its text to its end, as a player would with the editor, and checks what it printed.

```rust
import testing::*;

/// Numbers: the points of the Mandelbrot set on a 32 x 21 grid, counted (a float loop).
#[scenario]
fn mandelbrot() {
    src = "local inside = 0\nfor row = 0, 20 do ... end\nprint(inside)\n";
    runner::launch();
    while running == 1 { wait(1); }
    check_error("");
    check_line(0, "165");
}
```

```text
$ slab bench
   scenario                 median  spread  ticks  per tick  since the last run
   bench::mandelbrot       5156 ms   ±4.7%    337   15.3 ms  first run
   bench::words_and_calls  1059 ms   ±2.9%     75   14.1 ms  first run
   bench::helix             841 ms   ±2.6%     49   17.2 ms  first run

an empty tick took 0.034 ms (the pack loaded, no scenario running)
results: .../build/bench/26.4/results.json

bench result: ok. 3 measured in 4m 24s
```

## Writing scenarios

A `#[scenario] fn` is written like a [test](testing.md): it is a task, so it may `wait` and run over many ticks, it starts in the same reset world, and the assertions of `testing::` work. Assert what the scenario should have done: one that silently does nothing would be measured as very fast.

* Measure what your users do, not one small function: a whole program, a crowd of entities, a menu opened and closed. Choose work that takes at least a few ticks, so the result is more than noise.
* A scenario that ends in one tick is fine too: its time is what that tick cost.
* `slab test` does not run scenarios, and `slab build` leaves them out. `slab check` and the editor check them like everything else.
* There are no players on the test server, so a scenario cannot use real player input yet.

## The command

```text
slab bench [PATH] [FILTER] [--runs N] [--warmup N] [--minecraft VERSION | --all] [--list] [--timeout SECS] [-v]
```

`FILTER` runs only the scenarios whose name contains it; with no `PATH`, write `slab bench . NAME`. The other options are as for [`slab test`](../reference/cli.md#slab-bench). A failed assertion fails the scenario, which is then reported and not measured, and `slab bench` ends with exit code 1.

| Column | Means |
|---|---|
| `median` | the middle of the measured runs, in milliseconds of the server's work |
| `spread` | half the width of the middle half of the runs, as a share of the median: how much the runs differ |
| `ticks` | game ticks from the scenario's start to its end; `~` when the runs did not all take the same |
| `per tick` | `median` divided by `ticks` |
| `since the last run` | the change of the median since the last `slab bench` of this version |

The change says `SLOWER` or `faster` only when the median moved by 5% or more and every run of the middle half is past every run of the middle half of last time; otherwise it says `within the noise`. A change in ticks is shown too: that is a change in what the scenario does, not in how fast.

Results are saved in `build/bench/<version>/results.json`, the last measurement and the one before for each scenario.

## Measuring an optimization

`slab bench --optimize none` builds the pack without [inlining](../lang/codegen.md#inlining). Run it, then `slab bench` again: the last column shows what inlining gains for these scenarios.

## How it is measured

* **Time stands still and moves in sprints**, as for tests: `tick sprint` runs the ticks back to back, as fast as the server can. A run takes as long as the work in its ticks, and a `wait` costs what an empty tick costs instead of 50 ms.
* **The game measures the time.** A sprint times each of its ticks with the system's nanosecond clock and reports the total. slab runs one sprint per run, exactly as long as the scenario, and takes the time of the empty ticks it may have left at the end off.
* **Ticks are exact**: the scenario notes the game time in its first and its last tick.
* **Warm-up runs come first** (5 of each scenario, `--warmup`), because the server's Java code gets faster over the first runs: 2 to 5 times for slab-lua. Then 10 measured runs of each (`--runs`), going round the scenarios, so that a program that disturbs the computer meets all of them alike.
* **Not measured: the time on slab's side** (a frozen server reads the console once per 50 ms, so it adds 100 to 150 ms to every sprint), **and the commands that ran**, which the game does not count.

Other programs on the computer still change the times. Within one bench the runs of slab-lua's scenarios differed by about 1%, but two benches of the same code, one after the other on a desktop with a game running, differed by up to 4%: that is why a change under 5% is always called noise. Compare benches made on the same computer with nothing heavy running beside them, and run one again before you trust a small change.
