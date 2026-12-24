//! What slab thinks of each command on the standard input, for `tools/check_commands.py`:
//! `cargo run --example commands -- 26.4 < commands.txt` prints `ok` or the problem, line by line.

use std::io::BufRead;

use slab::command_text::{Around, Text, check};
use slab::datapack::Target;
use slab::mods::Others;

fn main() {
    let target = std::env::args().nth(1).map_or(Target::LATEST, |v| Target::parse(&v).expect("a version slab builds for"));
    // ids of other packs are allowed here: the server accepts most of them
    let uses = ["a".to_owned()];
    let around = Around { target, others: Others { uses: &uses, mods: &[] }, commands: &[] };
    for line in std::io::stdin().lock().lines() {
        let mut text = Text::default();
        text.push(&line.expect("text"), 0);
        println!("{}", check(&text, &around).problem.map_or("ok".to_owned(), |p| p.message));
    }
}
