//! `docs/cli.md` comes from the same source as `bareapk --help`.

use std::fmt::Write as _;
use std::path::Path;

use clap::{Arg, Command, CommandFactory};

const HEAD: &str = "---
title: Commands
description: Every command and option of the bareapk program.
order: 9
---

`bareapk --help` prints the commands, and `bareapk COMMAND --help` the options of one.
";

/// A text for a cell of a table.
fn cell(text: impl ToString) -> String {
    text.to_string().replace('|', "\\|").replace('\n', " ").trim().to_owned()
}

/// A sentence of the help with its options as code. The site makes a dash of two bare hyphens.
fn sentence(text: impl ToString) -> String {
    let word = |word: &str| {
        let option = word.trim_end_matches(['.', ',', ')', ':']);
        if option.starts_with("--") {
            format!("`{option}`{}", &word[option.len()..])
        } else {
            word.to_owned()
        }
    };
    cell(text).split(' ').map(word).collect::<Vec<_>>().join(" ")
}

/// `--size <WIDTHxHEIGHT>`, or the name of an argument without dashes.
fn spelling(argument: &Arg) -> String {
    let value = argument.get_value_names().map(|names| names[0].to_string()).unwrap_or_default();
    match argument.get_long() {
        Some(long) if argument.get_action().takes_values() => format!("--{long} {value}"),
        Some(long) => format!("--{long}"),
        None => value,
    }
}

fn table(command: &Command, out: &mut String) {
    let of_all = |a: &&Arg| a.is_global_set() == command.has_subcommands();
    let own = |a: &&Arg| !a.is_hide_set() && !["help", "version"].contains(&a.get_id().as_str());
    let arguments: Vec<_> = command.get_arguments().filter(own).filter(of_all).collect();
    if arguments.is_empty() {
        return;
    }
    *out += "\n| Option | Meaning |\n|---|---|\n";
    for argument in arguments {
        let help = argument.get_help().map(sentence).unwrap_or_default();
        let usual: Vec<_> = argument.get_default_values().iter().map(|v| v.to_string_lossy()).collect();
        let usual = if usual.is_empty() || !argument.get_action().takes_values() {
            String::new()
        } else {
            format!(". Default: `{}`", usual.join(" "))
        };
        let _ = writeln!(out, "| `{}` | {}{usual} |", cell(spelling(argument)), help.trim_end_matches('.'));
    }
}

fn page() -> String {
    let mut all = super::Cli::command();
    all.build();
    let mut out = HEAD.to_owned();
    for command in all.get_subcommands().filter(|c| !c.is_hide_set() && c.get_name() != "help") {
        let name = command.get_name();
        let mut words = vec![format!("bareapk {name}")];
        for argument in command.get_positionals() {
            let word = spelling(argument);
            let word = if argument.is_required_set() { word } else { format!("[{word}]") };
            let many = argument.get_action().takes_values()
                && argument.get_num_args().is_some_and(|n| n.max_values() > 1);
            words.push(if many { format!("{word}...") } else { word });
        }
        let about = command.get_about().map(ToString::to_string).unwrap_or_default();
        let _ = write!(out, "\n## {name}\n\n{about}.\n\n```sh\n{}\n```\n", words.join(" "));
        table(command, &mut out);
    }
    out += "\n## Options of every command\n";
    table(&all, &mut out);
    out
}

#[test]
fn the_page_has_every_option() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/cli.md");
    let known = std::fs::read_to_string(&file).unwrap_or_default().replace("\r\n", "\n");
    let page = page();
    if known != page {
        let new = std::env::temp_dir().join("bareapk-cli.md");
        std::fs::write(&new, &page).unwrap();
        panic!("docs/cli.md is old. Copy {} there", new.display());
    }
}
