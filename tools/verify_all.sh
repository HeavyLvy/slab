#!/usr/bin/env bash
# Builds every verification pack and checks it on a real Minecraft server of every version slab
# builds for (see CLAUDE.md).
# Usage: tools/verify_all.sh [--minecraft VERSION] [--java PATH]   (extra args go to verify_pack.py
# and `slab test`)
set -euo pipefail
cd "$(dirname "$0")/.."

# version:server release, as in src/datapack/target.rs (a test compares them)
versions="1.21.1:1.21.1 26.1:26.1.2 26.2:26.2 26.3:26.3 26.4:26.4.1"
args=()
while [ $# -gt 0 ]; do
    if [ "$1" = "--minecraft" ]; then
        only=""
        for v in $versions; do [ "${v%%:*}" = "${2:-}" ] && only=$v; done
        [ -n "$only" ] || { echo "unknown version \`${2:-}\`: one of $versions" >&2; exit 2; }
        versions=$only
        shift 2
    else
        args+=("$1")
        shift
    fi
done
set -- ${args[@]+"${args[@]}"}

cargo build -q --examples --bin slab
slab=${CARGO_TARGET_DIR:-target}/debug/slab
status=0

# check NAME LOG COMMAND..: runs it into the log and says how it went
check() {
    local name=$1 log=$2
    shift 2
    if "$@" >"$log" 2>&1; then printf '%-9s OK\n' "$name:"; else printf '%-9s FAILED (%s)\n' "$name:" "$log"; status=1; fi
}

# the console of --serve: slab's own commands and the game's, the server stopped by !quit. It quits
# only when the test it started has ended, which takes a few ticks.
serve() {
    local log=target/verify/$1/serve.console port=$2
    : >"$log"
    {
        printf '!tests\n!run guards_are_summoned\ntime query gametime\n'
        for _ in $(seq 120); do
            if grep -q "end guards_are_summoned_and_tagged" "$log"; then break; fi
            sleep 1
        done
        printf '!quit\n'
    } | "$slab" test examples/projects/tested --accept-eula --serve --port "$port" --minecraft "$1" "${@:3}" 2>&1 | tee "$log"
    grep -q "^  guards_are_summoned_and_tagged" "$log" && grep -q "end guards_are_summoned_and_tagged" "$log" && grep -Eq "The (game )?time is" "$log"
}

# Each version runs on its own servers (verify_pack.py takes a free port, serve one per version),
# all versions at once: the time of the slowest, not of all of them.
mkdir -p target/verify
ex=${CARGO_TARGET_DIR:-target}/debug/examples
i=0 pids=()
for entry in $versions; do (
    v=${entry%%:*} release=${entry##*:} out=target/verify/${entry%%:*}
    mkdir -p "$out"
    "$ex/zoo" "$out/zoo" "$v" >/dev/null
    "$ex/programs" "$out/programs" "$v" >/dev/null
    "$slab" build examples/projects/e2e --minecraft "$v" -o "$out/e2e/e2e" >/dev/null
    "$slab" build examples/projects/limit --minecraft "$v" -o "$out/limit/limit" >/dev/null
    "$slab" build examples/projects/deps-app --minecraft "$v" -o "$out/deps/deps_app" >/dev/null
    verify=(python3 tools/verify_pack.py --release "$release" "$@")
    check zoo "$out/zoo.log" "${verify[@]}" "$out/zoo" --run zoo:all
    check programs "$out/programs.log" "${verify[@]}" "$out/programs" --run prog:run_all --checks "$out/programs.checks.json"
    check e2e "$out/e2e.log" "${verify[@]}" "$out/e2e/e2e" --setup "forceload add 0 0" "forceload add 29999984 0" --run e2e:world_test --checks examples/projects/e2e/checks.json
    check limit "$out/limit.log" "${verify[@]}" "$out/limit/limit" --checks examples/projects/limit/checks.json
    # `slab test`: the #[test] functions of a project
    check tests "$out/tests.log" "$slab" test examples/projects/tested --accept-eula --minecraft "$v" "$@"
    # `slab bench`: the #[scenario] functions, measured (few runs: this checks that it works, not the times)
    check bench "$out/bench.log" "$slab" bench examples/projects/bench --accept-eula --minecraft "$v" --runs 2 --warmup 1 "$@"
    # a project with a dependency compiled into it: the names in the pack, its tests
    check deps "$out/deps.log" "${verify[@]}" "$out/deps/deps_app" --run deps_app:fill --checks examples/projects/deps-app/checks.json
    check deptests "$out/deptests.log" "$slab" test examples/projects/deps-app --accept-eula --minecraft "$v" "$@"
    check serve "$out/serve.log" serve "$v" $((25777 + i)) "$@"
    exit $status
) >"target/verify/${entry%%:*}.txt" 2>&1 &
    pids+=($!) i=$((i + 1))
done
i=0
for entry in $versions; do
    echo "=== Minecraft ${entry%%:*} (server ${entry##*:})"
    wait "${pids[$i]}" || status=1
    cat "target/verify/${entry%%:*}.txt"
    i=$((i + 1))
done
exit $status
