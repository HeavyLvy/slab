//! Completion: what could be typed at the cursor. Commands and ids are in `command.rs`. Else three modes — after `::` (module items
//! and module paths, built-in modules included), after `.` (struct fields, list/string methods) and
//! plain (keywords, builtins, project items). Plus type names after `: `.

use std::path::Path;

use slab::syntax::ast::IncludeKind;
use slab::sema::hir::ExprKind as HirKind;
use slab::sema::ty::Ty;
use slab::syntax::token::Tok;

use crate::analysis::hir_ctx_at;
use crate::defs::{Def, DefKind};
use crate::resolve::Item;
use crate::state::{ProjectState, Workspace};

/// Completion for one position. `None` when there is nothing sensible (e.g. inside a string).
pub fn completions(ws: &Workspace, uri: &str, offset: usize) -> Option<Vec<Item>> {
    let (state, doc, module) = ws.locate(uri)?;
    let module = module?;
    // the options of a selector are the same in a command; its `type=` is an id
    if let Some(items) = crate::command::items(state, &doc.text, offset) {
        let options = crate::selector::completions(state, module, &doc.text, offset).filter(|o| !o.is_empty());
        return Some(options.unwrap_or(items));
    }
    if inside_string(&doc.text, offset) {
        return include_paths(&doc.path, &doc.text, offset);
    }
    let before = &doc.text[..offset.min(doc.text.len())];
    if let Some(items) = crate::selector::completions(state, module, &doc.text, offset) {
        return Some(items);
    }
    if before.ends_with("::") {
        let chain = resolve_aliases(state, &doc.text, chain_before(before, before.len() - 2));
        return module_items(state, module, &chain);
    }
    if before.ends_with('.') {
        // `a..b` is a range, not a member access
        let is_range = before.strip_suffix('.').is_some_and(|b| b.ends_with('.'));
        if !is_range {
            let items = member_items(ws, uri, module, offset).or_else(|| any_fields(state));
            return items;
        }
    }
    if before.ends_with(':') {
        return type_items(state, module);
    }
    plain_items(state, module, offset)
}

/// Which module chains to offer after `::`: deeper module names, plus the target module's items.
fn module_items(state: &ProjectState, module: usize, chain: &[String]) -> Option<Vec<Item>> {
    let prefix = if chain.is_empty() { String::new() } else { format!("{}::", chain.join("::")) };
    let mut out = Vec::new();
    for name in project_module_names(state) {
        if let Some(tail) = name.strip_prefix(&prefix)
            && !tail.is_empty()
            && !tail.contains("::")
            && tail != "main"
        {
            out.push(Item { label: tail.to_owned(), kind: 9, detail: Some(format!("module `{name}`")), docs: None, insert: None, replace: None });
        }
    }
    if let Some(target) = module_index(state, &chain.join("::")) {
        let only_pub = target != module;
        for def in state.modules[target].defs.defs().iter().filter(|d| d.kind != DefKind::Import) {
            if only_pub && !def.public {
                continue;
            }
            out.push(Item { label: def.name.clone(), kind: item_kind(def), detail: Some(def.detail.clone()), docs: def.docs.clone(), insert: None, replace: None });
        }
    }
    if chain.len() == 1 {
        out.extend(type_members(state, module, &chain[0]));
    }
    dedupe(&mut out);
    Some(out)
}

/// After `Type::`: the variants of an enum and the functions of its `impl` blocks.
fn type_members(state: &ProjectState, module: usize, ty: &str) -> Vec<Item> {
    let mut out = Vec::new();
    let method_prefix = format!("{ty}::");
    for m in &state.modules {
        let visible = |d: &Def| m.name == state.modules[module].name || d.public;
        for def in m.defs.defs() {
            if def.kind == DefKind::Enum && def.name == ty && visible(def) {
                for (name, written) in &def.variants {
                    out.push(Item { label: name.clone(), kind: 20, detail: Some(format!("{ty}::{written}")), docs: None, insert: None, replace: None });
                }
            }
            if let Some(name) = def.name.strip_prefix(&method_prefix)
                && def.kind == DefKind::Fn
            {
                out.push(Item { label: name.to_owned(), kind: 2, detail: Some(def.detail.clone()), docs: def.docs.clone(), insert: None, replace: None });
            }
        }
    }
    out
}

/// Type names after ` : `.
fn type_items(state: &ProjectState, module: usize) -> Option<Vec<Item>> {
    let mut out = vec![
        Item { label: "int".into(), kind: 14, detail: None, docs: None, insert: None, replace: None },
        Item { label: "bool".into(), kind: 14, detail: None, docs: None, insert: None, replace: None },
        Item { label: "str".into(), kind: 14, detail: None, docs: None, insert: None, replace: None },
        Item { label: "list<T>".into(), kind: 14, detail: None, docs: None, insert: Some("list<${1:int}>".to_owned()), replace: None },
        Item { label: "game::Entity".into(), kind: 22, detail: Some("a reference to one entity".into()), docs: None, insert: None, replace: None },
    ];
    for m in &state.modules {
        for def in m.defs.defs().iter().filter(|d| matches!(d.kind, DefKind::Struct | DefKind::Enum)) {
            if m.name != state.modules[module].name && !def.public {
                continue;
            }
            out.push(Item { label: def.name.clone(), kind: 22, detail: Some(def.detail.clone()), docs: None, insert: None, replace: None });
        }
    }
    dedupe(&mut out);
    Some(out)
}

/// Keywords, builtins and the project's items (pub ones when they live in other modules).
fn plain_items(state: &ProjectState, module: usize, offset: usize) -> Option<Vec<Item>> {
    use slab::syntax::token::Kw;
    let mut out: Vec<Item> = Kw::ALL.iter().map(|k| Item { label: k.as_str().to_owned(), kind: 14, detail: None, docs: None, insert: None, replace: None }).collect();
    for kind in IncludeKind::ALL {
        let name = kind.name();
        out.push(Item { label: format!("{name}!"), kind: 3, detail: Some("a file of the project".into()), docs: Some(crate::help::include(kind)), insert: Some(format!("{name}!(\"$1\")")), replace: None });
    }
    // module heads; the functions themselves are offered after `std::` / `game::`
    for m in ["std", "game"] {
        out.push(Item { label: m.into(), kind: 9, detail: Some("built-in module".into()), docs: None, insert: None, replace: None });
    }
    for m in &state.modules {
        for def in m.defs.defs().iter() {
            // methods (`Type::name`) are offered after `Type::` or a `.`, not on their own
            if def.kind == DefKind::Import || def.name.contains("::") {
                continue;
            }
            if m.name != state.modules[module].name && !def.public {
                continue;
            }
            out.push(Item { label: def.name.clone(), kind: item_kind(def), detail: Some(def.detail.clone()), docs: def.docs.clone(), insert: None, replace: None });
        }
    }
    if let Some(hir) = &state.hir {
        for (name, ty, mutable) in crate::analysis::locals_before(hir, module, offset) {
            let detail = format!("{}{name}: {ty}", if mutable { "let mut " } else { "let " });
            out.insert(0, Item { label: name, kind: 6, detail: Some(detail), docs: None, insert: None, replace: None });
        }
    }
    dedupe(&mut out);
    Some(out)
}

/// Expands a module alias at the start of a `::` chain: after `import game::tag;` the chain
/// `tag` stands for `game::tag`, and after `import game::*;` too. Reads the import lines from the
/// text, because the file being typed in rarely parses.
pub(crate) fn resolve_aliases(state: &ProjectState, text: &str, chain: Vec<String>) -> Vec<String> {
    let Some(head) = chain.first() else { return chain };
    if module_index(state, &chain.join("::")).is_some() {
        return chain;
    }
    for line in text.lines() {
        let Some(import) = line.trim().strip_prefix("import ") else { continue };
        let import = import.trim().trim_end_matches(';').trim();
        if import.contains('{') {
            continue;
        }
        let (path, alias) = match import.split_once(" as ") {
            Some((p, a)) => (p.trim(), Some(a.trim())),
            None => (import, None),
        };
        let base = match path.strip_suffix("::*") {
            Some(parent) => {
                let sub = format!("{parent}::{head}");
                module_index(state, &sub).map(|_| sub)
            }
            None => (alias.or_else(|| path.rsplit("::").next()) == Some(head.as_str())).then(|| path.to_owned()),
        };
        if let Some(base) = base {
            let mut full: Vec<String> = base.split("::").map(str::to_owned).collect();
            full.extend(chain[1..].iter().cloned());
            if module_index(state, &full.join("::")).is_some() {
                return full;
            }
        }
    }
    chain
}

/// Fields and methods after `a.`: resolved through a repaired HIR when possible.
fn member_items(ws: &Workspace, uri: &str, module: usize, offset: usize) -> Option<Vec<Item>> {
    let dot = offset.checked_sub(1)?;
    let hir = ws.hir_with_replacement(uri, dot + 1, offset, "_x_")?;
    let ctx = hir_ctx_at(&hir, module, dot)?;
    let ty = match &ctx.expr.kind {
        HirKind::Field { base, .. } => &base.ty,
        _ => &ctx.expr.ty,
    };
    let names: Vec<String> = hir.structs.iter().map(|s| s.name.clone()).collect();
    let enums: Vec<String> = hir.enums.iter().map(|e| e.name.clone()).collect();
    let display = |t: &Ty| t.display(&names, &enums).to_string();
    let mut out = Vec::new();
    match ty {
        Ty::Struct(id) => {
            let s = hir.structs.get(id.0)?;
            let owner = &s.name;
            for (n, t) in &s.fields {
                out.push(Item { label: n.clone(), kind: 5, detail: Some(format!("field of `{owner}`: `{}`", display(t))), docs: None, insert: None, replace: None });
            }
        }
        Ty::List(t) => {
            let elem = display(t);
            out.push(method("push", "", &[&elem]));
            out.push(method("pop", &format!(" -> Option<{elem}>"), &[]));
            out.push(method("remove", &format!(" -> Option<{elem}>"), &["int"]));
            out.push(method("insert", "", &["int", &elem]));
            out.push(method("extend", "", &[&display(ty)]));
            out.push(method("len", " -> int", &[]));
        }
        Ty::Str => {
            out.push(method("len", " -> int", &[]));
            out.push(method("parse_int", " -> Option<int>", &[]));
        }
        Ty::Enum(..) => {}
        Ty::Entity => {}
        _ => return None,
    }
    // methods written in `impl` blocks (the receiver's type name prefixes their definitions)
    let type_name = match ty {
        Ty::Struct(id) => hir.structs.get(id.0).map(|s| s.name.clone()),
        Ty::Enum(id, _) => hir.enums.get(id.0).map(|e| e.name.clone()),
        Ty::Entity => Some("Entity".to_owned()),
        _ => None,
    };
    if let Some(type_name) = type_name {
        let prefix = format!("{type_name}::");
        // methods the checker found (the file being typed in often does not parse, so its own
        // definitions may be missing from the index)
        for f in &hir.fns {
            let Some(name) = f.name.strip_prefix(&prefix) else { continue };
            if f.params.first().is_none_or(|p| f.locals[p.0].name != "self") {
                continue;
            }
            let rest: Vec<String> = f.params.iter().skip(1).map(|p| f.locals[p.0].name.clone()).collect();
            let placeholders = rest.iter().enumerate().map(|(i, a)| format!("${{{}:{a}}}", i + 1)).collect::<Vec<_>>().join(", ");
            let args = f.params.iter().skip(1).map(|p| format!("{}: {}", f.locals[p.0].name, display(&f.locals[p.0].ty))).collect::<Vec<_>>().join(", ");
            let ret = if matches!(f.ret, Ty::Unit) { String::new() } else { format!(" -> {}", display(&f.ret)) };
            out.push(Item { label: name.to_owned(), kind: 2, detail: Some(format!("fn {name}(self{}{args}){ret}", if args.is_empty() { "" } else { ", " })), docs: None, insert: Some(format!("{name}({placeholders})")), replace: None });
        }
        for m in &ws.locate(uri)?.0.modules {
            for def in m.defs.defs() {
                let Some(name) = def.name.strip_prefix(&prefix) else { continue };
                if def.kind != DefKind::Fn || !def.detail.contains("(self") || out.iter().any(|i| i.label == name) {
                    continue;
                }
                let args = def.detail.split_once('(').and_then(|(_, r)| r.rsplit_once(')')).map_or("", |(a, _)| a);
                let rest: Vec<&str> = args.split(',').map(str::trim).skip(1).filter(|a| !a.is_empty()).collect();
                let placeholders = rest.iter().enumerate().map(|(i, a)| format!("${{{}:{}}}", i + 1, a.split(':').next().unwrap_or("x"))).collect::<Vec<_>>().join(", ");
                out.push(Item { label: name.to_owned(), kind: 2, detail: Some(def.detail.clone()), docs: def.docs.clone(), insert: Some(format!("{name}({placeholders})")), replace: None });
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Every struct's fields, when nothing better worked.
fn any_fields(state: &ProjectState) -> Option<Vec<Item>> {
    let mut out = Vec::new();
    for m in &state.modules {
        for def in m.defs.by_kind(DefKind::Struct) {
            for (n, t) in &def.fields {
                out.push(Item { label: n.clone(), kind: 5, detail: Some(format!("field of `{}`: `{t}`", def.name)), docs: None, insert: None, replace: None });
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn method(name: &str, ret: &str, args: &[&str]) -> Item {
    let placeholders = args
        .iter()
        .enumerate()
        .map(|(i, label)| format!("${{{}:{}}}", i + 1, label))
        .collect::<Vec<_>>()
        .join(", ");
    Item {
        label: name.to_owned(),
        kind: 2,
        detail: Some(format!("{name}({}){ret}", args.join(", "))),
        docs: None,
        insert: Some(format!("{name}({placeholders})")),
        replace: None,
    }
}

fn item_kind(def: &Def) -> u8 {
    match def.kind {
        DefKind::Fn => 3,
        DefKind::Global => 6,
        DefKind::Const => 21,
        DefKind::Struct => 22,
        DefKind::Enum => 13,
        DefKind::Impl => 7,
        DefKind::Objective => 10,
        DefKind::Import => 9,
    }
}

pub(crate) fn module_index(state: &ProjectState, name: &str) -> Option<usize> {
    state.modules.iter().position(|m| m.name == name)
}

/// Every module name of the project, plus modules on disk that nothing imports yet.
fn project_module_names(state: &ProjectState) -> Vec<String> {
    let mut out: Vec<String> = state.modules.iter().map(|m| m.name.clone()).collect();
    out.extend(fs_modules(&state.root));
    out.sort();
    out.dedup();
    out.retain(|n| n != "main");
    out
}

/// All `.slab` files under the project root, as dotted module names.
fn fs_modules(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("slab")
                && let Ok(rel) = path.strip_prefix(root)
            {
                let name = rel.with_extension("").components().filter_map(|c| c.as_os_str().to_str()).collect::<Vec<_>>().join("::");
                if !name.is_empty() {
                    out.push(name);
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn dedupe(items: &mut Vec<Item>) {
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| seen.insert(i.label.clone()));
}

/// The identifier chain ending at `at`: `util::clamp` -> ["util", "clamp"].
pub(crate) fn chain_before(text: &str, mut at: usize) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(seg) = ident_before(text, at) {
        out.insert(0, seg.content);
        let start = seg.start;
        if start >= 2 && &text[start - 2..start] == "::" {
            at = start - 2;
        } else {
            break;
        }
    }
    out
}

/// An identifier that ends just before `at`.
struct Ident {
    start: usize,
    content: String,
}

fn ident_before(text: &str, at: usize) -> Option<Ident> {
    let bytes = text.as_bytes();
    let mut end = at;
    while end > 0 && (bytes[end - 1].is_ascii_alphanumeric() || bytes[end - 1] == b'_') {
        end -= 1;
    }
    if end == at {
        return None;
    }
    Some(Ident { start: end, content: text[end..at].to_owned() })
}

/// The files and folders that can follow in the path of an `include_*!("..")`.
fn include_paths(source: &Path, text: &str, offset: usize) -> Option<Vec<Item>> {
    let before = text.get(..offset)?;
    let quote = before.rfind('"')?;
    let call = before[..quote].trim_end().strip_suffix('(')?.trim_end().strip_suffix('!')?;
    IncludeKind::ALL.into_iter().find(|k| call.ends_with(k.name()))?;
    let typed = &before[quote + 1..];
    // the same folder the compiler starts at, and nothing outside it
    let mut root = source.parent()?;
    while !root.join(slab::project::ROOT_FILE).is_file() {
        root = root.parent()?;
    }
    if typed.contains("..") || typed.starts_with('/') {
        return None;
    }
    let (folder, start) = typed.rfind('/').map_or(("", 0), |i| (&typed[..i], i + 1));
    let mut out: Vec<Item> = std::fs::read_dir(slab::project::project_dir(root).join(folder))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok().filter(|n| !n.starts_with('.'))?;
            let is_dir = entry.path().is_dir();
            // 17 file, 19 folder
            Some(Item { label: if is_dir { format!("{name}/") } else { name.clone() }, kind: if is_dir { 19 } else { 17 }, detail: None, docs: None, insert: None, replace: Some(((quote + 1 + start, offset), name)) })
        })
        .collect();
    out.sort_by(|a, b| a.label.cmp(&b.label));
    Some(out)
}

/// Whether `offset` lies inside a string or f-string token (completion offers nothing there).
pub(crate) fn inside_string(text: &str, offset: usize) -> bool {
    slab::syntax::lexer::lex_tolerant(text).0.iter().any(|t| {
        matches!(t.tok, Tok::Str(_) | Tok::FStr(_))
            && (t.span.start as usize..t.span.end as usize).contains(&offset.saturating_sub(1))
    })
}