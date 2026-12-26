//! `Slab.toml`, the file that describes a project the way `Cargo.toml` does:
//!
//! ```toml
//! [project]
//! name = "my_pack"            # required; also the default namespace (lowercased)
//! version = "0.1.0"
//! description = "Shown by /datapack list"
//! namespace = "my_pack"       # optional: when the pack's namespace differs from its name
//! minecraft = "26.4"          # the game version the pack is for, or a list: ["26.3", "26.4"] (default: the newest)
//! uses = ["create"]           # optional: mods and other packs whose ids the code names
//! commands = ["somemod"]      # optional: commands of mods the code uses
//!
//! [build]
//! abort-on-unwrap = false     # a failed unwrap() also runs `datapack disable`
//! pack-id = "file/my_pack"    # the pack that command disables
//! command = ["tools/make.sh"] # a program run before the build, without a shell (`build_command.rs`)
//! inputs = ["images"]         # run it again only when a file under these changed
//! include-pack = ["build/x.zip"] # data packs (folders or zips) whose files go into this one
//! task-budget = 30000         # commands a `task fn` may use per tick before it waits for the next
//! command-limit = 1000000     # raise the game's limit of commands per tick (see docs/lang/codegen.md)
//! optimize = "normal"         # or "none": copy small functions into their callers (inlining)
//!
//! [lint]
//! naming = "warn"             # "warn" (default) or "off": warn about names that break the conventions
//! own-storage = "warn"        # or "off": warn about a `run_command` that names the pack's own storage
//!
//! [test]
//! accept-eula = false         # true: you agree to the Minecraft EULA, so `slab test` may download the server
//! timeout = 60                # seconds one test may take
//! seed = 0                    # the world seed of the test server
//! strict-commands = false     # true: tests fail when a command whose result they ignore fails
//! memory = 1                  # gigabytes of memory for the test server
//!
//! [dependencies]
//! lua = { path = "../slab-lua" }   # another slab project, compiled into this pack (docs/lang/modules.md)
//! ```
//!
//! The source code lives in `src/`, and `src/main.slab` is the root module. Only the part of TOML
//! this needs is read: `[tables]`, and `key = "text" | true | false | 123 | ["text", ..] | { key = value, .. }`
//! with `#` comments. Anything else (an unknown key, a list over several lines) is an error, so a typo
//! cannot be silently ignored.

use std::path::{Path, PathBuf};

use crate::datapack::{ResourceLocation, Target};

pub const FILE: &str = "Slab.toml";
/// The directory of the source code, relative to `Slab.toml`.
pub const SOURCE_DIR: &str = "src";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub namespace: Option<String>,
    /// The game versions the project is for, as written; empty when it names none.
    pub minecraft: Vec<String>,
    /// The namespaces of mods and other packs whose ids the code may name, unchecked.
    pub uses: Vec<String>,
    /// Commands of mods the code uses, by their first word; what follows it is not checked.
    pub commands: Vec<String>,
    pub abort_on_unwrap: Option<bool>,
    pub pack_id: Option<String>,
    /// `[build] command`: a program and its arguments, run in the project folder before the build.
    pub build_command: Option<Vec<String>>,
    /// `[build] inputs`: run the command again only when a file under these changed (default: every build).
    pub build_inputs: Option<Vec<String>>,
    /// `[build] include-pack`: data packs, folders or zips, whose files are merged into the pack.
    pub include_pack: Vec<String>,
    pub command_limit: Option<i32>,
    pub task_budget: Option<i32>,
    /// `[build] optimize`: how much the compiler optimizes.
    pub optimize: Option<crate::optimize::Level>,
    /// `[lint] naming`: warn about names that break the conventions (default on).
    pub naming: Option<bool>,
    /// Warn about a `run_command` that names the pack's own storage (`[lint] own-storage`).
    pub own_storage: Option<bool>,
    /// `[test] accept-eula`: agree to the Minecraft EULA so `slab test` may download the server.
    pub accept_eula: Option<bool>,
    /// `[test] timeout`: seconds one test may take (default 60).
    pub test_timeout: Option<i32>,
    /// `[test] seed`: the world seed of the test server.
    pub test_seed: Option<i64>,
    /// `[test] strict-commands`: every test fails when a command whose result it ignores fails.
    pub test_strict: Option<bool>,
    /// `[test] memory`: gigabytes of memory for the test server (default 1).
    pub test_memory: Option<u32>,
    /// `[dependencies]`, in the order they are written.
    pub dependencies: Vec<Dependency>,
}

/// One line of `[dependencies]`: `lua = { path = "../slab-lua" }`.
#[derive(Clone, Debug, PartialEq)]
pub struct Dependency {
    /// The name the code imports it by: `import lua::vm;`.
    pub name: String,
    /// Its project folder as written, from the folder of this `Slab.toml`.
    pub path: String,
    /// The line of `Slab.toml` it is on, for messages.
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Str(String),
    Bool(bool),
    Int(i64),
    List(Vec<String>),
    /// `{ key = value, .. }` on one line.
    Table(Vec<(String, Value)>),
}

impl Value {
    fn kind(&self) -> &'static str {
        match self {
            Value::Str(_) => "a string",
            Value::Bool(_) => "true or false",
            Value::Int(_) => "a number",
            Value::List(_) => "a list",
            Value::Table(_) => "a table",
        }
    }
}

impl Manifest {
    /// Reads the text of a `Slab.toml`. Errors name the line.
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let mut m = Manifest::default();
        let mut table = String::new();
        let mut name: Option<String> = None;
        for (i, raw) in text.lines().enumerate() {
            let at = |msg: String| format!("{FILE}:{}: {msg}", i + 1);
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                let Some(t) = rest.strip_suffix(']') else { return Err(at("a table header ends with `]`".into())) };
                let t = t.trim();
                if let Some(name) = t.strip_prefix("dependencies.") {
                    return Err(at(format!("write the dependency on one line under `[dependencies]`: `{name} = {{ path = \"..\" }}`")));
                }
                if !matches!(t, "project" | "build" | "dependencies" | "lint" | "test") {
                    return Err(at(format!("unknown table `[{t}]` (the tables are `[project]`, `[build]`, `[dependencies]`, `[lint]` and `[test]`)")));
                }
                table = t.to_owned();
                continue;
            }
            let Some((key, value)) = line.split_once('=') else { return Err(at(format!("expected `key = value`, found `{line}`"))) };
            let key = key.trim();
            let value = parse_value(value.trim()).map_err(at)?;
            let want = |v: Value, kind: &str| -> Result<(), String> { if v.kind() == kind { Ok(()) } else { Err(at(format!("`{key}` must be {kind}, not {}", v.kind()))) } };
            match (table.as_str(), key) {
                ("project", "name") => {
                    want(value.clone(), "a string")?;
                    if let Value::Str(s) = value {
                        name = Some(s);
                    }
                }
                ("project", "version") | ("project", "description") | ("project", "namespace") | ("build", "pack-id") => {
                    want(value.clone(), "a string")?;
                    let Value::Str(s) = value else { unreachable!() };
                    match (table.as_str(), key) {
                        ("project", "version") => m.version = Some(s),
                        ("project", "description") => m.description = Some(s),
                        ("project", "namespace") => m.namespace = Some(s),
                        _ => m.pack_id = Some(s),
                    }
                }
                ("project", "minecraft") => {
                    let versions = match value {
                        Value::Str(s) => vec![s],
                        Value::List(l) => l,
                        other => return Err(at(format!("`minecraft` must be a version in quotes or a list of them, not {}", other.kind()))),
                    };
                    if versions.is_empty() {
                        return Err(at("`minecraft` lists no version (leave it out to build for the newest one)".into()));
                    }
                    let mut seen: Vec<Target> = Vec::new();
                    for v in &versions {
                        let t = Target::parse(v).map_err(at)?;
                        if seen.contains(&t) {
                            return Err(at(format!("`minecraft` lists {t} twice{}", if v == t.name { String::new() } else { format!(" (`{v}` reads the same packs as {t})") })));
                        }
                        seen.push(t);
                    }
                    m.minecraft = versions;
                }
                ("project", "uses") => {
                    let Value::List(names) = value else { return Err(at(format!("`uses` must be a list of names, such as [\"create\"], not {}", value.kind()))) };
                    for n in &names {
                        ResourceLocation::new(n, "x").map_err(|_| at(format!("`uses` holds namespaces, the part of an id before the `:`, and `{n}` is not one")))?;
                    }
                    m.uses = names;
                }
                ("project", "commands") => {
                    let Value::List(names) = value else { return Err(at(format!("`commands` must be a list of names, such as [\"somemod\"], not {}", value.kind()))) };
                    if let Some(bad) = names.iter().find(|n| n.is_empty() || n.contains([' ', '/'])) {
                        return Err(at(format!("`commands` holds the first word of each command, without `/`, and `{bad}` is not one")));
                    }
                    m.commands = names;
                }
                ("build", "command") => {
                    let Value::List(argv) = value else { return Err(at(format!("`command` must be a list such as [\"tools/make.sh\", \"out.zip\"], not {}: it runs without a shell, so each argument is a text of its own", value.kind()))) };
                    if argv.first().is_none_or(|p| p.trim().is_empty()) {
                        return Err(at("`command` needs a program: [\"tools/make.sh\"]".into()));
                    }
                    m.build_command = Some(argv);
                }
                ("build", "inputs") | ("build", "include-pack") => {
                    let Value::List(paths) = value else { return Err(at(format!("`{key}` must be a list of paths, such as [\"images\"], not {}", value.kind()))) };
                    for p in &paths {
                        project_path(p).map_err(|why| at(format!("`{key}` names `{p}`, {why}")))?;
                    }
                    if key == "inputs" { m.build_inputs = Some(paths) } else { m.include_pack = paths }
                }
                ("build", "command-limit") => {
                    let Value::Int(n) = value else { return Err(at(format!("`command-limit` must be a number, not {}", value.kind()))) };
                    // the game's own range for the rule is 0 and up; 0 would stop everything
                    if !(1..=i64::from(i32::MAX)).contains(&n) {
                        return Err(at("`command-limit` must be between 1 and 2147483647".into()));
                    }
                    m.command_limit = Some(n as i32);
                }
                ("build", "task-budget") => {
                    let Value::Int(n) = value else { return Err(at(format!("`task-budget` must be a number, not {}", value.kind()))) };
                    if !(100..=i64::from(i32::MAX)).contains(&n) {
                        return Err(at("`task-budget` must be between 100 and 2147483647 commands per tick".into()));
                    }
                    m.task_budget = Some(n as i32);
                }
                ("build", "abort-on-unwrap") => {
                    want(value.clone(), "true or false")?;
                    let Value::Bool(b) = value else { unreachable!() };
                    m.abort_on_unwrap = Some(b);
                }
                ("build", "optimize") => {
                    let Value::Str(level) = value else { return Err(at(format!("`optimize` must be \"none\" or \"normal\", not {}", value.kind()))) };
                    m.optimize = Some(crate::optimize::Level::parse(&level).map_err(|e| at(format!("`optimize`: {e}")))?);
                }
                ("test", "accept-eula") => {
                    want(value.clone(), "true or false")?;
                    let Value::Bool(b) = value else { unreachable!() };
                    m.accept_eula = Some(b);
                }
                ("test", "strict-commands") => {
                    want(value.clone(), "true or false")?;
                    let Value::Bool(b) = value else { unreachable!() };
                    m.test_strict = Some(b);
                }
                ("test", "seed") => {
                    let Value::Int(n) = value else { return Err(at(format!("`seed` must be a number, not {}", value.kind()))) };
                    m.test_seed = Some(n);
                }
                ("test", "memory") => {
                    let Value::Int(n) = value else { return Err(at(format!("`memory` must be a number of gigabytes, not {}", value.kind()))) };
                    if !(1..=64).contains(&n) {
                        return Err(at("`memory` must be between 1 and 64 gigabytes".into()));
                    }
                    m.test_memory = Some(n as u32);
                }
                ("test", "timeout") => {
                    let Value::Int(n) = value else { return Err(at(format!("`timeout` must be a number, not {}", value.kind()))) };
                    if !(1..=3600).contains(&n) {
                        return Err(at("`timeout` must be between 1 and 3600 seconds".into()));
                    }
                    m.test_timeout = Some(n as i32);
                }
                ("lint", "naming") => {
                    want(value.clone(), "a string")?;
                    let Value::Str(s) = value else { unreachable!() };
                    m.naming = Some(match s.as_str() {
                        "warn" => true,
                        "off" => false,
                        _ => return Err(at(format!("`naming` must be \"warn\" or \"off\", not \"{s}\""))),
                    });
                }
                ("lint", "own-storage") => {
                    want(value.clone(), "a string")?;
                    let Value::Str(s) = value else { unreachable!() };
                    m.own_storage = Some(match s.as_str() {
                        "warn" => true,
                        "off" => false,
                        _ => return Err(at(format!("`own-storage` must be \"warn\" or \"off\", not \"{s}\""))),
                    });
                }
                ("dependencies", name) => {
                    let dep = dependency(name, value, i + 1).map_err(at)?;
                    if m.dependencies.iter().any(|d| d.name == dep.name) {
                        return Err(at(format!("the dependency `{name}` is listed twice")));
                    }
                    m.dependencies.push(dep);
                }
                ("", _) => return Err(at(format!("`{key}` must be inside a table such as `[project]`"))),
                (t, k) => return Err(at(format!("unknown key `{k}` in `[{t}]`"))),
            }
        }
        if m.build_inputs.is_some() && m.build_command.is_none() {
            return Err(format!("{FILE}: `inputs` says when to run the `command` of `[build]`, and there is none"));
        }
        m.name = name.ok_or_else(|| format!("{FILE}: `[project]` needs a `name`"))?;
        if m.name.trim().is_empty() {
            return Err(format!("{FILE}: `name` is empty"));
        }
        Ok(m)
    }

    /// The pack's namespace: `namespace`, else the name with every character that is not a
    /// letter or digit turned into `_`.
    pub fn namespace(&self) -> String {
        match &self.namespace {
            Some(ns) => ns.clone(),
            None => sanitize(&self.name),
        }
    }
}

/// A path of `[build]`: in the project folder, where it starts, and written with `/`.
fn project_path(p: &str) -> Result<(), String> {
    if p.is_empty() {
        return Err("an empty path".into());
    }
    if p.contains('\\') {
        return Err(format!("write `{}`: `/` works on every system", p.replace('\\', "/")));
    }
    if !Path::new(p).components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        return Err("which is not in the project: the paths start at the project folder".into());
    }
    Ok(())
}

/// `My-Cool Game` -> `my_cool_game`.
pub fn sanitize(name: &str) -> String {
    let ns: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    if ns.is_empty() { "slab".to_owned() } else { ns }
}

/// Reads the `{ path = .. }` of the dependency `name`.
fn dependency(name: &str, value: Value, line: usize) -> Result<Dependency, String> {
    let module_like = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !module_like || crate::syntax::token::Kw::ALL.iter().any(|k| k.as_str() == name) {
        return Err(format!("`{name}` cannot be the name of a dependency: the code imports it as `import {name}::..;`, so it must be a name like `lua` (lowercase letters, digits and `_`)"));
    }
    if name == "main" || crate::stdlib::MODULES.iter().any(|m| m.name.split("::").next() == Some(name)) {
        return Err(format!("`{name}` cannot be the name of a dependency: `import {name}` already means {}", if name == "main" { "the root module" } else { "a module of the standard library" }));
    }
    let Value::Table(fields) = value else { return Err(format!("a dependency is a table such as `{name} = {{ path = \"../{name}\" }}`, not {}", value.kind())) };
    let mut path = None;
    for (key, value) in fields {
        match key.as_str() {
            "path" => {
                let Value::Str(p) = value else { return Err(format!("`path` must be a string, not {}", value.kind())) };
                if p.trim().is_empty() {
                    return Err("`path` is empty: it is the folder of the dependency's `Slab.toml`, such as \"../lua\"".into());
                }
                path = Some(p);
            }
            "link" => match value {
                Value::Str(s) if s == "static" => {}
                Value::Str(s) if s == "dynamic" => {
                    return Err(format!("`link = \"dynamic\"` (the dependency as a pack of its own) comes in a later version of slab; leave `link` out for now: `link = \"static\"`, the default, compiles `{name}` into this pack"));
                }
                other => return Err(format!("`link` is \"static\" (the default) or, in a later version, \"dynamic\", not {}", if let Value::Str(s) = &other { format!("\"{s}\"") } else { other.kind().to_owned() })),
            },
            "git" | "tag" | "branch" | "rev" => {
                return Err(format!("dependencies from git (`{key}`) come in a later version of slab; for now, clone `{name}` next to this project and use `path`"));
            }
            other => return Err(format!("unknown key `{other}` in the dependency `{name}` (it takes `path` and `link`)")),
        }
    }
    let Some(path) = path else { return Err(format!("the dependency `{name}` needs a `path`: `{name} = {{ path = \"../{name}\" }}`")) };
    Ok(Dependency { name: name.to_owned(), path, line })
}

fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match c {
            '\\' if in_str => escaped = !escaped,
            '"' if !escaped => in_str = !in_str,
            '#' if !in_str => return &line[..i],
            _ => escaped = false,
        }
        if c != '\\' {
            escaped = false;
        }
    }
    line
}

fn parse_value(v: &str) -> Result<Value, String> {
    let (value, rest) = read_value(v, false)?;
    if !rest.is_empty() {
        let what = match value {
            Value::Str(_) => "the string",
            Value::List(_) => "the list",
            Value::Table(_) => "the table",
            _ => "the value",
        };
        return Err(format!("unexpected `{rest}` after {what}"));
    }
    Ok(value)
}

/// Reads the value at the start of `v`, and gives what follows it. Inside a table a bare value
/// ends at `,` or `}`; elsewhere it is the whole rest of the line.
fn read_value(v: &str, in_table: bool) -> Result<(Value, &str), String> {
    if v.starts_with('"') {
        let (text, rest) = parse_string(v)?;
        return Ok((Value::Str(text), rest));
    }
    if let Some(mut rest) = v.strip_prefix('[').map(str::trim) {
        let mut items = Vec::new();
        while !rest.starts_with(']') {
            if !rest.starts_with('"') {
                return Err(if rest.is_empty() { "the list is not closed (it must be on one line)".into() } else { format!("a list holds text in \"quotes\", found `{rest}`") });
            }
            let (text, after) = parse_string(rest)?;
            items.push(text);
            rest = match after.strip_prefix(',') {
                Some(r) => r.trim(),
                None if after.is_empty() || after.starts_with(']') => after,
                None => return Err(format!("expected `,` or `]` in the list, found `{after}`")),
            };
        }
        return Ok((Value::List(items), rest[1..].trim()));
    }
    if let Some(rest) = v.strip_prefix('{') {
        return read_table(rest.trim());
    }
    let end = if in_table { v.find([',', '}']).unwrap_or(v.len()) } else { v.len() };
    let (word, rest) = (v[..end].trim(), &v[end..]);
    let value = match word {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "" => return Err("expected a value after `=`".into()),
        _ => word.parse::<i64>().map(Value::Int).map_err(|_| format!("cannot read the value `{word}` (text goes in \"quotes\")"))?,
    };
    Ok((value, rest))
}

/// Reads `key = value, ..}` (after the `{` of an inline table), and gives what follows the `}`.
fn read_table(mut rest: &str) -> Result<(Value, &str), String> {
    let mut fields: Vec<(String, Value)> = Vec::new();
    loop {
        if let Some(after) = rest.strip_prefix('}') {
            return Ok((Value::Table(fields), after.trim()));
        }
        if rest.is_empty() {
            return Err("the table is not closed (`{ .. }` must be on one line)".into());
        }
        let key_end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len());
        let key = &rest[..key_end];
        if key.is_empty() {
            return Err(format!("expected `key = value` in the table, found `{rest}`"));
        }
        let Some(after) = rest[key_end..].trim_start().strip_prefix('=') else { return Err(format!("expected `=` after `{key}` in the table")) };
        if fields.iter().any(|(k, _)| k == key) {
            return Err(format!("`{key}` is in the table twice"));
        }
        let (value, after) = read_value(after.trim(), true)?;
        if matches!(value, Value::Table(_)) {
            return Err(format!("`{key}` holds a table, and a table inside a table is not supported"));
        }
        fields.push((key.to_owned(), value));
        let after = after.trim();
        rest = match after.strip_prefix(',') {
            Some(r) => r.trim(),
            None if after.is_empty() || after.starts_with('}') => after,
            None => return Err(format!("expected `,` or `}}` in the table, found `{after}`")),
        };
    }
}

/// Reads the `"text"` at the start of `v`, and gives what follows it.
fn parse_string(v: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = v.strip_prefix('"').unwrap_or(v).chars();
    loop {
        match chars.next() {
            None => return Err("the string is not closed".into()),
            Some('"') => break,
            Some('\\') => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                other => return Err(format!("unknown escape `\\{}`", other.map(String::from).unwrap_or_default())),
            },
            Some(c) => out.push(c),
        }
    }
    Ok((out, chars.as_str().trim()))
}

/// The directory with a `Slab.toml`, searching `start` and then its parents (like Cargo).
pub fn find_dir(start: &Path) -> Option<PathBuf> {
    let start = crate::project::resolve(start);
    let mut dir = if start.is_dir() { start } else { start.parent()?.to_path_buf() };
    loop {
        if dir.join(FILE).is_file() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// Reads `<dir>/Slab.toml`.
pub fn load(dir: &Path) -> Result<Manifest, String> {
    let path = dir.join(FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Manifest::parse(&text).map_err(|m| format!("{}: {m}", path.display()))
}

/// The `Slab.toml` template `slab new` writes.
pub fn template(name: &str) -> String {
    format!("[project]\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"\"\nminecraft = \"{}\"\n\n[build]\n# abort-on-unwrap = true\n", Target::LATEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fields() {
        let m = Manifest::parse("# a pack\n[project]\nname = \"My Pack\"  # the name\nversion = \"1.2.3\"\ndescription = \"say \\\"hi\\\" # not a comment\"\n\n[build]\nabort-on-unwrap = true\npack-id = \"file/x\"\n").unwrap();
        assert_eq!(m.name, "My Pack");
        assert_eq!(m.namespace(), "my_pack");
        assert_eq!(m.version.as_deref(), Some("1.2.3"));
        assert_eq!(m.description.as_deref(), Some("say \"hi\" # not a comment"));
        assert_eq!((m.abort_on_unwrap, m.pack_id.as_deref()), (Some(true), Some("file/x")));
        assert_eq!(Manifest::parse("[project]\nname = \"a\"\n[lint]\nnaming = \"off\"\n").unwrap().naming, Some(false));
        let m = Manifest::parse("[project]\nname = \"a\"\n[build]\ncommand-limit = 1000000\n").unwrap();
        assert_eq!(m.command_limit, Some(1_000_000));
        let m = Manifest::parse("[project]\nname = \"a\"\nnamespace = \"custom\"\nminecraft = \"26.2\"\n").unwrap();
        assert_eq!(m.namespace(), "custom");
        assert_eq!(Manifest::parse("[project]\nname = \"a\"\nuses = [\"create\", \"farmers-delight\"]\n").unwrap().uses, ["create", "farmers-delight"]);
        assert_eq!(Manifest::parse("[project]\nname = \"a\"\ncommands = [\"somemod\"]\n").unwrap().commands, ["somemod"]);
        assert!(Manifest::parse("[project]\nname = \"a\"\ncommands = [\"/somemod\"]\n").unwrap_err().contains("without `/`"));
        assert!(Manifest::parse("[project]\nname = \"a\"\nuses = [\"create:cogwheel\"]\n").unwrap_err().contains("the part of an id before the `:`"));
        assert_eq!(m.minecraft, ["26.2"]);
        let list = |v: &str| Manifest::parse(&format!("[project]\nname = \"a\"\nminecraft = {v}\n"));
        assert_eq!(list("[\"26.3\", \"26.4\"]  # both").unwrap().minecraft, ["26.3", "26.4"]);
        assert_eq!(list("[ \"26.4\", ]").unwrap().minecraft, ["26.4"]);
        for (bad, why) in [("[]", "lists no version"), ("[\"26.3\"", "not closed"), ("[26.3]", "in \"quotes\""), ("[\"26.3\" \"26.4\"]", "expected `,`"), ("[\"26.4\", \"26.4.1\"]", "lists 26.4 twice"), ("[\"26.4\"] x", "after the list"), ("26", "must be a version in quotes"), ("\"1.20.1\"", "unsupported Minecraft version")] {
            let e = list(bad).unwrap_err();
            assert!(e.contains(why) && e.contains("Slab.toml:3"), "{bad}: {e}");
        }
    }

    #[test]
    fn mistakes_name_the_line() {
        let err = |t: &str| Manifest::parse(t).unwrap_err();
        assert!(err("[project]\nversion = \"1\"\n").contains("needs a `name`"));
        assert!(err("[project]\nname = \"a\"\nnmae = \"b\"\n").contains("Slab.toml:3: unknown key `nmae` in `[project]`"));
        assert!(err("[package]\n").contains("unknown table `[package]`"));
        assert!(err("name = \"a\"\n").contains("must be inside a table"));
        assert!(err("[project]\nname = 5\n").contains("`name` must be a string, not a number"));
        assert!(err("[build]\nabort-on-unwrap = \"yes\"\n[project]\nname=\"a\"").contains("must be true or false"));
        assert!(err("[project]\nname = \"a\n").contains("not closed"));
        assert!(err("[project]\nname = [\"a\"]\n").contains("`name` must be a string, not a list"));
        assert!(err("[project\n").contains("ends with `]`"));
        assert!(err("[lint]\nnaming = \"loud\"\n[project]\nname=\"a\"").contains("must be \"warn\" or \"off\""));
        assert!(err("[build]\ncommand-limit = 0\n[project]\nname=\"a\"").contains("between 1 and 2147483647"));
        assert!(err("[build]\ncommand-limit = \"big\"\n[project]\nname=\"a\"").contains("must be a number"));
    }

    #[test]
    fn build_commands() {
        let m = Manifest::parse("[project]\nname = \"a\"\n[build]\ncommand = [\"tools/make_fast.sh\", \"build/fast.zip\"]\ninputs = [\"images\", \"tools\"]\ninclude-pack = [\"build/fast.zip\", \"./packs/extra\"]\n").unwrap();
        assert_eq!(m.build_command.as_deref(), Some(&["tools/make_fast.sh".to_owned(), "build/fast.zip".to_owned()][..]));
        assert_eq!(m.build_inputs.as_deref(), Some(&["images".to_owned(), "tools".to_owned()][..]));
        assert_eq!(m.include_pack, ["build/fast.zip", "./packs/extra"]);
        let plain = Manifest::parse("[project]\nname = \"a\"\n").unwrap();
        assert_eq!((plain.build_command, plain.build_inputs, plain.include_pack.len()), (None, None, 0));
        // `inputs = []`: run once, then only when the command or a pack it makes changes
        assert_eq!(Manifest::parse("[project]\nname = \"a\"\n[build]\ncommand = [\"x\"]\ninputs = []\n").unwrap().build_inputs, Some(Vec::new()));
        let err = |build: &str| Manifest::parse(&format!("[project]\nname = \"a\"\n[build]\n{build}\n")).unwrap_err();
        for (bad, why) in [
            ("command = \"tools/make.sh x\"", "Slab.toml:4: `command` must be a list such as"),
            ("command = []", "`command` needs a program"),
            ("command = [\"\"]", "`command` needs a program"),
            ("command = [\"x\"]\ninputs = \"images\"", "`inputs` must be a list of paths"),
            ("command = [\"x\"]\ninputs = [\"../other\"]", "`inputs` names `../other`, which is not in the project"),
            ("include-pack = [\"/tmp/x.zip\"]", "`include-pack` names `/tmp/x.zip`, which is not in the project"),
            ("include-pack = [\"build\\\\x.zip\"]", "write `build/x.zip`"),
            ("include-pack = [\"\"]", "an empty path"),
            ("inputs = [\"images\"]", "`inputs` says when to run the `command` of `[build]`, and there is none"),
        ] {
            let e = err(bad);
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn reads_dependencies_as_inline_tables() {
        let m = Manifest::parse("[project]\nname = \"app\"\n\n[dependencies]\nlua = { path = \"../slab-lua\" }  # the interpreter\nmy_lib={path=\"libs/a # b\",link=\"static\"}\nlast = { path = \"x\", }\n").unwrap();
        let deps: Vec<(&str, &str, usize)> = m.dependencies.iter().map(|d| (d.name.as_str(), d.path.as_str(), d.line)).collect();
        assert_eq!(deps, [("lua", "../slab-lua", 5), ("my_lib", "libs/a # b", 6), ("last", "x", 7)]);
        assert!(Manifest::parse("[project]\nname = \"a\"\n[dependencies]\n").unwrap().dependencies.is_empty());
        // a table is a value of its own kind everywhere else
        assert!(Manifest::parse("[project]\nname = { path = \"x\" }\n").unwrap_err().contains("`name` must be a string, not a table"));
    }

    #[test]
    fn dependency_mistakes_name_the_line() {
        let dep = |v: &str| Manifest::parse(&format!("[project]\nname = \"a\"\n[dependencies]\n{v}\n")).unwrap_err();
        for (bad, why) in [
            ("lua = \"../lua\"", "a dependency is a table such as `lua = { path = \"../lua\" }`, not a string"),
            ("lua = {}", "needs a `path`"),
            ("lua = { path = \"\" }", "`path` is empty"),
            ("lua = { path = 5 }", "`path` must be a string, not a number"),
            ("lua = { path = \"x\", pth = \"y\" }", "unknown key `pth` in the dependency `lua`"),
            ("lua = { path = \"x\", path = \"y\" }", "`path` is in the table twice"),
            ("lua = { path = \"x\" link = \"static\" }", "expected `,` or `}`"),
            ("lua = { path = \"x\"", "not closed"),
            ("lua = { path = \"x\" } extra", "after the table"),
            ("lua = { path = { a = 1 } }", "a table inside a table"),
            ("lua = { = \"x\" }", "expected `key = value`"),
            ("lua = { path \"x\" }", "expected `=` after `path`"),
            ("lua = { path = \"x\", link = \"dynamic\" }", "comes in a later version of slab"),
            ("lua = { path = \"x\", link = \"shared\" }", "`link` is \"static\" (the default)"),
            ("lua = { git = \"https://example.com/lua\", tag = \"v1\" }", "dependencies from git (`git`) come in a later version"),
            ("lua = { path = \"x\", tag = \"v1\" }", "dependencies from git (`tag`)"),
            ("slab-lua = { path = \"x\" }", "cannot be the name of a dependency"),
            ("Lua = { path = \"x\" }", "cannot be the name of a dependency"),
            ("fn = { path = \"x\" }", "cannot be the name of a dependency"),
            ("game = { path = \"x\" }", "a module of the standard library"),
            ("main = { path = \"x\" }", "the root module"),
            ("lua = { path = \"a\" }\nlua = { path = \"b\" }", "listed twice"),
        ] {
            let e = dep(bad);
            let line = if why == "listed twice" { "Slab.toml:5" } else { "Slab.toml:4" };
            assert!(e.contains(why) && e.contains(line), "{bad}: {e}");
        }
        assert!(Manifest::parse("[project]\nname = \"a\"\n[dependencies.lua]\npath = \"x\"\n").unwrap_err().contains("write the dependency on one line under `[dependencies]`: `lua = { path = \"..\" }`"));
        assert!(Manifest::parse("[deps]\n").unwrap_err().contains("`[dependencies]`"));
    }
}
