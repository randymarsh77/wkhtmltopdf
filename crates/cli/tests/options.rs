//! What the two binaries do with their options before they convert anything.

use std::process::{Command, Output};

const PDF: &str = env!("CARGO_BIN_EXE_wkhtmltopdf");
const IMAGE: &str = env!("CARGO_BIN_EXE_wkhtmltoimage");

fn run(binary: &str, args: &[&str]) -> Output {
    let output = Command::new(binary).args(args).output();
    output.expect("run the binary")
}

/// What a binary shows instead of converting.
fn shown(binary: &str, option: &str) -> String {
    let output = run(binary, &[option]);
    assert!(output.status.success(), "{option}: {output:?}");
    assert!(output.stderr.is_empty(), "{option}: {output:?}");
    String::from_utf8(output.stdout).expect("UTF-8")
}

/// The options that the source of the original adds, as `-p, --proxy` or
/// `--zoom`.
fn options_of_the_original(source: &str) -> Vec<String> {
    let calls = source.lines().map(str::trim_start);
    let calls = calls.filter_map(|line| line.strip_prefix("addarg(\""));
    let options = calls.map(|call| {
        let (name, rest) = call.split_once('"').expect("a name");
        let rest = rest.trim_start_matches([',', ' ']);
        match rest.strip_prefix('\'') {
            Some(rest) => format!("-{}, --{name}", &rest[..1]),
            None => format!("--{name}"),
        }
    });
    options.collect()
}

#[test]
fn every_option_of_the_original_is_known() {
    let common = include_str!("../../../src/shared/commonarguments.cc");
    let pdf = include_str!("../../../src/pdf/pdfarguments.cc");
    let image = include_str!("../../../src/image/imagearguments.cc");
    for (binary, own, at_least) in [(PDF, pdf, 120), (IMAGE, image, 60)] {
        let options = [common, own].map(options_of_the_original).concat();
        assert!(options.len() >= at_least, "{} options", options.len());
        let help = shown(binary, "--extended-help");
        let known: Vec<&str> = help
            .lines()
            .filter_map(|line| line.trim_start().split(" <").next())
            .collect();
        let unknown: Vec<_> = options
            .iter()
            .filter(|option| !known.contains(&option.as_str()))
            .collect();
        assert!(unknown.is_empty(), "{binary}: {unknown:?}");
    }
}

#[test]
fn texts_about_the_program_are_shown() {
    for (binary, name) in [(PDF, "wkhtmltopdf"), (IMAGE, "wkhtmltoimage")] {
        for option in ["--help", "-h"] {
            let help = shown(binary, option);
            assert!(help.contains("--quiet"), "{help}");
            assert!(help.contains("--extended-help"), "{help}");
            assert!(!help.contains("--cookie"), "{help}");
        }
        assert!(shown(binary, "-H").contains("--cookie"));
        for (option, start, license) in [
            ("--license", name, true),
            ("--readme", "Converts", true),
            ("--htmldoc", "<!DOCTYPE html>", true),
            ("--manpage", ".TH WKHTMLTO", false),
        ] {
            let text = shown(binary, option);
            assert!(text.starts_with(start), "{option}: {text}");
            let has_license = text.contains("GNU LESSER GENERAL PUBLIC LICENSE");
            assert_eq!(has_license, license, "{option}");
        }
    }
    assert!(shown(PDF, "--htmldoc").contains("&lt;proxy&gt;"));
    assert!(shown(PDF, "--manpage").contains("\\fB\\-p, \\-\\-proxy\\fR \\fI<proxy>\\fR"));
}

/// Programs that run the original tell its failures by this number.
#[test]
fn a_wrong_command_line_ends_with_1() {
    for binary in [PDF, IMAGE] {
        for args in [&[][..], &["in.html"], &["--nonsense", "in.html", "out"]] {
            let output = run(binary, args);
            assert_eq!(output.status.code(), Some(1), "{args:?}");
            assert!(output.stdout.is_empty(), "{args:?}");
            assert!(!output.stderr.is_empty(), "{args:?}");
        }
    }
}
