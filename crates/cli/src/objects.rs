//! The objects of a document on the command line: pages, covers and tables of
//! contents, each with options of its own.
//!
//! As in the original, options before the first object are for all of them, and
//! those after an object are for that one only.

use std::ffi::OsString;

use clap::error::{Error, ErrorKind};
use clap::Command;

use crate::Cli;

/// The heading in `--help` of the options that only a table of contents has.
pub const TOC_OPTIONS: &str = "Options for the table of contents";

/// What an object is.  The original has the names `page`, `cover` and `toc`, and
/// takes everything else for a page.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Page(String),
    /// A page without header and footer that is in no outline.
    Cover(String),
    Toc,
}

/// An object, and the options that count for it.
#[derive(Debug)]
pub struct ObjectArgs {
    pub kind: Kind,
    pub options: Cli,
}

/// What there is to convert, and where the document goes.
#[derive(Debug)]
pub struct Objects {
    pub objects: Vec<ObjectArgs>,
    pub output: String,
}

/// A part of the command line.
#[derive(Debug)]
enum Part {
    /// An option with its values.
    Option(Vec<OsString>),
    Name(String),
}

/// What `--default-header` is short for.
const DEFAULT_HEADER: [&str; 7] = [
    "--header-left",
    "[webpage]",
    "--header-right",
    "[page]/[toPage]",
    "--margin-top",
    "2cm",
    "--header-line",
];

fn command() -> Command {
    wkhtmltopdf_cli::command::<Cli>()
}

/// Read all options, wherever they are.  `args` starts with the name of the
/// program.
pub fn parse_all(args: &[OsString]) -> Result<Cli, Error> {
    wkhtmltopdf_cli::parse(&with_default_header(&command(), args))
}

/// Put what `--default-header` is short for in its place, so that options after
/// it win, and those before it do not.
fn with_default_header(command: &Command, args: &[OsString]) -> Vec<OsString> {
    let mut expanded = Vec::new();
    let mut rest = args;
    while let Some(first) = rest.first() {
        if first == "--" {
            break;
        }
        let (given, others) = rest.split_at(length(command, rest));
        if first == "--default-header" {
            expanded.extend(DEFAULT_HEADER.map(OsString::from));
        } else {
            expanded.extend_from_slice(given);
        }
        rest = others;
    }
    expanded.extend_from_slice(rest);
    expanded
}

/// Find the objects in arguments that [`parse_all`] can read.
pub fn parse_objects(args: &[OsString]) -> Result<Objects, Error> {
    let mut command = command();
    let (program, args) = args.split_first().ok_or_else(|| missing(&mut command))?;
    let mut parts = split(&command, args);

    let output = match parts.pop() {
        Some(Part::Name(output)) => output,
        Some(Part::Option(option)) => {
            let message = format!(
                "the output file has to come last, after {}",
                option[0].to_string_lossy()
            );
            return Err(command.error(ErrorKind::UnknownArgument, message));
        }
        None => return Err(missing(&mut command)),
    };

    // The options for all objects, and then each object with its own.
    let mut for_all = vec![program.clone()];
    let mut found: Vec<(Kind, Vec<OsString>)> = Vec::new();
    let mut parts = parts.into_iter();
    while let Some(part) = parts.next() {
        let name = match part {
            Part::Name(name) => name,
            Part::Option(option) => {
                match found.last_mut() {
                    None => for_all.extend(option),
                    Some((Kind::Toc, own)) => own.extend(option),
                    Some((_, own)) => {
                        refuse_toc_option(&mut command, &option)?;
                        own.extend(option);
                    }
                }
                continue;
            }
        };
        let kind = match name.as_str() {
            "toc" => Kind::Toc,
            "cover" | "page" => match parts.next() {
                Some(Part::Name(page)) if name == "cover" => Kind::Cover(page),
                Some(Part::Name(page)) => Kind::Page(page),
                _ => {
                    let message = format!("{name} has to be followed by an input file");
                    return Err(command.error(ErrorKind::MissingRequiredArgument, message));
                }
            },
            _ => Kind::Page(name),
        };
        found.push((kind, Vec::new()));
    }
    if found.is_empty() {
        return Err(missing(&mut command));
    }

    let objects = found.into_iter().map(|(kind, own)| {
        let options = parse_all(&[for_all.as_slice(), &own].concat())?;
        Ok(ObjectArgs { kind, options })
    });
    let mut objects = objects.collect::<Result<Vec<_>, Error>>()?;

    // --toc is ours: a table of contents before everything else.
    if objects.iter().any(|object| object.options.toc) {
        let toc = ObjectArgs {
            kind: Kind::Toc,
            options: parse_all(&for_all)?,
        };
        objects.insert(0, toc);
    }
    Ok(Objects { objects, output })
}

fn missing(command: &mut Command) -> Error {
    command.error(
        ErrorKind::MissingRequiredArgument,
        "you need to specify at least one input file, and exactly one output file\n\
         Use - for stdin or stdout",
    )
}

/// The original has these options only after `toc`.  On a page they would do
/// nothing.
fn refuse_toc_option(command: &mut Command, option: &[OsString]) -> Result<(), Error> {
    let given = option[0].to_string_lossy();
    let name = given.trim_start_matches('-').split('=').next();
    let is_for_toc = command
        .get_arguments()
        .any(|arg| arg.get_long() == name && arg.get_help_heading() == Some(TOC_OPTIONS));
    if !is_for_toc {
        return Ok(());
    }
    let message = format!("{given} belongs after toc, or before the first input file");
    Err(command.error(ErrorKind::ArgumentConflict, message))
}

/// Tell options and their values from names, the way clap does.
fn split(command: &Command, args: &[OsString]) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut rest = args;
    let mut only_names = false;
    while let Some(first) = rest.first() {
        let text = first.to_string_lossy();
        if !only_names && text == "--" {
            only_names = true;
            rest = &rest[1..];
        } else if !only_names && is_option(&text) {
            let (option, others) = rest.split_at(length(command, rest));
            parts.push(Part::Option(option.to_vec()));
            rest = others;
        } else {
            parts.push(Part::Name(text.into_owned()));
            rest = &rest[1..];
        }
    }
    parts
}

fn is_option(text: &str) -> bool {
    text.starts_with('-') && text != "-"
}

/// How many arguments belong together at the start of `args`: a name, or an
/// option and its values.
fn length(command: &Command, args: &[OsString]) -> usize {
    let first = args[0].to_string_lossy();
    if is_option(&first) {
        (1 + values_after(command, &first)).min(args.len())
    } else {
        1
    }
}

/// How many of the arguments that follow this option are its values.
fn values_after(command: &Command, option: &str) -> usize {
    let values = |arg: Option<&clap::Arg>| {
        let range = arg.and_then(clap::Arg::get_num_args);
        range.map_or(0, |range| range.min_values())
    };
    if let Some(name) = option.strip_prefix("--") {
        // --name=value has its value.
        return values(command.get_arguments().find(|a| a.get_long() == Some(name)));
    }
    // Several letters, or a letter and its value: -lq, -T20mm.
    let mut letters = option[1..].chars();
    while let Some(letter) = letters.next() {
        let mut arguments = command.get_arguments();
        let values = values(arguments.find(|a| a.get_short() == Some(letter)));
        if values > 0 {
            let has_one = !letters.as_str().is_empty();
            return values - usize::from(has_one);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &[&str]) -> Vec<OsString> {
        let program = std::iter::once(&"wkhtmltopdf");
        program.chain(line).map(OsString::from).collect()
    }

    fn parse(line: &[&str]) -> Objects {
        parse_all(&args(line)).expect("options");
        parse_objects(&args(line)).expect("objects")
    }

    fn error(line: &[&str]) -> String {
        parse_all(&args(line)).expect("options");
        parse_objects(&args(line)).expect_err("line").to_string()
    }

    fn page(name: &str) -> Kind {
        Kind::Page(name.into())
    }

    fn kinds(objects: &Objects) -> Vec<Kind> {
        let objects = objects.objects.iter();
        objects.map(|object| object.kind.clone()).collect()
    }

    #[test]
    fn objects_are_found_in_order() {
        // From the manual of the original.
        let found = parse(&["-g", "cover", "c.html", "toc", "1.html", "2.html", "b.pdf"]);
        let cover = Kind::Cover("c.html".into());
        let expected = [cover, Kind::Toc, page("1.html"), page("2.html")];
        assert_eq!(kinds(&found), expected);
        assert_eq!(found.output, "b.pdf");
    }

    #[test]
    fn names_of_objects_can_be_values_and_files() {
        let found = parse(&["--title", "toc", "page", "toc", "./cover", "cover"]);
        assert_eq!(kinds(&found), [page("toc"), page("./cover")]);
        assert_eq!(found.output, "cover");
    }

    #[test]
    fn options_after_an_object_are_its_own() {
        let found = parse(&[
            "--zoom",
            "2",
            "--cookie",
            "a",
            "1",
            "--no-images",
            "1.html",
            "--zoom=3",
            "--images",
            "2.html",
            "--cookie",
            "b",
            "2",
            "out.pdf",
        ]);
        let options: Vec<_> = found.objects.iter().map(|object| &object.options).collect();
        assert_eq!(
            [options[0].common.zoom, options[1].common.zoom],
            [Some(3.0), Some(2.0)]
        );
        assert_eq!(
            [options[0].common.no_images, options[1].common.no_images],
            [false, true]
        );
        assert_eq!(options[0].common.cookie, ["a", "1"]);
        assert_eq!(options[1].common.cookie, ["a", "1", "b", "2"]);
    }

    #[test]
    fn values_are_not_taken_for_objects_or_options() {
        let found = parse(&[
            "-lq",
            "-T20mm",
            "-B",
            "5mm",
            "--header-left",
            "- [page] -",
            "--replace",
            "--a",
            "-b",
            "--page-offset",
            "-1",
            "-",
            "--footer-left",
            "--",
            "--",
            "-x.pdf",
        ]);
        assert_eq!(kinds(&found), [page("-")]);
        assert_eq!(found.output, "-x.pdf");
        let options = &found.objects[0].options;
        assert_eq!(options.header_left.as_deref(), Some("- [page] -"));
        assert_eq!(options.footer_left.as_deref(), Some("--"));
        assert_eq!(options.replace, ["--a", "-b"]);
        assert_eq!(options.page_offset, Some(-1));
        assert!(options.margin_top.is_some() && options.margin_bottom.is_some());
    }

    #[test]
    fn an_option_given_again_wins() {
        let found = parse(&["--title", "a", "--title", "b", "in.html", "out.pdf"]);
        assert_eq!(found.objects[0].options.title.as_deref(), Some("b"));
    }

    #[test]
    fn the_default_header_is_short_for_options() {
        let header = |line: &[&str], object: usize| {
            let options = &parse(line).objects[object].options;
            let left = options.header_left.clone().unwrap_or_default();
            (left, options.header_right.clone(), options.header_line)
        };
        let right = Some("[page]/[toPage]".to_string());

        let line = ["--default-header", "in.html", "out.pdf"];
        assert_eq!(header(&line, 0), ("[webpage]".into(), right.clone(), true));
        let margin = parse_all(&args(&line)).expect("options").margin_top;
        assert_eq!(margin.map(|m| m.to_string()).as_deref(), Some("2cm"));

        // The last one wins.
        let line = [
            "--header-left",
            "a",
            "1.html",
            "--default-header",
            "--header-left",
            "b",
        ];
        let line = [
            &line[..],
            &["2.html", "--default-header", "3.html", "out.pdf"],
        ]
        .concat();
        assert_eq!(header(&line, 0), ("b".into(), right.clone(), true));
        assert_eq!(header(&line, 1), ("[webpage]".into(), right, true));
        assert_eq!(header(&line, 2), ("a".into(), None, false));

        // Not where it is a value or a name.
        let line = [
            "--title",
            "--default-header",
            "in.html",
            "--",
            "--default-header",
        ];
        let found = parse(&line);
        assert_eq!(found.output, "--default-header");
        let options = &found.objects[0].options;
        assert_eq!(options.title.as_deref(), Some("--default-header"));
        assert_eq!(options.header_left, None);
    }

    #[test]
    fn the_toc_option_comes_first() {
        let found = parse(&["--toc-depth", "2", "in.html", "--toc", "out.pdf"]);
        assert_eq!(kinds(&found), [Kind::Toc, page("in.html")]);
        assert_eq!(found.objects[0].options.toc_depth, Some(2));
    }

    #[test]
    fn incomplete_lines_are_errors() {
        for line in [&[][..], &["out.pdf"], &["--zoom", "2", "out.pdf"]] {
            assert!(error(line).contains("at least one input file"), "{line:?}");
        }
        for name in ["cover", "page"] {
            let message = format!("{name} has to be followed by an input file");
            assert!(error(&["in.html", name, "out.pdf"]).contains(&message));
            assert!(error(&[name, "--zoom", "2", "in.html", "out.pdf"]).contains(&message));
        }
    }

    #[test]
    fn options_in_places_where_they_do_nothing_are_errors() {
        let message = error(&["in.html", "out.pdf", "--zoom", "2"]);
        assert!(message.contains("has to come last, after --zoom"));
        for option in ["--toc-depth=2", "--disable-dotted-lines"] {
            let message = error(&["toc", "in.html", option, "out.pdf"]);
            let expected = format!("{option} belongs after toc");
            assert!(message.contains(&expected), "{message}");
            parse(&["toc", option, "in.html", "out.pdf"]);
        }
    }
}
