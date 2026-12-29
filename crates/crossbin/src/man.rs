// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Makes the manual pages in `man`, and fails if they are out of date. They come from
//! the help of the program and from `docs/reference.md`, so there is only one place to
//! change. This makes them again:
//!
//! ```sh
//! CROSSBIN_WRITE_MAN=1 cargo test --package crossbin man
//! ```

use std::{collections::BTreeMap, env, fs, path::Path};

use clap::{Command, CommandFactory};
use clap_mangen::Man;

use crate::Cli;

const REFERENCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/reference.md");
const PAGES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/man");

#[test]
fn the_manual_pages_are_up_to_date() {
    // The package on crates.io has the pages, but not the documentation.
    let Ok(reference) = fs::read_to_string(REFERENCE) else {
        return;
    };
    let pages = pages(&reference);
    if env::var_os("CROSSBIN_WRITE_MAN").is_some() {
        fs::create_dir_all(PAGES).unwrap();
        for (name, text) in &pages {
            fs::write(Path::new(PAGES).join(name), text).unwrap();
        }
    }
    let files = fs::read_dir(PAGES).unwrap().map(|file| {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        (name, fs::read_to_string(path).unwrap())
    });
    let files: BTreeMap<_, _> = files.collect();
    assert!(files.keys().eq(pages.keys()), "{:?}", files.keys());
    for (name, text) in &pages {
        let help = "is out of date, see crates/crossbin/src/man.rs";
        assert!(files[name] == *text, "{name} {help}");
    }
}

/// The text of each page by the name of its file.
fn pages(reference: &str) -> BTreeMap<String, String> {
    let mut program = Cli::command().disable_help_subcommand(true);
    program.build();
    let mut pages = BTreeMap::new();
    for command in program.get_subcommands().filter(|c| !c.is_hide_set()) {
        let name = command.get_name();
        let about = section(reference, &format!("`crossbin {name}`"));
        let mut text = page(command);
        text += &heading("Exit status");
        text += &roff(exit_codes(about));
        let mut others = vec!["crossbin(1)"];
        if name == "run" {
            text += &heading("Environment");
            text += &roff(section(reference, "Environment variables"));
            text += &heading("Files");
            text += &roff(section(reference, "Files"));
            others.extend(["crossbin-doctor(1)", "crossbin-stop(1)"]);
        } else if command.get_arguments().any(|arg| arg.get_id() == "config") {
            others.push("crossbin.toml(5)");
        }
        text += &see_also(&others);
        pages.insert(format!("crossbin-{name}.1"), text);
    }
    pages.insert(
        "crossbin.1".to_owned(),
        page(&program) + &see_also(&["crossbin.toml(5)"]),
    );
    let settings = title("crossbin.toml", 5)
        + &heading("Name")
        + "crossbin.toml \\- settings of a project for crossbin(1)\n"
        + &heading("Description")
        + &roff(section(reference, "`crossbin.toml`"))
        + &see_also(&["crossbin-check(1)", "crossbin-compare(1)"]);
    pages.insert("crossbin.toml.5".to_owned(), settings);
    pages
}

/// What the help of a command says.
fn page(command: &Command) -> String {
    let man = Man::new(command.clone());
    let mut out = Vec::new();
    man.render_name_section(&mut out).unwrap();
    man.render_synopsis_section(&mut out).unwrap();
    man.render_description_section(&mut out).unwrap();
    if command.get_arguments().next().is_some() {
        man.render_options_section(&mut out).unwrap();
    }
    if command.has_subcommands() {
        man.render_subcommands_section(&mut out).unwrap();
    }
    // Names in `backticks` become bold, as in the parts from the reference.
    let help = String::from_utf8(out).unwrap();
    let mut text = title(command.get_display_name().unwrap_or("crossbin"), 1);
    for (i, part) in help.split('`').enumerate() {
        text += ["", "\\fB", "\\fR"][if i == 0 { 0 } else { 2 - i % 2 }];
        text += part;
    }
    let examples = command
        .get_after_long_help()
        .or_else(|| command.get_after_help());
    if let Some(examples) = examples {
        let examples = examples.to_string();
        let examples = examples.strip_prefix("Examples:\n").unwrap();
        // The address is in the last section.
        let examples = examples.split("\n\nDocumentation: ").next().unwrap();
        text += &heading("Examples");
        text += &verbatim(examples);
    }
    text
}

/// `clap_mangen` forgets the quotes of an empty date, so the rest would move.
fn title(name: &str, section: u8) -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(".TH {name} {section} \"\" \"crossbin {version}\" \"Crossbin Manual\"\n")
}

fn heading(name: &str) -> String {
    format!(".SH {}\n", name.to_uppercase())
}

fn see_also(pages: &[&str]) -> String {
    let pages = pages.join(", ");
    let address = "https://github.com/eseifert/crossbin#documentation";
    heading("See also") + &format!("{pages}\n.PP\nAll documentation: {address}\n")
}

/// The text below a heading of the second level.
fn section<'a>(reference: &'a str, name: &str) -> &'a str {
    let start = format!("\n## {name}\n");
    let (_, text) = reference.split_once(&start).expect(name);
    text.split("\n## ").next().unwrap()
}

/// The table or the first sentence about exit codes.
fn exit_codes(section: &str) -> &str {
    if let Some(start) = section.find("| Exit code |") {
        return section[start..].split("\n\n").next().unwrap();
    }
    let (_, text) = section.split_once("\nExit code: ").unwrap();
    text.split(['.', '\n']).next().unwrap()
}

/// Turns the Markdown of the reference into the language of manual pages. It only
/// knows what the reference uses.
fn roff(markdown: &str) -> String {
    let mut out = String::new();
    let mut lines = markdown.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with("```") {
            let code: Vec<_> = lines.by_ref().take_while(|line| *line != "```").collect();
            out += &format!(".PP\n.RS 4\n{}.RE\n", verbatim(&code.join("\n")));
        } else if let Some(name) = line.strip_prefix("### ") {
            out += &format!(".SS \"{name}\"\n");
        } else if let Some(item) = line.strip_prefix("- ") {
            out += &format!(".IP \\(bu 2\n{}\n", inline(item));
        } else if let Some(row) = line.strip_prefix("| ") {
            // The header, which is above a line such as |---|---|
            if lines.next_if(|next| next.starts_with("|--")).is_none() {
                let (name, text) = row.trim_end_matches(" |").split_once(" | ").unwrap();
                out += &format!(".TP\n{}\n{}\n", inline(name), inline(text));
            }
        } else if !line.is_empty() {
            // Right below a heading, this would have no effect.
            if !out.is_empty() && !out.lines().last().unwrap().starts_with(".SS") {
                out += ".PP\n";
            }
            out += &format!("{}\n", inline(line));
        }
    }
    out
}

/// Lines to copy.
fn verbatim(text: &str) -> String {
    let lines: Vec<_> = text.lines().map(code).collect();
    format!(".nf\n{}\n.fi\n", lines.join("\n"))
}

/// Code in bold, links without their address, and `*n*` in italics.
fn inline(markdown: &str) -> String {
    let parts = markdown.split('`').enumerate().map(|(i, part)| {
        if i % 2 == 1 {
            return format!("\\fB{}\\fR", code(part));
        }
        let mut text = String::new();
        for (i, part) in escape(part).split('*').enumerate() {
            text += ["", "\\fI", "\\fR"][if i == 0 { 0 } else { 2 - i % 2 }];
            text += part;
        }
        text
    });
    without_addresses(&parts.collect::<String>())
}

fn without_addresses(text: &str) -> String {
    let mut parts = text.split("](");
    let mut out = parts.next().unwrap().to_owned();
    for part in parts {
        let start = out.rfind('[').unwrap();
        out.remove(start);
        out += part.split_once(')').unwrap().1;
    }
    out
}

/// Text that people copy. Without this, `man` shows other characters that look alike.
fn code(text: &str) -> String {
    let text = escape(text).replace('-', "\\-").replace('~', "\\(ti");
    let text = text.replace('^', "\\(ha").replace('`', "\\(ga");
    text.replace('\'', "\\(aq")
}

fn escape(text: &str) -> String {
    let text = text.replace('\\', "\\e");
    match text.starts_with(['.', '\'']) {
        true => format!("\\&{text}"),
        false => text,
    }
}
