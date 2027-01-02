//! What the programs `wkhtmltopdf` and `wkhtmltoimage` have in common.

pub mod common;
pub mod help;

use std::ffi::OsString;
use std::io::Write;

use clap::{Command, CommandFactory, Error, FromArgMatches};
use wkhtmltopdf_core::{Converter, LoadError};
use wkhtmltopdf_settings::LogLevel;

pub use common::{pairs, CommonOptions};
pub use help::Help;

/// The command line of a program.
pub fn command<Cli: CommandFactory>() -> Command {
    // As in the original, whatever follows an option is its value, such as
    // `--header-left "- [page] -"`, and the last one counts of an option that is
    // given again.
    let command = Cli::command().args_override_self(true).mut_args(|arg| {
        let has_values = !arg.is_positional() && arg.get_action().takes_values();
        arg.allow_hyphen_values(has_values)
    });
    let mut command = help::shorten(command);
    command.build();
    command
}

/// Read the options.  `args` starts with the name of the program.
pub fn parse<Cli: CommandFactory + FromArgMatches>(args: &[OsString]) -> Result<Cli, Error> {
    let mut command = command::<Cli>();
    let matches = command.try_get_matches_from_mut(args)?;
    Cli::from_arg_matches(&matches).map_err(|e| e.format(&mut command))
}

/// Show what clap has to say, and end: with 1 after an error, as the original
/// does and clap does not, and with 0 after the help that was asked for.
pub fn exit(message: &Error) -> ! {
    // Nobody is left to tell when this fails.
    let _ = message.print();
    std::process::exit(i32::from(message.use_stderr()))
}

/// Show a text that was asked for, and end.
pub fn show(text: &str) -> ! {
    // Whoever reads it may stop early, as `head` does.
    let _ = std::io::stdout().write_all(text.as_bytes());
    std::process::exit(0)
}

/// Convert, show the warnings, and write the document.
///
/// Gives a message when a server answered with an error for one of the pages, or a page
/// was left out.  As in the original, there is a document then and the program still
/// ends with 1.
pub fn convert(
    converter: &impl Converter,
    log_level: LogLevel,
    output: &str,
) -> Result<Option<String>, String> {
    let show = |warnings: Vec<String>| {
        for warning in warnings.iter().filter(|_| log_level >= LogLevel::Warn) {
            eprintln!("Warning: {warning}");
        }
    };
    show(converter.warnings());
    let converted = converter.convert();
    let load_errors = converter.load_errors();
    for error in load_errors.iter().filter(|_| log_level >= LogLevel::Error) {
        eprintln!("Error: {error}");
    }
    let worst = load_errors.iter().max_by_key(|error| error.code());
    let worst = worst.map(LoadError::exit_message);
    let document = converted.map_err(|e| {
        let message = format!("error: {e}");
        [Some(message), worst.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    show(converter.page_warnings());
    wkhtmltopdf_core::io::write_document(output, &document)
        .map_err(|e| format!("error writing output file '{output}': {e}"))?;
    Ok(worst)
}
