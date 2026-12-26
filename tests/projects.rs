//! Whole-project builds through the library and through the `slab` binary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slab::compile::{self, Options};

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/projects").join(name)
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slab-it-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn slab(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_slab")).args(args).output().expect("run slab")
}

#[test]
fn example_projects_compile() {
    for name in ["hello", "e2e"] {
        let c = compile::compile(&example(name), &Options::default()).ok().unwrap_or_else(|| panic!("{name} should compile"));
        assert_eq!(c.namespace, name);
        assert!(c.warnings.is_empty(), "{name}: {} warning(s)", c.warnings.len());
        let files = c.pack.files().unwrap();
        assert!(files.contains_key("pack.mcmeta"));
        assert!(files.contains_key(&format!("data/{name}/function/_init.mcfunction")));
        assert!(files.contains_key("data/minecraft/tags/function/load.json"));
    }
}

#[test]
fn the_example_with_a_dependency_compiles_it_in() {
    // without inlining, so that each function the app reaches has a file to look for
    let c = compile::compile(&example("deps-app"), &Options { optimize: Some(slab::optimize::Level::None), ..Options::default() }).ok().unwrap_or_else(|| panic!("deps-app should compile"));
    assert_eq!(c.namespace, "deps_app");
    assert!(c.warnings.is_empty(), "{} warning(s)", c.warnings.len());
    let files = c.pack.files().unwrap();
    for f in ["lib__setup", "lib__add", "lib__counter__bump", "counter__bump"] {
        assert!(files.contains_key(&format!("data/deps_app/function/{f}.mcfunction")), "{f}");
    }
    assert!(!files.contains_key("data/deps_app/function/lib__unused.mcfunction"), "what the app does not use is left out");
    assert!(!files.keys().any(|k| k.starts_with("data/deps_lib/")), "the library has no namespace of its own in the pack");
    // its tests are the app's, and the library builds and checks on its own too
    let list = slab(&["test", example("deps-app").to_str().unwrap(), "--list"]);
    let out = String::from_utf8_lossy(&list.stdout);
    assert!(list.status.success() && out.contains("same_names_stay_apart") && !out.contains("setup_ran"), "{out}");
    let list = slab(&["test", example("deps-lib").to_str().unwrap(), "--list"]);
    assert!(String::from_utf8_lossy(&list.stdout).contains("setup_ran"));
}

#[test]
fn build_command_writes_a_folder_and_a_zip() {
    let out = scratch("build").join("pack");
    let o = slab(&["build", example("hello").to_str().unwrap(), "-o", out.to_str().unwrap(), "--zip", "--namespace", "demo"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let stdout = String::from_utf8_lossy(&o.stdout);
    assert!(stdout.contains("built `demo`"), "{stdout}");
    assert!(out.join("pack.mcmeta").is_file());
    assert!(out.join("data/demo/function/boot.mcfunction").is_file());
    assert!(out.join("data/demo/function/util__fib.mcfunction").is_file());
    assert!(out.join("data/demo/function/maps__arena__advance.mcfunction").is_file());
    let zip = fs::read(format!("{}.zip", out.display())).unwrap();
    assert_eq!(&zip[..4], b"PK\x03\x04");
    // rebuilding replaces the previous output instead of accumulating stale files
    fs::write(out.join("data/demo/function/stale.mcfunction"), "say old").unwrap();
    assert!(slab(&["build", example("hello").to_str().unwrap(), "-o", out.to_str().unwrap(), "--namespace", "demo"]).status.success());
    assert!(!out.join("data/demo/function/stale.mcfunction").exists());
    let _ = fs::remove_dir_all(out.parent().unwrap());
}

#[test]
fn default_output_goes_under_the_project() {
    let dir = scratch("default");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.slab"), "import std::print; #[load] fn boot() { print(1); }").unwrap();
    let o = slab(&["build", dir.to_str().unwrap(), "--namespace", "mine"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(dir.join("build/mine/pack.mcmeta").is_file());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn errors_exit_nonzero_with_file_positions() {
    let dir = scratch("errors");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.slab"), "import util;\nfn main() { util::oops(); }\n").unwrap();
    fs::write(dir.join("util.slab"), "pub fn oops() -> int {\n    return \"no\";\n}\n").unwrap();
    let o = slab(&["build", dir.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("util.slab:2:12"), "{stderr}");
    assert!(stderr.contains("mismatched types: expected `int`, found `str`"), "{stderr}");
    assert!(stderr.contains("could not compile due to 1 error"), "{stderr}");
    assert!(!dir.join("build").exists(), "nothing is written when compilation fails");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_module_and_missing_main() {
    let dir = scratch("missing");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.slab"), "import ghost;\nfn main() {}\n").unwrap();
    let o = slab(&["check", dir.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("cannot find module `ghost`") && stderr.contains("main.slab:1:8"), "{stderr}");
    assert!(stderr.contains("ghost.slab"), "{stderr}");

    let empty = scratch("nomain");
    fs::create_dir_all(&empty).unwrap();
    let o = slab(&["build", empty.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("no `Slab.toml`"));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&empty);
}

#[test]
fn version_is_printed() {
    let o = slab(&["--version"]);
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), format!("slab {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn usage_errors() {
    assert_eq!(slab(&[]).status.code(), Some(2));
    assert_eq!(slab(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(slab(&["build", "--nope"]).status.code(), Some(2));
    assert_eq!(slab(&["build", "--namespace"]).status.code(), Some(2));
    assert!(slab(&["--help"]).status.success());
}

#[test]
fn check_reports_warnings_but_succeeds() {
    let dir = scratch("warn");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.slab"), "fn main() { let unused = 1; }\n").unwrap();
    let o = slab(&["check", dir.to_str().unwrap()]);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("unused variable `unused`"));
    assert!(String::from_utf8_lossy(&o.stdout).contains("1 warning"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn naming_conventions_are_warnings_that_slab_toml_can_turn_off() {
    let dir = scratch("naming");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/main.slab"), "import std::print; #[load] fn bootNow() { let myValue = 1; print(myValue); }").unwrap();
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"naming\"\n").unwrap();
    let o = slab(&["check", dir.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{text}");
    assert!(text.contains("function `bootNow` should be snake_case") && text.contains("rename it to `my_value`"), "{text}");
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"naming\"\n[lint]\nnaming = \"off\"\n").unwrap();
    let o = slab(&["check", dir.to_str().unwrap()]);
    let text = String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout);
    assert!(!text.contains("should be") && text.contains("0 warnings"), "{text}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn new_creates_a_project_with_a_manifest_and_src() {
    let base = scratch("new");
    fs::create_dir_all(&base).unwrap();
    let project = base.join("my-pack");
    let o = slab(&["new", project.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(project.join("Slab.toml").is_file() && project.join("src/main.slab").is_file() && project.join(".gitignore").is_file());
    assert!(fs::read_to_string(project.join("Slab.toml")).unwrap().contains("name = \"my-pack\""));
    // refuses to overwrite
    assert_eq!(slab(&["new", project.to_str().unwrap()]).status.code(), Some(1));

    // builds from the project directory, from inside src/, and by path; the namespace comes from the name
    for cwd in [project.clone(), project.join("src")] {
        let o = Command::new(env!("CARGO_BIN_EXE_slab")).arg("build").current_dir(&cwd).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(project.join("build/my_pack/pack.mcmeta").is_file(), "output goes next to Slab.toml, not into src/");
        assert!(!project.join("src/build").exists());
    }
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn slab_toml_sets_the_namespace_description_and_build_options() {
    let dir = scratch("toml");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"Fancy Name\"\nnamespace = \"fancy\"\ndescription = \"A fancy pack\"\n\n[build]\nabort-on-unwrap = true\npack-id = \"file/custom_id\"\n").unwrap();
    fs::write(dir.join("src/main.slab"), "#[load] fn boot() { let o: Option<int> = None; let v = o.unwrap(); }").unwrap();
    let o = slab(&["build", dir.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let pack = dir.join("build/fancy");
    assert!(fs::read_to_string(pack.join("pack.mcmeta")).unwrap().contains("A fancy pack"));
    let all: String = walk(&pack).iter().filter_map(|p| fs::read_to_string(p).ok()).collect();
    assert!(all.contains("datapack disable \"file/custom_id\""), "abort-on-unwrap and pack-id come from the manifest");
    // the command line wins
    let o = slab(&["build", dir.to_str().unwrap(), "--namespace", "cli", "-o", dir.join("out").to_str().unwrap()]);
    assert!(o.status.success());
    assert!(dir.join("out/data/cli").is_dir());
    // a bad manifest is reported with its line
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"x\"\nnmae = 1\n").unwrap();
    let o = slab(&["check", dir.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("Slab.toml:3: unknown key `nmae`"), "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(walk(&p)) } else { out.push(p) }
    }
    out
}

#[test]
fn init_turns_a_flat_directory_into_a_project() {
    let dir = scratch("init");
    fs::create_dir_all(dir.join("maps")).unwrap();
    fs::create_dir_all(dir.join("notes")).unwrap();
    fs::write(dir.join("main.slab"), "import maps::arena; fn main() {}").unwrap();
    fs::write(dir.join("maps/arena.slab"), "pub fn f() {}").unwrap();
    fs::write(dir.join("notes/readme.txt"), "keep me here").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_slab")).arg("init").current_dir(&dir).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(dir.join("Slab.toml").is_file() && dir.join("src/main.slab").is_file() && dir.join("src/maps/arena.slab").is_file());
    assert!(dir.join("notes/readme.txt").is_file(), "folders without .slab files stay");
    assert!(slab(&["check", dir.to_str().unwrap()]).status.success());
    assert_eq!(Command::new(env!("CARGO_BIN_EXE_slab")).arg("init").current_dir(&dir).output().unwrap().status.code(), Some(1), "already a project");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_target_minecraft_version_sets_the_pack_format() {
    let dir = scratch("target");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/main.slab"), "import std::print; #[load] fn boot() { print(1); }").unwrap();
    let manifest = |extra: &str| fs::write(dir.join("Slab.toml"), format!("[project]\nname = \"t\"\n{extra}")).unwrap();
    let mcmeta = || fs::read_to_string(dir.join("build/t/pack.mcmeta")).unwrap();
    let build = |args: &[&str]| {
        let mut a = vec!["build", dir.to_str().unwrap()];
        a.extend_from_slice(args);
        slab(&a)
    };

    // the default is the newest version
    manifest("");
    let o = build(&[]);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("for Minecraft 26.4"));
    assert!(mcmeta().contains("129") && o.stderr.is_empty());

    // an older release gets its own format
    manifest("minecraft = \"26.1.2\"\n");
    let o = build(&[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let text = mcmeta();
    assert!(text.contains("101") && text.contains("\"max_format\": 101") && !text.contains("129"), "{text}");

    // the command line wins over the manifest
    let o = build(&["--minecraft", "26.3"]);
    assert!(mcmeta().contains("121") && o.status.success());

    // versions slab does not know are refused, from either place
    assert_eq!(build(&["--minecraft", "1.20.1"]).status.code(), Some(1));
    manifest("minecraft = \"1.20.1\"\n");
    let o = build(&[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("unsupported Minecraft version `1.20.1`"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_project_for_several_versions() {
    let dir = scratch("versions");
    fs::create_dir_all(dir.join("src")).unwrap();
    let source = |text: &str| fs::write(dir.join("src/main.slab"), text).unwrap();
    source("import game::*;\n#[load]\nfn boot() { say(NAME); }\n#[minecraft(\">=26.4\")]\nconst NAME: str = \"new\";\n#[minecraft(\"<26.4\")]\nconst NAME: str = \"old\";\n");
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"t\"\nminecraft = [\"26.4\", \"26.3\"]\n").unwrap();
    let run = |args: &[&str]| {
        let mut a = vec![args[0], dir.to_str().unwrap()];
        a.extend_from_slice(&args[1..]);
        let o = slab(&a);
        (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    // the body of `boot` (copied into it, or in `boot__run` when it is not)
    let boot = |v: &str| ["boot", "boot__run"].iter().map(|f| fs::read_to_string(dir.join(format!("build/{v}/t/data/t/function/{f}.mcfunction"))).unwrap_or_default()).collect::<String>();

    // the newest of the list, however it is ordered
    let (code, out, err) = run(&["build"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("for Minecraft 26.4") && !out.contains("26.3"), "{out}");
    assert!(boot("26.4").contains("say new") && boot("26.3").is_empty(), "{}", boot("26.4"));

    // one that is named, then all of them
    assert_eq!(run(&["build", "--minecraft", "26.3"]).0, Some(0));
    assert!(boot("26.3").contains("say old"));
    let (code, out, _) = run(&["build", "--all", "--zip"]);
    assert_eq!(code, Some(0));
    assert!(out.contains("for Minecraft 26.3") && out.contains("for Minecraft 26.4"), "{out}");
    assert!(dir.join("build/26.3/t.zip").is_file() && dir.join("build/26.4/t.zip").is_file());
    let elsewhere = dir.join("out");
    assert_eq!(run(&["build", "--all", "-o", elsewhere.to_str().unwrap()]).0, Some(0));
    assert!(elsewhere.join("26.3/pack.mcmeta").is_file() && elsewhere.join("26.4/pack.mcmeta").is_file());

    // `check` looks at every version, a plain `build` only at the one it builds
    assert!(run(&["check"]).1.contains("ok for Minecraft 26.3, 26.4"));
    source("import game::*;\n#[load]\nfn boot() { chill(); }\n#[minecraft(\">=26.4\")]\nfn chill() { say(\"brr\"); }\n");
    let (code, _, err) = run(&["check"]);
    assert_eq!(code, Some(1));
    assert!(err.contains("`chill` is not there in Minecraft 26.3: it is declared for `>=26.4`") && err.contains("main.slab:3:13"), "{err}");
    assert_eq!(run(&["build"]).0, Some(0));
    let (code, out, err) = run(&["build", "--all"]);
    assert_eq!(code, Some(1));
    assert!(err.contains("not built for Minecraft 26.3") && out.contains("for Minecraft 26.4"), "{out}{err}");

    // options that contradict each other
    for args in [&["build", "--all", "--minecraft", "26.3"][..], &["test", "--all", "--minecraft", "26.3"], &["test", "--all", "--serve"], &["test", "--all", "--jar", "x.jar"]] {
        assert_eq!(run(args).0, Some(2), "{args:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// An included pack runs functions of ours by name (slab-linux's turbo pack falls back to the
/// interpreter through `function linux:fast__one`). Inlining copies a function with one caller
/// into it, but one that an included pack names, in a function or a function tag, keeps its file.
#[test]
fn functions_that_an_included_pack_runs_keep_their_files() {
    let dir = scratch("inclnamed");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("extra/data/other/function")).unwrap();
    fs::create_dir_all(dir.join("extra/data/other/tags/function")).unwrap();
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"main\"\n\n[build]\ninclude-pack = [\"extra\"]\n").unwrap();
    let one = |name: &str| format!("fn {name}() {{ say(\"{name}\"); }}\n");
    let src = format!("import game::*;\n{}{}{}#[load]\nfn boot() {{ step(); tagged(); alone(); }}\n", one("step"), one("tagged"), one("alone"));
    fs::write(dir.join("src/main.slab"), src).unwrap();
    fs::write(dir.join("extra/pack.mcmeta"), "{\"pack\": {\"description\": \"x\", \"pack_format\": 48}}").unwrap();
    fs::write(dir.join("extra/data/other/function/run.mcfunction"), "execute if score #x other matches 1 run function main:step\n").unwrap();
    fs::write(dir.join("extra/data/other/tags/function/all.json"), "{\"values\": [\"main:tagged\", \"#main:none\"]}").unwrap();
    let o = slab(&["build", dir.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let has = |name: &str| dir.join(format!("build/main/data/main/function/{name}.mcfunction")).is_file();
    assert!(has("step") && has("tagged"), "run by the included pack");
    assert!(!has("alone"), "named nowhere: copied into `boot` and left out");
    let _ = fs::remove_dir_all(&dir);
}

/// A project with a `[build]` command and `include-pack`. The command is slab itself, building another
/// project into a pack, so it runs on every system without a shell.
#[test]
fn the_build_command_makes_a_pack_that_is_merged_into_ours() {
    let dir = scratch("buildcmd");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("sub/src")).unwrap();
    fs::write(dir.join("src/main.slab"), "import game::*;\n#[load]\nfn boot() { say(\"main\"); }\n").unwrap();
    fs::write(dir.join("sub/Slab.toml"), "[project]\nname = \"sub\"\n").unwrap();
    let sub = |text: &str| fs::write(dir.join("sub/src/main.slab"), format!("import game::*;\n#[load]\nfn hello() {{ say(\"{text}\"); }}\n")).unwrap();
    sub("sub");
    // a path in TOML text: Windows has `\` in it
    let exe = env!("CARGO_BIN_EXE_slab").replace('\\', "\\\\");
    let manifest = |build: &str| fs::write(dir.join("Slab.toml"), format!("[project]\nname = \"main\"\n\n[build]\n{}\n", build.replace("SLAB", &exe))).unwrap();
    manifest("command = [\"SLAB\", \"build\", \"sub\", \"-o\", \"build/sub\", \"--zip\"]\ninputs = [\"sub\"]\ninclude-pack = [\"build/sub\"]");
    let path = dir.to_str().unwrap();
    let build = |more: &[&str]| {
        let o = slab(&[&["build", path][..], more].concat());
        (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let ran = |out: &str| out.contains("running the build command: ");
    let out_file = |p: &str| fs::read_to_string(dir.join("build/main").join(p)).unwrap_or_default();

    // `slab check` never runs it
    assert!(slab(&["check", path]).status.success());
    assert!(!dir.join("build/sub").exists(), "slab check ran the build command");

    let (code, out, err) = build(&[]);
    assert_eq!(code, Some(0), "{out}{err}");
    assert!(ran(&out) && out.contains(" from build/sub -> "), "{out}");
    // the files of the other pack, our pack.mcmeta, and one load tag with ours first
    assert!(out_file("data/sub/function/hello.mcfunction").contains("say sub"));
    assert!(out_file("pack.mcmeta").contains("main (compiled by slab)"));
    let load = out_file("data/minecraft/tags/function/load.json");
    let (ours, theirs) = (load.find("\"main:").unwrap(), load.find("\"sub:").unwrap());
    assert!(ours < theirs, "{load}");
    assert!(dir.join("build/build-command.stamp").is_file());

    // nothing it reads changed, so it does not run again; an input changed, so it does
    let (_, out, _) = build(&[]);
    assert!(!ran(&out), "{out}");
    sub("sub again");
    let (code, out, _) = build(&[]);
    assert!(code == Some(0) && ran(&out), "{out}");
    assert!(out_file("data/sub/function/hello.mcfunction").contains("say sub again"));
    // the pack it makes is gone, so it runs again
    fs::remove_dir_all(dir.join("build/sub")).unwrap();
    assert!(ran(&build(&[]).1));

    // `--no-build-command` does not run it, and a pack that is missing then is an error that says why
    fs::remove_dir_all(dir.join("build/sub")).unwrap();
    let (code, out, err) = build(&["--no-build-command"]);
    assert_eq!(code, Some(1));
    assert!(!ran(&out) && err.contains("cannot find `build/sub` of `include-pack`") && err.contains("--no-build-command"), "{out}{err}");
    assert!(!dir.join("build/sub").exists());

    // a zip, and a pack that has a file of ours
    fs::create_dir_all(dir.join("extra/data/main/function")).unwrap();
    fs::write(dir.join("extra/pack.mcmeta"), "{\"pack\": {\"description\": \"x\", \"pack_format\": 48}}").unwrap();
    fs::write(dir.join("extra/data/main/function/boot.mcfunction"), "say mine").unwrap();
    manifest("command = [\"SLAB\", \"build\", \"sub\", \"-o\", \"build/sub\", \"--zip\"]\ninclude-pack = [\"build/sub.zip\", \"extra\"]");
    let (code, out, err) = build(&["--zip"]);
    assert_eq!(code, Some(1), "{out}");
    assert!(err.contains("`data/main/function/boot.mcfunction` is in the pack slab built (function main:boot) and in `extra`"), "{err}");
    manifest("command = [\"SLAB\", \"build\", \"sub\", \"-o\", \"build/sub\", \"--zip\"]\ninclude-pack = [\"build/sub.zip\"]");
    let (code, out, err) = build(&["--zip"]);
    assert_eq!(code, Some(0), "{err}");
    // without `inputs` it runs on every build
    assert!(ran(&out) && out.contains(" from build/sub.zip -> "), "{out}");
    assert!(out_file("data/sub/function/hello.mcfunction").contains("say sub again"));
    assert!(fs::metadata(dir.join("build/main.zip")).unwrap().len() > 0);
    assert!(!dir.join("build/build-command.stamp").exists(), "a stamp without `inputs`");

    // a command that fails stops the build, and its output is shown
    manifest("command = [\"SLAB\", \"build\", \"nowhere\"]\ninclude-pack = [\"build/sub.zip\"]");
    let (code, out, err) = build(&[]);
    assert_eq!(code, Some(1));
    assert!(err.contains("error: cannot read nowhere") && err.contains("build nowhere` failed (exit code 1); its output is above"), "{out}{err}");
    manifest("command = [\"tools/missing.sh\"]");
    let (code, _, err) = build(&[]);
    assert_eq!(code, Some(1));
    assert!(err.contains("cannot run the build command `tools/missing.sh`") && err.contains("a program with a `/` starts at the project folder"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

/// What the command gets to know, and that it runs for each version of a project for several.
#[cfg(unix)]
#[test]
fn the_build_command_gets_the_version_and_the_paths() {
    let dir = scratch("buildenv");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/main.slab"), "fn main() {}\n").unwrap();
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"e\"\nminecraft = [\"26.3\", \"26.4\"]\n\n[build]\ncommand = [\"sh\", \"-c\", \"echo $SLAB_MINECRAFT $SLAB_PROJECT $SLAB_OUT $(pwd) >> seen.txt\"]\n").unwrap();
    let o = slab(&["build", dir.to_str().unwrap(), "--all"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let d = slab::project::resolve(&dir);
    let want: String = ["26.3", "26.4"].iter().map(|v| format!("{v} {0} {0}/build/{v} {0}\n", d.display())).collect();
    assert_eq!(fs::read_to_string(dir.join("seen.txt")).unwrap(), want);
    let _ = fs::remove_dir_all(&dir);
}

/// The script that tries slab's packs on real servers has its own list of versions.
#[test]
fn verify_all_runs_every_version() {
    let script = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/verify_all.sh")).unwrap();
    let want: Vec<String> = slab::datapack::TARGETS.iter().map(|t| format!("{}:{}", t.name, t.server)).collect();
    assert!(script.contains(&format!("versions=\"{}\"", want.join(" "))), "tools/verify_all.sh should list: {want:?}");
    let tested = fs::read_to_string(example("tested").join("Slab.toml")).unwrap();
    assert!(slab::datapack::TARGETS.iter().all(|t| tested.contains(&format!("\"{}\"", t.name))), "examples/projects/tested should list every version");
}

#[test]
fn watch_rebuilds_when_a_source_file_changes_and_survives_errors() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = scratch("watch");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"w\"\n").unwrap();
    let main = dir.join("src/main.slab");
    fs::write(&main, "fn one() {}\n").unwrap();
    let out = dir.join("out");

    let mut child = Command::new(env!("CARGO_BIN_EXE_slab"))
        .args(["build", "--watch", dir.to_str().unwrap(), "-o", out.to_str().unwrap()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // both streams into one channel, a line at a time
    let (tx, rx) = mpsc::channel::<String>();
    for stream in [Box::new(child.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>, Box::new(child.stderr.take().unwrap())] {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let wait_for = |needle: &str| -> bool {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            if let Ok(line) = rx.recv_timeout(Duration::from_millis(200))
                && line.contains(needle)
            {
                return true;
            }
        }
        false
    };
    let function = |name: &str| out.join(format!("data/w/function/{name}.mcfunction")).is_file();

    assert!(wait_for("[watch 1] done"), "the first build");
    assert!(function("one"));

    // a saved change is built, and the output is replaced
    fs::write(&main, "fn two() {}\n").unwrap();
    assert!(wait_for("[watch 2] done"), "the rebuild after a change");
    assert!(function("two") && !function("one"));

    // a mistake is reported and watching goes on
    fs::write(&main, "fn broken( {\n").unwrap();
    assert!(wait_for("[watch 3] failed"), "a failing rebuild is reported");
    assert!(child.try_wait().unwrap().is_none(), "still running after an error");
    fs::write(&main, "fn three() {}\n").unwrap();
    assert!(wait_for("[watch 4] done"), "the rebuild after the fix");
    assert!(function("three"));

    // a new module file counts as a change too
    fs::write(dir.join("src/extra.slab"), "pub fn x() {}\n").unwrap();
    assert!(wait_for("[watch 5] done"), "a new file");

    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slab_test_lists_tests_and_asks_for_the_eula_before_downloading_a_server() {
    let list = slab(&["test", example("tested").to_str().unwrap(), "--list"]);
    let out = String::from_utf8_lossy(&list.stdout);
    assert!(list.status.success(), "{}", String::from_utf8_lossy(&list.stderr));
    assert!(out.contains("guards_are_summoned_and_tagged") && out.contains("main.slab:"), "{out}");
    let filtered = slab(&["test", example("tested").to_str().unwrap(), "--list", "--filter", "dismissed"]);
    let out = String::from_utf8_lossy(&filtered.stdout);
    assert!(out.contains("guards_can_be_dismissed") && !out.contains("guards_are_summoned"), "{out}");

    // with an empty cache and no agreement, nothing is downloaded
    let cache = scratch("eula");
    fs::create_dir_all(&cache).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_slab")).args(["test", example("tested").to_str().unwrap()]).env("SLAB_CACHE_DIR", &cache).env_remove("SLAB_ACCEPT_EULA").env_remove("SLAB_SERVER_JAR").output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("Minecraft EULA") && err.contains("--accept-eula"), "{err}");
    assert!(!cache.join("mc").exists());
    let _ = fs::remove_dir_all(&cache);

    // a project without tests says so and succeeds
    let none = slab(&["test", example("hello").to_str().unwrap()]);
    assert!(none.status.success());
    assert!(String::from_utf8_lossy(&none.stdout).contains("no tests found"));
}

/// `examples/projects/tested` has a scenario that fails when it runs, so `slab test` passing on a
/// real server (`tools/verify_all.sh`) shows that it leaves scenarios alone.
#[test]
fn slab_test_leaves_scenarios_to_slab_bench() {
    let run = |args: &[&str]| {
        let o = slab(args);
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let tested = example("tested");
    let tested = tested.to_str().unwrap();
    let tests = run(&["test", tested, "--list"]);
    assert!(tests.contains("guards_are_summoned_and_tagged") && !tests.contains("never_run_by_slab_test"), "{tests}");
    let scenarios = run(&["bench", tested, "--list"]);
    assert!(scenarios.contains("never_run_by_slab_test") && scenarios.contains("main.slab:") && !scenarios.contains("guards_are_summoned"), "{scenarios}");
    // the second argument is a filter
    let bench = example("bench");
    let filtered = run(&["bench", bench.to_str().unwrap(), "zombies", "--list"]);
    assert!(filtered.contains("a_crowd_of_zombies") && !filtered.contains("sort_sixty"), "{filtered}");
    assert!(run(&["bench", example("hello").to_str().unwrap()]).contains("no scenarios found"));

    // with an empty cache and no agreement, nothing is downloaded
    let cache = scratch("bench-eula");
    fs::create_dir_all(&cache).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_slab")).args(["bench", bench.to_str().unwrap()]).env("SLAB_CACHE_DIR", &cache).env_remove("SLAB_ACCEPT_EULA").env_remove("SLAB_SERVER_JAR").output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("Minecraft EULA") && err.contains("--accept-eula"), "{err}");
    assert!(!cache.join("mc").exists());
    let _ = fs::remove_dir_all(&cache);

    let bad = |args: &[&str]| {
        let o = slab(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        String::from_utf8_lossy(&o.stderr).into_owned()
    };
    assert!(bad(&["bench", "--runs", "0"]).contains("--runs"));
    assert!(bad(&["bench", "--warmup", "x"]).contains("--warmup"));
    assert!(bad(&["bench", "a", "b", "c"]).contains("a path and a filter"));
    assert!(bad(&["bench", "--all", "--minecraft", "26.4"]).contains("--all"));
    assert!(bad(&["bench", "--hold"]).contains("unknown option"));
}

#[test]
fn slab_test_checks_its_options() {
    let bad = |args: &[&str]| {
        let o = slab(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        String::from_utf8_lossy(&o.stderr).into_owned()
    };
    assert!(bad(&["test", "--seed", "x"]).contains("--seed"));
    assert!(bad(&["test", "--port", "80"]).contains("1024"));
    assert!(bad(&["test", "--timeout", "0"]).contains("--timeout"));
    assert!(bad(&["test", "--bogus"]).contains("unknown option"));
}

#[test]
fn slab_mods_reads_jars_and_the_checks_use_them() {
    let dir = std::env::temp_dir().join(format!("slab-mods-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_slab")).args(args).current_dir(&dir).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr))
    };
    fs::write(dir.join("Slab.toml"), "[project]\nname = \"t\"\nminecraft = [\"1.21.1\", \"26.4\"]\n").unwrap();
    // a stored zip with two empty files, as a jar
    fs::create_dir_all(dir.join("mods")).unwrap();
    let mut pack = slab::datapack::DataPack::new("x");
    let id = |s: &str| slab::datapack::ResourceLocation::parse(s).unwrap();
    pack.add_resource("enchantment", id("create:capacity"), slab::datapack::Json::object::<String>([])).unwrap();
    pack.add_resource("tags/item", id("create:gears"), slab::datapack::Json::object::<String>([])).unwrap();
    pack.write_zip(&dir.join("mods/create.jar")).unwrap();
    assert!(run(&["mods", "mods"]).1.contains("--minecraft 1.21.1"), "it has to be told the version");
    assert!(run(&["mods", "nowhere", "--minecraft", "1.21.1"]).1.contains("there is no file or folder nowhere"));
    let (ok, out) = run(&["mods", "mods", "--minecraft", "1.21.1"]);
    assert!(ok && out.contains("2 ids from 1 jar, for Minecraft 1.21.1"), "{out}");
    let main = |body: &str| fs::write(dir.join("src/main.slab"), format!("#[load]\nfn boot() {{ #[minecraft(\"1.21.1\")] {{ {body} }} }}\n")).unwrap();
    main("/enchant @a create:capacity; /clear @a #create:gears;");
    assert!(run(&["check"]).0, "{}", run(&["check"]).1);
    main("/enchant @a create:capacty;");
    assert!(run(&["check"]).1.contains("did you mean `create:capacity`?"), "{}", run(&["check"]).1);
    let _ = fs::remove_dir_all(&dir);
}
