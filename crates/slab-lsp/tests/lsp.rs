//! End-to-end tests for the language server's analysis: they drive the *real* compiler on
//! the repo's own examples plus throwaway projects in a temp dir.

use std::path::PathBuf;

use slab_lsp::lines::{Enc, LineIndex};
use slab_lsp::state::Workspace;
use slab_lsp::{analysis, completion, state, symbols, tokens};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn examples() -> PathBuf {
    repo().join("examples")
}

/// A temp project directory, removed on drop (like the compiler's own project tests).
struct Dir(std::path::PathBuf);

impl Dir {
    fn new(tag: &str, files: &[(&str, &str)]) -> Dir {
        let dir = std::env::temp_dir().join(format!("slab-lsp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MAIN: &str = "import std::print;\nimport util;\n\nstruct Point { x: int, y: int }\n\nglobal ticks: int = 0;\n\n#[load]\nfn boot() {\n    let p = Point { x: 0, y: 1 };\n    print(f\"booted {p.x}\");\n    ticks = util::clamp(ticks, 0, 100);\n}\n";
const UTIL: &str = "pub fn clamp(x: int, lo: int, hi: int) -> int {\n    if x < lo { return lo; }\n    if x > hi { return hi; }\n    return x;\n}\n";

fn file_uri(path: &std::path::Path) -> String {
    state::path_to_uri(path)
}

#[test]
fn project_diagnostics_and_symbols() {
    let d = Dir::new("sym", &[("main.slab", MAIN), ("util.slab", UTIL)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let publishes = ws.open(&uri, MAIN, 1);
    assert_eq!(publishes.len(), 1);
    assert!(publishes[0].diagnostics.is_empty(), "clean project: {:?}", publishes[0].diagnostics.iter().map(|x| x.message.clone()).collect::<Vec<_>>());

    let (state, _doc, module) = ws.locate(&uri).expect("located");
    assert_eq!(module, Some(0));
    let symbols = symbols::document_symbols(state, module.unwrap(), Enc::Utf16);
    let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["print", "util", "Point", "ticks", "boot"]);
    let boot = symbols.iter().find(|s| s.name == "boot").unwrap();
    assert_eq!(boot.kind, 12);
    assert_eq!(boot.detail.as_deref(), Some("#[load] fn boot()"));
}

#[test]
fn diagnostics_follow_edits_and_clears() {
    let d = Dir::new("edits", &[("main.slab", "import util;\n"), ("util.slab", "pub fn f() {}")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("util.slab"));
    let publishes = ws.open(&uri, "pub fn f() {}", 1);
    assert!(publishes[0].diagnostics.is_empty());

    // a broken edit: a type error is reported (valid syntax, wrong types)
    let broken = "pub fn f() -> str { return \"s\"; }\nfn g() -> int { return \"no\"; }\n";
    let publishes = ws.change(&uri, broken, 2);
    let msgs: Vec<&str> = publishes[0].diagnostics.iter().map(|x| x.message.as_str()).collect();
    assert!(msgs.iter().any(|m| m.contains("mismatched types")), "{msgs:?}");

    // fixed again: publishes is empty and clears the document
    let publishes = ws.change(&uri, "pub fn f() {}", 3);
    assert!(publishes[0].diagnostics.is_empty(), "{:?}", publishes[0].diagnostics);
}

#[test]
fn goto_definition_across_modules() {
    let d = Dir::new("xmod", &[("main.slab", MAIN), ("util.slab", UTIL)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    ws.open(&uri, MAIN, 1);

    let text = MAIN;
    // find `util::clamp`'s `clamp` in MAIN
    let at = text.find("util::clamp").unwrap() + "util::".len();
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let module = module.unwrap();
    let def = state.goto_definition(module, at).expect("resolves");
    let target_file = def.file_idx;
    let target_name = state.sources.files[target_file].name.clone();
    let target_text = state.sources.files[target_file].text.clone();
    assert!(target_name.ends_with("util.slab"));
    let range = LineIndex::new(&target_text).position(&target_text, def.span.start as usize, Enc::Utf8);
    assert_eq!((range.line, range.character), (0, 7), "the `clamp` declaration in util.slab (after `pub fn `)");

    // a local: `p` in `let p = Point { .. }`
    let at = text.find("p.x").unwrap();
    let def = state.goto_definition(module, at).expect("resolves");
    assert_eq!(def.file_idx, state.modules[module].file_idx);
    let line = LineIndex::new(text).position(text, def.span.start as usize, Enc::Utf8);
    assert_eq!(line.line, 9, "the `let p` line");

    // a type name: `Point` in the literal
    let at = text.find("Point {").unwrap();
    state.goto_definition(module, at).expect("resolves");
}

#[test]
fn enums_have_symbols_hover_and_definitions() {
    let text = "/// A shape.\nenum Shape { Dot, Line(int, int) }\n\nfn make() -> Shape {\n    let x: Option<int> = Some(1);\n    print(x);\n    return Shape::Line(1, 2);\n}\n";
    let main = format!("import std::print;\n{text}");
    let d = Dir::new("enums", &[("main.slab", &main)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let publishes = ws.open(&uri, &main, 1);
    assert!(publishes[0].diagnostics.is_empty(), "{:?}", publishes[0].diagnostics.iter().map(|x| x.message.clone()).collect::<Vec<_>>());
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let module = module.unwrap();
    // the outline lists the enum (SymbolKind 10)
    let symbols = symbols::document_symbols(state, module, Enc::Utf16);
    assert!(symbols.iter().any(|s| s.name == "Shape" && s.kind == 10), "{:?}", symbols.iter().map(|s| (&s.name, s.kind)).collect::<Vec<_>>());
    // hover on a variant, and on a variant of the prelude's Option
    let at = main.find("Shape::Line").unwrap() + "Shape::".len();
    let hover = state.hover(module, at).expect("hover");
    assert!(hover.contains("Shape::Line(int, int)") && hover.contains("variant 1"), "{hover}");
    let at = main.find("Some(1)").unwrap() + 1;
    let hover = state.hover(module, at).expect("hover");
    assert!(hover.contains("Option::Some(T)") && hover.contains("enum Option<T>"), "{hover}");
    // go to definition of a variant lands on its enum
    let def = state.goto_definition(module, main.find("Shape::Line").unwrap() + "Shape::".len()).expect("resolves");
    assert_eq!(state.sources.files[def.file_idx].text[def.span.start as usize..def.span.end as usize].to_owned(), "Shape");
}

#[test]
fn methods_have_symbols_hover_definitions_and_completion() {
    let main = "import std::print;\nstruct P { x: int }\n\nimpl P {\n    /// The x coordinate.\n    fn get(self) -> int { return self.x; }\n    fn add(self, k: int) -> int { return self.x + k; }\n}\n\nfn f(p: P) {\n    let o = Some(1);\n    print(p.get());\n    print(o.unwrap());\n    print(p.);\n}\n";
    let d = Dir::new("methods", &[("main.slab", main)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    ws.open(&uri, main, 1);
    // the file does not parse while `p.` is unfinished: check the other features on a complete one
    let good = main.replace("    print(p.);\n", "");
    let publishes = ws.change(&uri, &good, 2);
    assert!(publishes[0].diagnostics.is_empty(), "{:?}", publishes[0].diagnostics.iter().map(|x| x.message.clone()).collect::<Vec<_>>());
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let module = module.unwrap();
    let symbols = symbols::document_symbols(state, module, Enc::Utf16);
    let imp = symbols.iter().find(|s| s.name == "impl P").expect("the impl block is in the outline");
    assert_eq!(imp.children.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["get", "add"]);
    // hover on a method call: its signature and docs; on a built-in method: the std declaration
    let at = good.find("p.get()").unwrap() + 2;
    let hover = state.hover(module, at).expect("hover");
    assert!(hover.contains("fn get(self) -> int") && hover.contains("The x coordinate."), "{hover}");
    let at = good.find("o.unwrap()").unwrap() + 2;
    let hover = state.hover(module, at).expect("hover");
    assert!(hover.contains("fn unwrap(self) -> T") && hover.contains("in `std`"), "{hover}");
    // go to definition lands on the method name, in the user's file or in std.slab
    let def = state.goto_definition(module, good.find("p.get()").unwrap() + 2).expect("resolves");
    assert_eq!(&state.sources.files[def.file_idx].text[def.span.start as usize..def.span.end as usize], "get");
    assert_eq!(state.sources.files[def.file_idx].name, state.sources.files[state.modules[module].file_idx].name);
    let def = state.goto_definition(module, good.find("o.unwrap()").unwrap() + 2).expect("resolves");
    assert!(state.sources.files[def.file_idx].name.ends_with("std.slab"));
    // completion after `p.` offers fields and the methods
    ws.change(&uri, main, 3);
    let at = main.find("print(p.);").unwrap() + "print(p.".len();
    let items = completion::completions(&ws, &uri, at).unwrap();
    for want in ["x", "get", "add"] {
        assert!(items.iter().any(|i| i.label == want), "{want} in {:?}", items.iter().map(|i| i.label.clone()).collect::<Vec<_>>());
    }
    let add = items.iter().find(|i| i.label == "add").unwrap();
    assert_eq!(add.insert.as_deref(), Some("add(${1:k})"));
}

#[test]
fn go_to_definition_opens_the_standard_library_source() {
    let d = Dir::new("stddef", &[("main.slab", MAIN), ("util.slab", UTIL)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    ws.open(&uri, MAIN, 1);
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let module = module.unwrap();
    // `print(` is declared in the embedded std.slab, whose file is the cache copy
    let at = MAIN.find("print(").unwrap();
    let def = state.goto_definition(module, at + 1).expect("resolves");
    let path = &state.sources.files[def.file_idx].name;
    assert!(path.ends_with("std.slab"), "{path}");
    let text = &state.sources.files[def.file_idx].text;
    assert_eq!(&text[def.span.start as usize..def.span.end as usize], "print");
    // the server writes the embedded sources where that path points
    slab::stdlib::write_cache().expect("cache dir");
    assert!(std::fs::read_to_string(path).is_ok_and(|t| &t == text), "{path}");
}

#[test]
fn an_opened_standard_library_file_is_not_checked_as_a_project() {
    let d = Dir::new("stdopen", &[("main.slab", MAIN), ("util.slab", UTIL)]);
    let mut ws = Workspace::default();
    let main_uri = file_uri(&d.0.join("main.slab"));
    ws.open(&main_uri, MAIN, 1);
    // ctrl+click on `print` opens the cache copy of std.slab
    slab::stdlib::write_cache().expect("cache dir");
    let std_path = slab::stdlib::cache_dir().join("std.slab");
    let std_text = std::fs::read_to_string(&std_path).unwrap();
    assert!(slab::stdlib::is_cache_path(&std_path) && !slab::stdlib::is_cache_path(&d.0.join("main.slab")));
    let std_uri = file_uri(&std_path);
    let publishes = ws.open(&std_uri, &std_text, 1);
    // no "`#[intrinsic]` is only for the standard library" and friends
    assert!(publishes.iter().all(|p| p.diagnostics.is_empty()), "{:?}", publishes.iter().flat_map(|p| p.diagnostics.iter().map(|d| d.message.clone())).collect::<Vec<_>>());
    // hover and go-to-definition still work inside it
    let (state, _doc, module) = ws.locate(&std_uri).expect("found through the project that loaded it");
    let module = module.unwrap();
    let at = std_text.find("pub fn print").unwrap() + "pub fn ".len();
    let hover = state.hover(module, at).expect("hover in std.slab");
    assert!(hover.contains("fn print(value: any)"), "{hover}");
    // edits to the project keep working with it open, and closing it is clean
    let again = ws.change(&main_uri, MAIN, 2);
    assert!(again.iter().all(|p| p.diagnostics.is_empty()));
    let closed = ws.close(&std_uri);
    assert!(closed.iter().all(|p| p.diagnostics.is_empty()));
    assert!(ws.locate(&main_uri).is_some());
}

#[test]
fn dot_completion_on_an_entity_offers_its_methods_not_unrelated_fields() {
    let d = Dir::new("entdot", &[("main.slab", "")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let src = "import game::*;\nstruct Other { pos: int }\nfn f(e: Entity) {\n    let n = e.position();\n    e.\n}\n";
    ws.open(&uri, src, 1);
    let at = src.find("e.\n").unwrap() + 2;
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "position" && i.kind == 2), "{items:?}");
    assert!(items.iter().any(|i| i.label == "position_near") && items.iter().any(|i| i.label == "selector"), "{items:?}");
    assert!(!items.iter().any(|i| i.label == "pos" && i.kind == 5), "fields of unrelated structs are not offered: {items:?}");
    // the same while a prefix is typed and rejected
    let typed = "import game::*;\nstruct Other { pos: int }\nfn f(e: Entity) {\n    e.pos\n}\n";
    ws.change(&uri, typed, 2);
    let at = typed.find("e.pos").unwrap() + 2;
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "position"), "{items:?}");
}

#[test]
fn hover_shows_signatures_and_builtins() {
    let d = Dir::new("hover", &[("main.slab", MAIN), ("util.slab", UTIL)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    ws.open(&uri, MAIN, 1);
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let module = module.unwrap();

    // a standard-library function: its declaration and docs, written in slab
    let at = MAIN.find("print(").unwrap();
    let hover = state.hover(module, at + 1).expect("hover");
    assert!(hover.contains("fn print(value: any)") && hover.contains("in `std`") && hover.contains("tellraw"), "{hover}");

    // a user function
    let at = MAIN.find("util::clamp").unwrap() + "util::".len();
    let hover = state.hover(module, at).expect("hover");
    assert!(hover.contains("fn clamp(x: int, lo: int, hi: int) -> int"), "{hover}");
    assert!(hover.contains("module `util`"), "{hover}");

    // a struct field
    let at = MAIN.find("p.x").unwrap() + 2;
    let hover = state.hover(module, at).expect("hover");
    assert!(hover.contains("x: int"), "{hover}");
    assert!(hover.contains("Point"), "{hover}");

    // a local with its inferred type
    let at = MAIN.find("let p").unwrap() + 4;
    let hover = state.hover(module, at).expect("hover");
    assert!(hover.contains("let p"), "{hover}");

    // `f"booted {p.x}"` hole content still resolves: the `x` inside the hole is a field
    let at = MAIN.find("{p.x}").unwrap() + 3;
    let hover = state.hover(module, at).expect("hover");
    assert!(hover.contains("x: int"), "{hover}");
}

#[test]
fn semantic_tokens_classify() {
    let src = "import std::print;\nimport game::effect;\nimport util;\n\n#[load]\nfn boot() {\n    let s = \"a\\\"b\";\n    print(f\"x {s}\");\n    as @a at @s {\n        effect::give(@s, \"minecraft:speed\", 10s);\n    }\n    util::clamp(0, 0, 1);\n}\n";
    let file = slab::diag::SourceFile::new("t.slab", src);
    let program = slab::syntax::parse(&file.text).expect("parses");
    let toks = tokens::document_tokens(&file.text, &program);
    let tok_at = |find: &str, delta: usize| -> Option<tokens::ST> {
        let start = src.find(find)? + delta;
        toks.iter().find(|t| t.start == start).map(|t| t.ty)
    };
    assert_eq!(tok_at("import", 0), Some(tokens::ST::Keyword));
    assert_eq!(tok_at("load", 0), Some(tokens::ST::Decorator));
    assert_eq!(tok_at("boot", 0), Some(tokens::ST::Function));
    assert_eq!(tok_at("\"a", 0), Some(tokens::ST::Str));
    assert_eq!(tok_at("@a", 0), None, "selectors stay with the TextMate grammar");
    assert_eq!(tok_at("10s", 0), Some(tokens::ST::Number));
    let builtin_start = src.find("effect::give").unwrap();
    let t = toks.iter().find(|t| t.start == builtin_start).expect("effect head");
    assert_eq!(t.ty, tokens::ST::Namespace);
    let give = toks.iter().find(|t| t.start == builtin_start + "effect::".len()).unwrap();
    assert_eq!(give.ty, tokens::ST::Function);
    // f-string: the hole's identifier is a variable token with the right text
    let hole_start = src.find("f\"").unwrap() + "f\"x {".len();
    let t = toks.iter().find(|t| t.start == hole_start).unwrap();
    assert_eq!(&src[t.start..t.start + t.len], "s");
    assert_eq!(t.ty, tokens::ST::Var);
}

#[test]
fn completion_modes() {
    let d = Dir::new("toknone", &[("main.slab", MAIN), ("util.slab", UTIL)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    ws.open(&uri, MAIN, 1);

    // plain: keywords + builtins + items
    let items = completion::completions(&ws, &uri, MAIN.len()).unwrap();
    assert!(items.iter().any(|i| i.label == "fn" && i.kind == 14));
    assert!(items.iter().any(|i| i.label == "std" && i.kind == 9), "built-in module heads are offered");
    assert!(items.iter().any(|i| i.label == "boot" && i.kind == 3));

    // after `.` on a struct: fields
    let src = "import std::print;\nstruct Point { x: int, y: int }\n#[load]\nfn boot() {\n    let p = Point { x: 0, y: 0 };\n    print(p.x);\n}\n";
    let publishes = ws.change(&uri, src, 2);
    assert!(publishes[0].diagnostics.is_empty(), "{:?}", publishes[0].diagnostics.iter().map(|x| x.message.clone()).collect::<Vec<_>>());
    let at = src.find("p.x").unwrap() + 2; // right after the dot
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "y" && i.kind == 5), "{items:?}");

    // after `::` on an imported module: its public items
    let publishes = ws.change(&uri, MAIN, 3);
    assert!(publishes[0].diagnostics.is_empty());
    let at = MAIN.find("util::clamp").unwrap() + "util::".len();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "clamp" && i.kind == 3), "{items:?}");

    // the standard library is made of modules: a full path, and an imported alias
    let src = "import game::effect;\nfn f() {\n    game::\n    effect::\n    std::\n}\n";
    ws.change(&uri, src, 4);
    let at = src.find("game::").unwrap() + "game::".len();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "summon" && i.kind == 3 && i.detail.as_deref().is_some_and(|d| d.starts_with("fn summon(kind: str"))), "{items:?}");
    assert!(items.iter().any(|i| i.label == "Entity" && i.kind == 22) && items.iter().any(|i| i.label == "tag" && i.kind == 9), "{items:?}");
    let at = src.find("effect::\n").unwrap() + "effect::".len();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "give") && items.iter().any(|i| i.label == "clear"), "{items:?}");
    let at = src.find("std::").unwrap() + "std::".len();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "print"), "{items:?}");
}

#[test]
fn tolerant_analysis_keeps_working_under_errors() {
    let d = Dir::new("plain", &[("main.slab", MAIN), ("util.slab", UTIL)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    // a type error mid-file: diagnostics arrive, hover still knows the builtin
    let broken = "import std::print;\nimport util;\nfn f() {\n    print(util::clamp(\"a\", 0, 1));\n}\n";
    let publishes = ws.open(&uri, broken, 1);
    assert!(publishes[0].diagnostics.iter().any(|x| x.message.contains("mismatched types")));
    let (_, doc, module) = ws.locate(&uri).unwrap();
    let at = broken.find("print(").unwrap() + 1;
    let hover = ws.project(&crate::state::root_for(&doc.path).0).and_then(|s| s.hover(module.unwrap(), at)).expect("hover still works");
    assert!(hover.contains("fn print(value: any)"), "{hover}");
}

#[test]
fn standalone_files_check_without_main_slab() {
    let d = Dir::new("fields", &[("loose.slab", "fn f() -> int { return 1; }\nfn g() -> int { return \"s\"; }\n")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("loose.slab"));
    let publishes = ws.open(&uri, "fn g() -> str { return 1; }", 1);
    assert!(publishes[0].diagnostics.iter().any(|x| x.message.contains("mismatched types")));
}

#[test]
fn line_positions_round_trip_on_the_examples() {
    for file in [examples().join("projects/e2e/src/main.slab"), examples().join("projects/e2e/src/mathx.slab")] {
        let text = std::fs::read_to_string(&file).unwrap();
        let idx = LineIndex::new(&text);
        let p = idx.position(&text, text.len() / 2, Enc::Utf8);
        let back = idx.offset(&text, p, Enc::Utf8).unwrap();
        assert!(back >= text.len() / 2 - 4 && back <= text.len() / 2 + 4);
    }
}

#[test]
fn the_examples_parse_and_the_e2e_project_checks() {
    let e2e = examples().join("projects/e2e/src/main.slab");
    let mut ws = Workspace::default();
    let uri = file_uri(&e2e);
    let text = std::fs::read_to_string(&e2e).unwrap();
    let publishes = ws.open(&uri, &text, 1);
    let messages: Vec<String> = publishes.iter().flat_map(|p| p.diagnostics.iter().map(|d| d.message.clone())).collect();
    assert!(messages.is_empty(), "{messages:?}");
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let symbols = symbols::document_symbols(state, module.unwrap(), Enc::Utf16);
    assert!(!symbols.is_empty());
    // and analysis at every identifier position never panics
    let (state, doc, module) = ws.locate(&uri).unwrap();
    let module = module.unwrap();
    let mut hits = Vec::new();
    analysis::each_ident(&state.modules[module].program, &mut hits);
    for h in hits {
        let _ = state.hover(module, (h.span.start as usize + h.span.end as usize) / 2);
        let _ = state.goto_definition(module, (h.span.start as usize + h.span.end as usize) / 2);
        let _ = completion::completions(&ws, &uri, h.span.end as usize);
        let _ = doc;
    }
}

#[test]
fn hover_shows_doc_comments() {
    // on the declaration, on a call of it, on a global, and the file's //! doc on the module
    let text = "//! Utilities.\n\n/// Adds one.\n/// (and only that)\nfn add1(a: int) -> int {\n    return a + 1;\n}\n\n/// a counter\nglobal count: int = 0;\n\nfn main() {\n    let n = add1(1);\n    count += n;\n}\n";
    let d = Dir::new("docs", &[("main.slab", text)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    ws.open(&uri, text, 1);

    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let module = module.unwrap();

    // on the declaration
    let at = text.find("add1").unwrap();
    let hover = state.hover(module, at).unwrap();
    assert!(hover.contains("Adds one."), "{hover}");
    assert!(hover.contains("(and only that)"), "{hover}");

    // on a call of it
    let at = text.find("add1(1)").unwrap();
    let hover = state.hover(module, at).unwrap();
    assert!(hover.contains("Adds one."), "{hover}");

    // on a use of the documented global
    let at = text.find("count += n").unwrap();
    let hover = state.hover(module, at).unwrap();
    assert!(hover.contains("a counter"), "{hover}");

    // the module doc: another file whose//!-documented module is imported
    let d2 = Dir::new("docs-mod", &[
        ("main.slab", "import other;\n\nfn go() {\n    other::helper();\n}\n"),
        ("other.slab", "//! A module of its own.\n\npub fn helper() {}\n"),
    ]);
    let mut ws2 = Workspace::default();
    let uri3 = file_uri(&d2.0.join("main.slab"));
    ws2.open(&uri3, "import other;\n\nfn go() {\n    other::helper();\n}\n", 1);
    let (state2, _doc2, module2) = ws2.locate(&uri3).unwrap();
    let at = "import other;\n\nfn go() {\n    other::helper();\n}\n".find("other::helper").unwrap();
    let hover = state2.hover(module2.unwrap(), at).unwrap();
    assert!(hover.contains("A module of its own."), "{hover}");
}
#[test]
fn several_syntax_errors_are_published_and_completion_survives_them() {
    let d = Dir::new("manyerr", &[("main.slab", "")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let src = "import std::print;\nstruct Point { x: int, y: int }\n\nfn first() {\n    let a = ;\n    print(1\n}\n\nfn second(p: Point) {\n    let q = 5\n    print(p.);\n    let z = (;\n}\n";
    let publishes = ws.open(&uri, src, 1);
    let msgs: Vec<&str> = publishes[0].diagnostics.iter().map(|x| x.message.as_str()).collect();
    assert!(msgs.len() >= 3, "several errors at once, got {msgs:?}");

    // completion after the dot still lists the fields of `p`
    let at = src.find("p.)").unwrap() + 2;
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "x" && i.kind == 5) && items.iter().any(|i| i.label == "y"), "{items:?}");
    // plain completion still offers keywords and the items of the file
    let at = src.find("let q").unwrap();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "let") && items.iter().any(|i| i.label == "Point"), "{items:?}");
    // parameters and earlier lets are offered with their types, even in a function with errors
    let at = src.find("let z").unwrap();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "p" && i.kind == 6 && i.detail.as_deref().is_some_and(|d| d.ends_with("p: Point"))), "{items:?}");
    assert!(items.iter().any(|i| i.label == "q" && i.kind == 6), "{items:?}");
}

#[test]
fn hover_explains_keywords_attributes_and_literals() {
    let d = Dir::new("helphover", &[("main.slab", "")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let src = "import game::*;\n#[every(2s)]\nfn f() {\n    as @a at @s {\n        tp(@s, ~ ~1 ~);\n    }\n}\n";
    ws.open(&uri, src, 1);
    let (_, doc, module) = ws.locate(&uri).unwrap();
    let state = ws.project(&crate::state::root_for(&doc.path).0).unwrap();
    let hover = |needle: &str, extra: usize| state.hover(module.unwrap(), src.find(needle).unwrap() + extra).unwrap_or_default();
    assert!(hover("fn f", 0).contains("Declares a function"));
    assert!(hover("every", 0).contains("every N ticks"));
    assert!(hover("2s", 0).contains("40 ticks"), "{}", hover("2s", 0));
    assert!(hover("as @a", 0).contains("execute as"));
    assert!(hover("@a", 0).contains("all players"));
    assert!(hover("~ ~1", 0).contains("relative"));
}

#[test]
fn a_constant_in_a_pattern_leads_to_its_declaration() {
    let main = "import codes;\nconst STOP: int = 3;\nfn f(n: int) -> int { return match n { STOP => 1, codes::GO => 2, _ => 0 }; }\n";
    let d = Dir::new("constpat", &[("main.slab", main), ("codes.slab", "pub const GO: int = 4;\n")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    ws.open(&uri, main, 1);
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let module = module.unwrap();
    for name in ["STOP =>", "GO =>"] {
        let at = main.find(name).unwrap() + 1;
        let hover = state.hover(module, at).expect("hover");
        assert!(hover.contains("const") && hover.contains("int"), "{name}: {hover}");
        assert!(state.goto_definition(module, at).is_some(), "{name}");
    }
}

#[test]
fn completion_of_list_and_string_methods() {
    let d = Dir::new("collcomp", &[("main.slab", "")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let mut labels = |line: &str| {
        let src = format!("fn f() {{\n    let mut xs = [1];\n    let s = \"a\";\n    {line}\n}}\n");
        ws.open(&uri, &src, 1);
        completion::completions(&ws, &uri, src.find(line).unwrap() + line.len()).unwrap().into_iter().map(|i| i.label).collect::<Vec<_>>()
    };
    assert_eq!(labels("xs."), ["push", "pop", "remove", "insert", "extend", "len"]);
    assert_eq!(labels("s."), ["len", "parse_int"]);
}

#[test]
fn completion_after_a_type_name_lists_variants_and_functions() {
    let d = Dir::new("typecomp", &[("main.slab", "")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let src = "enum Shape { Dot, Line(int, int) }\nimpl Shape {\n    fn origin() -> Shape { return Shape::Dot; }\n    fn len(self) -> int { return 0; }\n}\nfn f() {\n    let a = Shape::\n    let b = Option::\n}\n";
    ws.open(&uri, src, 1);
    let at = src.find("Shape::\n").unwrap() + "Shape::".len();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "Dot" && i.kind == 20), "{items:?}");
    assert!(items.iter().any(|i| i.label == "Line" && i.detail.as_deref() == Some("Shape::Line(int, int)")), "{items:?}");
    assert!(items.iter().any(|i| i.label == "origin" && i.kind == 2) && items.iter().any(|i| i.label == "len"), "{items:?}");
    let at = src.find("Option::").unwrap() + "Option::".len();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "Some") && items.iter().any(|i| i.label == "unwrap"), "{items:?}");
}

#[test]
fn signature_help_follows_the_argument_under_the_cursor() {
    let d = Dir::new("sighelp", &[("main.slab", MAIN), ("util.slab", UTIL)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let src = "import util;\nimport game::*;\nstruct P { x: int }\nimpl P {\n    fn add(self, k: int, m: int) -> int { return self.x + k; }\n}\nfn f(p: P) {\n    util::clamp(1, \n    summon(\"minecraft:cow\", ~, \n    p.add(1, (2 + 3), \n}\n";
    ws.open(&uri, src, 1);
    let at = |needle: &str| src.find(needle).unwrap() + needle.len();
    let sig = slab_lsp::signature::signature_help(&ws, &uri, at("util::clamp(1, ")).expect("clamp");
    assert!(sig.label.starts_with("fn clamp(x: int, lo: int, hi: int)"), "{}", sig.label);
    assert_eq!(sig.active, 1);
    assert_eq!(&sig.label[sig.params[1].0..sig.params[1].1], "lo: int");
    let sig = slab_lsp::signature::signature_help(&ws, &uri, at("summon(\"minecraft:cow\", ~, ")).expect("summon");
    assert!(sig.label.starts_with("fn summon(kind: str") && sig.active == 2, "{} {}", sig.label, sig.active);
    // a method: `self` is not counted, nested parentheses do not add arguments
    let sig = slab_lsp::signature::signature_help(&ws, &uri, at("p.add(1, (2 + 3), ")).expect("add");
    assert_eq!((sig.params.len(), sig.active), (2, 1), "{} {}", sig.label, sig.active);
    assert!(slab_lsp::signature::signature_help(&ws, &uri, at("struct P")).is_none());
}

#[test]
fn selectors_complete_and_explain_their_options() {
    let d = Dir::new("selopts", &[("main.slab", "")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let src = "import game::*;\nobjective kills = \"playerKillCount\";\nfn f() {\n    kill(@e[type=zombie, dis\n    kill(@a[sort=\n    kill(@a[scores={ki\n    kill(@e[distance=..10]);\n}\n";
    ws.open(&uri, src, 1);
    let at = |needle: &str| src.find(needle).unwrap() + needle.len();
    let items = completion::completions(&ws, &uri, at("zombie, dis")).unwrap();
    assert!(items.iter().any(|i| i.label == "distance" && i.insert.as_deref() == Some("distance=..${1:10}")), "{items:?}");
    assert!(items.iter().any(|i| i.label == "tag"), "repeatable options stay");
    assert!(!items.iter().any(|i| i.label == "fn" || i.label == "kill"), "only options are offered inside the brackets");
    let items = completion::completions(&ws, &uri, at("@a[sort=")).unwrap();
    assert!(items.iter().any(|i| i.label == "furthest"), "{items:?}");
    let items = completion::completions(&ws, &uri, at("scores={ki")).unwrap();
    assert!(items.iter().any(|i| i.label == "kills" && i.kind == 6), "{items:?}");

    // hover, in a file whose selectors are closed
    let src = "import game::*;\nfn f() {\n    kill(@e[distance=..10]);\n    kill(@e);\n}\n";
    ws.change(&uri, src, 2);
    let (_, doc, module) = ws.locate(&uri).unwrap();
    let state = ws.project(&crate::state::root_for(&doc.path).0).unwrap();
    let h = state.hover(module.unwrap(), src.find("distance=..10").unwrap() + 3).unwrap();
    assert!(h.contains("Distance from where"), "{h}");
    let h = state.hover(module.unwrap(), src.find("@e)").unwrap()).unwrap();
    assert!(h.contains("all entities") && h.contains("`sort=") && h.contains("`scores="), "{h}");
}

#[test]
fn match_bindings_hover_and_complete() {
    let d = Dir::new("matchlsp", &[("main.slab", "")]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let src = "import std::print;\nfn f(o: Option<int>) {\n    match o {\n        Some(count) => print(count),\n        None => print(0),\n    }\n    if let Some(extra) = o { print(extra); }\n}\n";
    let publishes = ws.open(&uri, src, 1);
    assert!(publishes[0].diagnostics.is_empty(), "{:?}", publishes[0].diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>());
    let (_, doc, module) = ws.locate(&uri).unwrap();
    let state = ws.project(&slab_lsp::state::root_for(&doc.path).0).unwrap();
    let hover = |needle: &str, extra: usize| state.hover(module.unwrap(), src.find(needle).unwrap() + extra).unwrap_or_default();
    assert!(hover("print(count)", 6).contains("let count: int"), "{}", hover("print(count)", 6));
    assert!(hover("Some(count)", 7).contains("let count: int"));
    assert!(hover("match o", 0).contains("first arm whose pattern fits"));
    let at = src.find("print(extra)").unwrap();
    let items = completion::completions(&ws, &uri, at).unwrap();
    assert!(items.iter().any(|i| i.label == "extra" && i.kind == 6), "{items:?}");
}

#[test]
fn formatting_replaces_the_document_and_leaves_formatted_or_broken_code_alone() {
    let text = "fn  f(){\n  let x=1;\n}\n";
    let lines = LineIndex::new(text);
    let (range, new_text) = slab_lsp::format::edit(text, &lines, Enc::Utf16).expect("an edit");
    assert_eq!(new_text, "fn f() {\n    let x = 1;\n}\n");
    assert_eq!((range.start.line, range.start.character, range.end.line, range.end.character), (0, 0, 3, 0));
    assert!(slab_lsp::format::edit(&new_text, &LineIndex::new(&new_text), Enc::Utf16).is_none());
    assert!(slab_lsp::format::edit("fn f( {", &LineIndex::new("fn f( {"), Enc::Utf16).is_none());
}

#[test]
fn selectors_and_macros_check_cleanly_and_show_in_the_outline() {
    let text = "import std::*;\nimport game::*;\nselector near(r) = @e[distance=..$r];\nmacro heal(who, n) {\n    effect::give(who, \"minecraft:regeneration\", n);\n}\n#[load]\nfn boot() {\n    kill(near(5));\n    heal!(@s, 4);\n}\n";
    let d = Dir::new("reuse", &[("main.slab", text)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("main.slab"));
    let publishes = ws.open(&uri, text, 1);
    let messages: Vec<String> = publishes[0].diagnostics.iter().map(|x| x.message.clone()).collect();
    assert!(messages.is_empty(), "{messages:?}");
    let (state, _doc, module) = ws.locate(&uri).expect("located");
    let names: Vec<String> = symbols::document_symbols(state, module.unwrap(), Enc::Utf16).iter().map(|s| s.name.clone()).collect();
    assert!(names.contains(&"near".to_owned()) && names.contains(&"heal!".to_owned()) && names.contains(&"boot".to_owned()), "{names:?}");

    // a mistake in a macro call is reported on the call
    let bad = text.replace("heal!(@s, 4);", "heal!(@s);");
    let publishes = ws.change(&uri, &bad, 2);
    assert!(publishes[0].diagnostics.iter().any(|x| x.message.contains("macro `heal!` takes 2 arguments")), "{:?}", publishes[0].diagnostics.iter().map(|x| x.message.clone()).collect::<Vec<_>>());
}

#[test]
fn problems_of_every_listed_version_are_shown() {
    let main = "import game::*;\n#[load]\nfn boot() {\n    chill();\n    #[minecraft(\">=26.4\")] { frost(); }\n}\n#[minecraft(\">=26.4\")]\nfn chill() { say(\"brr\"); }\n#[minecraft(\">=26.4\")]\nfn frost() {}\n";
    let manifest = "[project]\nname = \"t\"\nminecraft = [\"26.3\", \"26.4\"]\n";
    let d = Dir::new("versions", &[("Slab.toml", manifest), ("src/main.slab", main)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("src/main.slab"));
    let found: Vec<String> = ws.open(&uri, main, 1).remove(0).diagnostics.into_iter().map(|d| d.message).collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("`chill` is not there in Minecraft 26.3"), "{found:?}");
    // hover works in code for one version, and on the attribute of an item and of a statement
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    let hover = |at: usize| state.hover(module.unwrap(), at).unwrap_or_default();
    assert!(hover(main.find("frost();").unwrap()).contains("fn frost()"));
    assert!(hover(main.find("minecraft(").unwrap()).contains("for those Minecraft versions"));
    assert!(hover(main.rfind("minecraft(").unwrap()).contains("for those Minecraft versions"));
}

#[test]
fn a_wrong_id_is_shown_while_editing() {
    let main = "import game::*;\n#[load]\nfn boot() {\n    summon(\"minecraft:cwo\", 0, 0, 0);\n    setblock(0, 0, 0, \"create:cogwheel\");\n}\n";
    let d = Dir::new("ids", &[("Slab.toml", "[project]\nname = \"t\"\nuses = [\"create\"]\n"), ("src/main.slab", main)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("src/main.slab"));
    let found: Vec<String> = ws.open(&uri, main, 1).remove(0).diagnostics.into_iter().map(|d| d.message).collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("there is no entity type `minecraft:cwo`"), "{found:?}");
}

#[test]
fn commands_are_checked_and_their_values_known() {
    let main = "import game::*;\n#[load]\nfn boot() {\n    let count = 3;\n    /give @a minecraft:dimond $(count);\n    /somemod do $(count);\n}\n";
    let d = Dir::new("slash", &[("Slab.toml", "[project]\nname = \"t\"\ncommands = [\"somemod\"]\n"), ("src/main.slab", main)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("src/main.slab"));
    let found = ws.open(&uri, main, 1).remove(0).diagnostics;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.contains("there is no item `minecraft:dimond`"), "{found:?}");
    assert_eq!((found[0].range.start.line, found[0].range.start.character, found[0].range.end.character), (4, 13, 29));
    let (state, _doc, module) = ws.locate(&uri).unwrap();
    assert!(state.hover(module.unwrap(), main.rfind("count").unwrap()).unwrap_or_default().contains("int"));
}

#[test]
fn commands_and_ids_are_completed() {
    let main = "import game::*;\nfn boot() {\n    /effect give @a spe\n    summon(\"cre\n    kill(@e[ty\n    kill(@e[type=zom\n    /kill @e[ty\n}\n";
    let d = Dir::new("complete", &[("Slab.toml", "[project]\nname = \"t\"\nminecraft = [\"26.3\", \"26.4\"]\n"), ("src/main.slab", main)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("src/main.slab"));
    ws.open(&uri, main, 1);
    let at = |typed: &str| {
        let end = main.find(typed).unwrap() + typed.len();
        completion::completions(&ws, &uri, end).unwrap_or_default().into_iter().map(|i| i.label).collect::<Vec<_>>()
    };
    let has = |typed: &str, want: &str| assert!(at(typed).iter().any(|l| l == want), "{typed}: {:?}", at(typed));
    has("/effect give @a spe", "minecraft:speed");
    has("summon(\"cre", "minecraft:creeper");
    has("    kill(@e[ty", "type");
    has("kill(@e[type=zom", "minecraft:zombie");
    has("/kill @e[ty", "type");
    assert!(!at("summon(\"cre").contains(&"fn".to_owned()));
}

#[test]
fn ids_of_mods_are_completed() {
    let main = "fn boot() {\n    /give @a cogw\n}\n";
    let d = Dir::new("mods", &[("Slab.toml", "[project]\nname = \"t\"\nminecraft = \"1.21.1\"\n"), ("mods-1.21.1.txt", "item create cogwheel shaft\n"), ("src/main.slab", main)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("src/main.slab"));
    ws.open(&uri, main, 1);
    let items = completion::completions(&ws, &uri, main.find("cogw").unwrap() + 4).unwrap();
    assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["create:cogwheel"]);
}

#[test]
fn included_files_are_checked_explained_and_completed() {
    let main = "global rom: list<int> = include_words!(\"data/rom.bin\");\nglobal b: list<int> = include_bytes!(\"data/no.bin\");\nfn f() -> int { return rom[1]; }\n";
    let d = Dir::new("include", &[("Slab.toml", "[project]\nname = \"p\"\n"), ("data/rom.bin", "abcdefgh"), ("data/deep/x", ""), ("src/main.slab", main)]);
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("src/main.slab"));
    let publishes = ws.open(&uri, main, 1);
    let msgs: Vec<&str> = publishes[0].diagnostics.iter().map(|x| x.message.as_str()).collect();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("cannot find the file `data/no.bin`"), "{msgs:?}");
    {
        let (state, _, module) = ws.locate(&uri).unwrap();
        let hover = state.hover(module.unwrap(), main.find("include_words").unwrap() + 3).expect("hover");
        assert!(hover.contains("4 in each number"), "{hover}");
    }
    let labels = |ws: &Workspace, text: &str| -> Vec<String> { completion::completions(ws, &uri, text.find('|').unwrap()).unwrap_or_default().into_iter().map(|i| i.label).collect() };
    for (typed, want) in [("data/", vec!["deep/", "rom.bin"]), ("data/deep/", vec!["x"]), ("", vec!["Slab.toml", "data/", "src/"]), ("../", vec![])] {
        let text = format!("global rom: list<int> = include_words!(\"{typed}|\");\n");
        ws.change(&uri, &text.replace('|', ""), 2);
        assert_eq!(labels(&ws, &text), want, "{typed}");
    }
    let text = "fn f() { let x = |; }\n";
    ws.change(&uri, &text.replace('|', ""), 3);
    assert!(labels(&ws, text).contains(&"include_str!".to_owned()));
}

#[test]
fn a_dependency_is_checked_and_leads_into_its_files() {
    let app = "import lib;\nimport lib::util;\n\n#[load]\nfn boot() {\n    let _n = lib::twice(util::LIMIT);\n}\n";
    let lib = "pub fn twice(x: int) -> int {\n    return x * 2;\n}\n";
    let util = "pub const LIMIT: int = 4;\n";
    let d = Dir::new(
        "deps",
        &[
            ("app/Slab.toml", "[project]\nname = \"app\"\n[dependencies]\nlib = { path = \"../lib\" }\n"),
            ("app/src/main.slab", app),
            ("lib/Slab.toml", "[project]\nname = \"lib\"\n"),
            ("lib/src/main.slab", lib),
            ("lib/src/util.slab", util),
        ],
    );
    let mut ws = Workspace::default();
    let uri = file_uri(&d.0.join("app/src/main.slab"));
    let publishes = ws.open(&uri, app, 1);
    assert_eq!(publishes.len(), 1);
    assert!(publishes[0].diagnostics.is_empty(), "{:?}", publishes[0].diagnostics.iter().map(|x| x.message.clone()).collect::<Vec<_>>());
    {
        let (state, _, module) = ws.locate(&uri).unwrap();
        let module = module.unwrap();
        let lands = |at: usize, file: &str, name: &str| {
            let def = state.goto_definition(module, at).unwrap_or_else(|| panic!("{name} resolves"));
            let f = &state.sources.files[def.file_idx];
            assert!(std::path::Path::new(&f.name).ends_with(file), "{name}: {}", f.name);
            if !name.is_empty() {
                assert_eq!(&f.text[def.span.start as usize..def.span.end as usize], name);
            }
        };
        lands(app.find("twice").unwrap(), "lib/src/main.slab", "twice");
        lands(app.find("LIMIT").unwrap(), "lib/src/util.slab", "LIMIT");
        lands(app.find("util;").unwrap(), "lib/src/util.slab", "");
        let hover = state.hover(module, app.find("twice").unwrap()).expect("hover");
        assert!(hover.contains("fn twice(x: int) -> int"), "{hover}");
    }
    // a file of the dependency is checked as a project of its own, and the app's diagnostics stay
    // with the app's files
    let lib_uri = file_uri(&d.0.join("lib/src/main.slab"));
    let publishes = ws.open(&lib_uri, lib, 1);
    assert!(publishes.iter().all(|p| p.diagnostics.is_empty()), "{publishes:?}");
    let broken = "pub fn twice(x: int) -> int {\n    return \"no\";\n}\n";
    let publishes = ws.change(&lib_uri, broken, 2);
    let on_lib: Vec<&state::Publish> = publishes.iter().filter(|p| p.uri == lib_uri).collect();
    assert_eq!(on_lib.len(), 1, "{publishes:?}");
    assert!(on_lib[0].diagnostics.iter().any(|x| x.message.contains("mismatched types")), "{publishes:?}");
    // the app sees the edited text too
    let publishes = ws.change(&uri, app, 2);
    let on_app: Vec<&state::Publish> = publishes.iter().filter(|p| p.uri == uri).collect();
    assert!(on_app.len() == 1 && on_app[0].diagnostics.is_empty(), "{publishes:?}");
    assert!(publishes.iter().all(|p| p.uri != lib_uri), "the app does not report on the library's file: {publishes:?}");
}
