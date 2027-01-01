//! Command lines on stdin, for `--read-args-from-stdin`.

/// The arguments on a line.  The rules are those of the original: quotes and
/// backslashes work as in a shell, except that a backslash also works between
/// single quotes, and that an empty argument is none.
pub fn split_line(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut arg = String::new();
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', _) => arg.extend(chars.next()),
            (_, Some(end)) if c == end => quote = None,
            ('\'' | '"', None) => quote = Some(c),
            (' ' | '\t' | '\r' | '\n', None) => {
                if !arg.is_empty() {
                    args.push(std::mem::take(&mut arg));
                }
            }
            _ => arg.push(c),
        }
    }
    if !arg.is_empty() {
        args.push(arg);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::split_line;

    #[test]
    fn arguments_are_split_as_by_the_original() {
        for (line, args) in [
            ("in.html out.pdf\n", &["in.html", "out.pdf"][..]),
            ("  a\t b \r\n", &["a", "b"]),
            ("--title 'a \"b' \"it's\"", &["--title", "a \"b", "it's"]),
            (
                r#"a\ b 'c\'d' "e\"f" g\\h"#,
                &["a b", "c'd", "e\"f", r"g\h"],
            ),
            ("a'b c'd", &["ab cd"]),
            ("'' a \"\"", &["a"]),
            ("\n", &[]),
            ("", &[]),
        ] {
            assert_eq!(split_line(line), args, "{line:?}");
        }
    }
}
