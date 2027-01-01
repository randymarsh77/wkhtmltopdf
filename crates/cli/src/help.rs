//! The options that show a text about the program instead of converting.

use std::fmt::Write;

use clap::{ArgAction, Args, Command};

const AUTHORS: &str = include_str!("../../../AUTHORS");
const LICENSE: &str = include_str!("../../../LICENSE");

/// What `--help` shows.  The other options are in `--extended-help`, as in the
/// original.
const IN_SHORT_HELP: [&str; 26] = [
    "backend",
    "collate",
    "copies",
    "crop_h",
    "crop_w",
    "crop_x",
    "crop_y",
    "extended_help",
    "format",
    "grayscale",
    "height",
    "help",
    "license",
    "log_level",
    "lowquality",
    "no_collate",
    "no_print_media_type",
    "orientation",
    "page_size",
    "print_media_type",
    "quality",
    "quiet",
    "read_args_from_stdin",
    "title",
    "toc",
    "width",
];

#[derive(Args, Debug)]
pub struct Help {
    /// Display help.
    #[arg(long, short = 'h', action = ArgAction::HelpShort)]
    help: Option<bool>,

    /// Display more extensive help, detailing less common command switches.
    #[arg(long, short = 'H', action = ArgAction::HelpLong)]
    extended_help: Option<bool>,

    /// Output license information and exit.
    #[arg(long)]
    license: bool,

    /// Output program man page.
    #[arg(long)]
    manpage: bool,

    /// Output program html help.
    #[arg(long)]
    htmldoc: bool,

    /// Output program readme.
    #[arg(long)]
    readme: bool,
}

impl Help {
    /// The text that is asked for, if any.
    pub fn text(&self, command: &mut Command) -> Option<String> {
        if self.license {
            let name = command.render_version();
            return Some(format!("{name}\nAuthors:\n\n{}\n\n{LICENSE}", authors()));
        }
        if self.manpage {
            return Some(man_page(command));
        }
        if self.htmldoc {
            return Some(html(command));
        }
        if self.readme {
            let help = command.render_long_help();
            return Some(format!("{help}\nAuthors:\n\n{}\n\n{LICENSE}", authors()));
        }
        None
    }
}

/// Leave the less common options out of `--help`.
pub fn shorten(command: Command) -> Command {
    command
        .mut_args(|arg| {
            let is_shown = arg.is_positional() || IN_SHORT_HELP.contains(&arg.get_id().as_str());
            arg.hide_short_help(!is_shown)
        })
        .after_help("Use -H or --extended-help to see all options.")
        // Not after all of them.
        .after_long_help("")
}

fn authors() -> &'static str {
    AUTHORS.trim_start_matches('\u{feff}').trim()
}

/// An option as the manual has it.
struct Entry {
    /// `-p, --proxy`
    names: String,
    /// `<proxy>`
    values: String,
    text: String,
}

/// The options below each heading.
fn sections(command: &Command) -> Vec<(String, Vec<Entry>)> {
    let mut sections: Vec<(String, Vec<Entry>)> = Vec::new();
    for arg in command.get_arguments().filter(|arg| !arg.is_positional()) {
        let long = arg.get_long().map(|name| format!("--{name}"));
        let names = arg.get_short().map(|letter| format!("-{letter}"));
        let names = names.into_iter().chain(long).collect::<Vec<_>>();
        let values = arg.get_value_names().unwrap_or_default().iter();
        let values = values.filter(|_| arg.get_action().takes_values());
        let values = values.map(|name| format!("<{name}>")).collect::<Vec<_>>();
        let entry = Entry {
            names: names.join(", "),
            values: values.join(" "),
            text: arg.get_help().map(ToString::to_string).unwrap_or_default(),
        };
        let heading = arg.get_help_heading().unwrap_or("Options");
        match sections.iter_mut().find(|(name, _)| name == heading) {
            Some((_, entries)) => entries.push(entry),
            None => sections.push((heading.into(), vec![entry])),
        }
    }
    sections
}

fn usage(command: &mut Command) -> String {
    let usage = command.render_usage().to_string();
    usage.trim_start_matches("Usage: ").into()
}

fn description(command: &Command) -> String {
    let text = command.get_long_about().or(command.get_about());
    text.map(ToString::to_string).unwrap_or_default()
}

/// The manual in the language of `man`.
fn man_page(command: &mut Command) -> String {
    // A line that starts with a dot or a quote is a command.
    let escape = |text: &str| {
        let text = text.replace('\\', "\\e").replace('-', "\\-");
        let lines = text.lines().map(|line| match line.as_bytes().first() {
            Some(b'.' | b'\'') => format!("\\&{line}"),
            _ => line.to_string(),
        });
        lines.collect::<Vec<_>>().join("\n")
    };
    let name = command.get_name().to_string();
    let about = command.get_about().map(ToString::to_string);
    let mut page = format!(
        ".TH {} 1 \"\" \"{}\"\n.SH NAME\n{} \\- {}\n.SH SYNOPSIS\n{}\n\
         .SH DESCRIPTION\n{}\n",
        name.to_uppercase(),
        command.render_version().trim(),
        escape(&name),
        escape(&about.unwrap_or_default()),
        escape(&usage(command)),
        escape(&description(command)),
    );
    for (heading, entries) in sections(command) {
        let _ = writeln!(page, ".SH {}", escape(&heading.to_uppercase()));
        for Entry {
            names,
            values,
            text,
        } in entries
        {
            let (names, values, text) = (escape(&names), escape(&values), escape(&text));
            let _ = writeln!(page, ".TP\n\\fB{names}\\fR \\fI{values}\\fR\n{text}");
        }
    }
    let _ = write!(page, ".SH AUTHORS\n.nf\n{}\n.fi\n", escape(authors()));
    page
}

/// The manual as a web page.
fn html(command: &mut Command) -> String {
    let escape = |text: &str| {
        let text = text.replace('&', "&amp;").replace('<', "&lt;");
        text.replace('>', "&gt;")
    };
    let title = format!("{} Manual", command.render_version().trim());
    let mut page = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <title>{title}</title>\n<style>td {{ vertical-align: top; padding-right: 1em }}</style>\n\
         </head>\n<body>\n<h1>{title}</h1>\n<pre>{}</pre>\n<pre>{}</pre>\n",
        escape(&usage(command)),
        escape(&description(command)),
    );
    for (heading, entries) in sections(command) {
        let _ = writeln!(page, "<h2>{}</h2>\n<table>", escape(&heading));
        for Entry {
            names,
            values,
            text,
        } in entries
        {
            let (names, values, text) = (escape(&names), escape(&values), escape(&text));
            let _ = writeln!(
                page,
                "<tr><td><b>{names}</b> <i>{values}</i></td><td>{text}</td></tr>"
            );
        }
        page.push_str("</table>\n");
    }
    let _ = write!(
        page,
        "<h2>Authors</h2>\n<pre>{}</pre>\n<h2>License</h2>\n<pre>{}</pre>\n</body>\n</html>\n",
        escape(authors()),
        escape(LICENSE),
    );
    page
}
