//! `include_words!("kernel/Image")`, `include_bytes!` and `include_str!`: a file of the project
//! becomes a value while the pack is built.
//!
//! The parser only notes the call ([`Include`]). [`Reader`] reads the files right after a module is
//! parsed, so everything later (the checker, the language server) finds the contents in the tree.
//! Numbers stay one shared block all the way to `lower.rs`, which writes them to the pack in
//! pieces: a file never becomes source text or a tree node per number.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::diag::Diagnostic;
use crate::expand::{Visitor, walk_expr, walk_items};
use crate::project::resolve;
use crate::syntax::ast::{Expr, ExprKind, Include, IncludeData, IncludeKind, Program};

/// The longest list a file may become. More was never tried in the game (16 MB of words).
pub const MAX_NUMBERS: usize = 4_194_304;

/// The game saves text with more bytes than this as an empty string
/// (`docs/mc/05-verified-by-slab.md`).
pub const MAX_TEXT: usize = 65_535;

/// What went wrong with a file: the message and a hint.
type Problem = (String, String);

/// Reads the included files of a project, each one once.
pub struct Reader {
    /// The project folder, where the paths start.
    dir: PathBuf,
    seen: HashMap<(IncludeKind, String), Result<IncludeData, Problem>>,
    /// Every file that was asked for, also those that are missing (`slab build --watch`).
    pub files: Vec<PathBuf>,
}

impl Reader {
    pub fn new(dir: PathBuf) -> Reader {
        Reader { dir, seen: HashMap::new(), files: Vec::new() }
    }

    /// Fills in every `include_*!` of `program`, which is the source file number `file`.
    pub fn read(&mut self, program: &mut Program, file: usize, diagnostics: &mut Vec<Diagnostic>) {
        walk_items(&mut Walk { reader: self, file, diagnostics }, program);
    }

    fn get(&mut self, kind: IncludeKind, path: &str) -> Result<IncludeData, Problem> {
        if let Some(known) = self.seen.get(&(kind, path.to_owned())) {
            return known.clone();
        }
        let result = self.load(kind, path);
        self.seen.insert((kind, path.to_owned()), result.clone());
        result
    }

    fn load(&mut self, kind: IncludeKind, path: &str) -> Result<IncludeData, Problem> {
        let starts = || format!("the path starts at the project folder, {}", self.dir.display());
        if path.is_empty() {
            return Err(("the path of the file is empty".to_owned(), starts()));
        }
        if path.contains('\\') {
            return Err((format!("`{path}` has a `\\`"), format!("write `{}`: `/` works on every system", path.replace('\\', "/"))));
        }
        // a pack must not depend on, or give away, what else is on the computer that builds it
        let outside = || (format!("`{path}` is not in the project"), format!("copy the file into the project folder, {}", self.dir.display()));
        if !Path::new(path).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
            return Err(outside());
        }
        let full = self.dir.join(path);
        self.files.push(full.clone());
        let Ok(meta) = std::fs::metadata(&full) else {
            let hint = if self.dir.join("src").join(path).is_file() { format!("did you mean `src/{path}`? {}", starts()) } else { starts() };
            return Err((format!("cannot find the file `{path}`"), hint));
        };
        if !meta.is_file() {
            return Err((format!("`{path}` is not a file"), starts()));
        }
        if !resolve(&full).starts_with(resolve(&self.dir)) {
            return Err(outside());
        }
        // looked at before reading, so that a wrong path cannot fill the memory
        let limit = match kind {
            IncludeKind::Words => MAX_NUMBERS * 4,
            IncludeKind::Bytes => MAX_NUMBERS,
            IncludeKind::Str => MAX_TEXT * 2,
        };
        if meta.len() > limit as u64 {
            return Err(too_big(kind, path, meta.len() as usize));
        }
        let bytes = std::fs::read(&full).map_err(|e| (format!("cannot read `{path}`: {e}"), starts()))?;
        convert(kind, path, bytes)
    }
}

fn too_big(kind: IncludeKind, path: &str, len: usize) -> Problem {
    match kind {
        IncludeKind::Str => (format!("`{path}` has {len} bytes, and a `str` can hold {MAX_TEXT}"), "Minecraft saves longer text as an empty string. Split the file, or use `include_bytes!`".to_owned()),
        IncludeKind::Bytes => (format!("`{path}` has {len} bytes, and a list from a file can have {MAX_NUMBERS} numbers"), "`include_words!` puts 4 bytes in each number".to_owned()),
        IncludeKind::Words => (format!("`{path}` has {len} bytes, and a list from a file can have {MAX_NUMBERS} numbers of 4 bytes"), "split the file".to_owned()),
    }
}

fn convert(kind: IncludeKind, path: &str, bytes: Vec<u8>) -> Result<IncludeData, Problem> {
    match kind {
        IncludeKind::Bytes => Ok(IncludeData::Ints(bytes.iter().map(|b| i32::from(*b)).collect())),
        IncludeKind::Words => {
            let (words, rest) = bytes.as_chunks::<4>();
            if !rest.is_empty() {
                return Err((format!("`{path}` has {} bytes, which is not a multiple of 4", bytes.len()), "add zeros at the end of the file, or use `include_bytes!`".to_owned()));
            }
            Ok(IncludeData::Ints(words.iter().map(|w| i32::from_le_bytes(*w)).collect()))
        }
        IncludeKind::Str => {
            let text = String::from_utf8(bytes).map_err(|e| (format!("`{path}` is not text (UTF-8): byte {} is not valid", e.utf8_error().valid_up_to()), "use `include_bytes!` for other files".to_owned()))?;
            // git may have changed the line ends on Windows; the pack must not depend on that
            let text = if text.contains("\r\n") { text.replace("\r\n", "\n") } else { text };
            let len = saved_length(&text);
            if len > MAX_TEXT { Err(too_big(kind, path, len)) } else { Ok(IncludeData::Text(Arc::from(text))) }
        }
    }
}

/// The bytes the game needs to save `text`: Java's own form of UTF-8.
fn saved_length(text: &str) -> usize {
    text.chars()
        .map(|c| match c as u32 {
            0 => 2,
            0x1_0000.. => 6,
            _ => c.len_utf8(),
        })
        .sum()
}

struct Walk<'a> {
    reader: &'a mut Reader,
    file: usize,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl Visitor for Walk<'_> {
    fn expr(&mut self, e: &mut Expr) {
        let ExprKind::Include(Include { kind, path, path_span, data, .. }) = &mut e.kind else { return walk_expr(self, e) };
        match self.reader.get(*kind, path) {
            Ok(found) => *data = Some(found),
            Err((message, hint)) => self.diagnostics.push(Diagnostic::new(message, *path_span).hint(hint).in_file(self.file)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("slab-include-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        dir
    }

    fn message(r: Result<IncludeData, Problem>) -> String {
        r.map_or_else(|(m, h)| format!("{m} | {h}"), |d| panic!("should fail, not {d:?}"))
    }

    #[test]
    fn files_become_values() {
        let d = dir("ok");
        std::fs::write(d.join("data/w.bin"), [1, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0x80]).unwrap();
        std::fs::write(d.join("t.txt"), "a\r\nb\u{e9}\n").unwrap();
        std::fs::write(d.join("empty"), "").unwrap();
        let mut r = Reader::new(d.clone());
        assert_eq!(r.get(IncludeKind::Words, "data/w.bin"), Ok(IncludeData::Ints(Arc::from([1, -1, i32::MIN]))));
        assert_eq!(r.get(IncludeKind::Bytes, "./data/w.bin"), Ok(IncludeData::Ints(Arc::from([1, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 128]))));
        assert_eq!(r.get(IncludeKind::Str, "t.txt"), Ok(IncludeData::Text(Arc::from("a\nb\u{e9}\n"))), "line ends are the same on every system");
        assert_eq!(r.get(IncludeKind::Words, "empty"), Ok(IncludeData::Ints(Arc::from([]))));
        // the same file is read once and shared
        let (Ok(IncludeData::Ints(a)), Ok(IncludeData::Ints(b))) = (r.get(IncludeKind::Words, "data/w.bin"), r.get(IncludeKind::Words, "data/w.bin")) else { panic!() };
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(r.files.len(), 4);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mistakes_are_explained() {
        let d = dir("bad");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/x.bin"), [0u8; 6]).unwrap();
        std::fs::write(d.join("latin1.txt"), [b'a', 0xe9, b'b']).unwrap();
        let mut r = Reader::new(d.clone());
        let mut err = |kind, path| message(r.get(kind, path));
        assert!(err(IncludeKind::Words, "nope.bin").contains("cannot find the file `nope.bin` | the path starts at the project folder"));
        assert!(err(IncludeKind::Words, "x.bin").contains("did you mean `src/x.bin`?"));
        assert!(err(IncludeKind::Words, "src/x.bin").contains("has 6 bytes, which is not a multiple of 4"));
        assert!(err(IncludeKind::Str, "latin1.txt").contains("byte 1 is not valid"));
        assert!(err(IncludeKind::Str, "src").contains("is not a file"));
        assert!(err(IncludeKind::Str, "").contains("empty"));
        assert!(err(IncludeKind::Str, "src\\x.bin").contains("write `src/x.bin`"));
        for path in ["../secret", "src/../../secret", "/etc/hostname"] {
            assert!(err(IncludeKind::Str, path).contains("is not in the project"), "{path}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_lead_out_of_the_project() {
        let (d, other) = (dir("link"), dir("link-target"));
        std::fs::write(other.join("secret"), "s").unwrap();
        std::fs::write(d.join("real"), "r").unwrap();
        std::os::unix::fs::symlink(other.join("secret"), d.join("out")).unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join("in")).unwrap();
        let mut r = Reader::new(d.clone());
        assert!(message(r.get(IncludeKind::Str, "out")).contains("is not in the project"));
        assert_eq!(r.get(IncludeKind::Str, "in"), Ok(IncludeData::Text(Arc::from("r"))));
        let _ = (std::fs::remove_dir_all(&d), std::fs::remove_dir_all(&other));
    }

    #[test]
    fn sizes_are_limited() {
        let d = dir("big");
        std::fs::File::create(d.join("huge")).unwrap().set_len(MAX_NUMBERS as u64 * 4 + 4).unwrap();
        std::fs::write(d.join("fits.txt"), "a".repeat(MAX_TEXT)).unwrap();
        std::fs::write(d.join("long.txt"), "a".repeat(MAX_TEXT + 1)).unwrap();
        // 4 bytes in the file, 6 in the save
        std::fs::write(d.join("emoji.txt"), "\u{1f600}".repeat(11_000)).unwrap();
        let mut r = Reader::new(d.clone());
        assert!(message(r.get(IncludeKind::Words, "huge")).contains("4194304 numbers of 4 bytes"));
        assert!(message(r.get(IncludeKind::Bytes, "huge")).contains("`include_words!` puts 4 bytes"));
        assert!(message(r.get(IncludeKind::Str, "huge")).contains("saves longer text as an empty string"));
        assert!(r.get(IncludeKind::Str, "fits.txt").is_ok());
        assert!(message(r.get(IncludeKind::Str, "long.txt")).contains("has 65536 bytes"));
        assert!(message(r.get(IncludeKind::Str, "emoji.txt")).contains("has 66000 bytes"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
