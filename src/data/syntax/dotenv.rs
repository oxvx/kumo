//! The dotenv syntax: variable names, the line scanner and value rewriting.
//!
//! Lines are split on `\n`. One `\r` at the end of a line is kept in place and is not part of the
//! value; a `\r` anywhere else is ordinary content. An assignment is
//! `[ \t]*(export[ \t]+)?NAME[ \t]*=VALUE`, and VALUE is everything up to the end of the line,
//! quotes, inline comments and spaces included.

use std::borrow::Borrow;
use std::collections::BTreeSet;
use std::ops::Range;
use std::str::FromStr;

use super::Unreadable;
use crate::crypto::values::is_token;
use crate::{Error, Result};

/// A variable name: `[A-Za-z_][A-Za-z0-9_]*`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct VarName(String);

impl VarName {
    fn is_start(b: u8) -> bool {
        b.is_ascii_alphabetic() || b == b'_'
    }

    fn is_continue(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }
}

impl FromStr for VarName {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self> {
        let valid = match name.as_bytes().split_first() {
            Some((&first, rest)) => {
                Self::is_start(first) && rest.iter().all(|&b| Self::is_continue(b))
            }
            None => false,
        };
        if valid {
            Ok(Self(name.to_owned()))
        } else {
            Err(Error::InvalidVarName(name.to_owned()))
        }
    }
}

impl TryFrom<String> for VarName {
    type Error = Error;

    fn try_from(name: String) -> Result<Self> {
        name.parse()
    }
}

impl From<VarName> for String {
    fn from(name: VarName) -> Self {
        name.0
    }
}

impl Borrow<str> for VarName {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// The variables whose values are encrypted. Never empty.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SecretVars(BTreeSet<VarName>);

impl SecretVars {
    fn contains(&self, var: &str) -> bool {
        self.0.contains(var)
    }

    /// The names in sorted order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|var| var.0.as_str())
    }
}

impl TryFrom<Vec<VarName>> for SecretVars {
    type Error = Error;

    fn try_from(vars: Vec<VarName>) -> Result<Self> {
        if vars.is_empty() {
            return Err(Error::InvalidEntry("secrets is empty"));
        }
        let mut set = BTreeSet::new();
        for var in vars {
            if set.contains(&var) {
                return Err(Error::DuplicateIdentifier(var.into()));
            }
            set.insert(var);
        }
        Ok(Self(set))
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum LineKind<'a> {
    Blank,
    Comment,
    /// `value` is a byte range into the whole text.
    Assignment {
        var: &'a str,
        value: Range<usize>,
    },
    Unparseable,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Line<'a> {
    /// 1-based.
    pub(crate) number: usize,
    pub(crate) kind: LineKind<'a>,
}

/// Classifies every line. Text after the last `\n` is a line only when it is not empty.
pub(crate) fn lines(text: &str) -> impl Iterator<Item = Line<'_>> {
    let mut start = 0;
    text.split_inclusive('\n').enumerate().map(move |(i, raw)| {
        let content = raw.strip_suffix('\n').unwrap_or(raw);
        let content = content.strip_suffix('\r').unwrap_or(content);
        let line = Line {
            number: i + 1,
            kind: classify(content, start),
        };
        start += raw.len();
        line
    })
}

/// The name and the value of the assignment that remains when the `#`s, spaces and tabs at the
/// start of the comment `line` are removed. `line` holds no line break.
pub(crate) fn commented_out(line: &str) -> Option<(&str, &str)> {
    let comment = line.trim_start_matches([' ', '\t']).strip_prefix('#')?;
    let rest = comment.trim_start_matches(['#', ' ', '\t']);
    match classify(rest, 0) {
        LineKind::Assignment { var, value } => Some((var, &rest[value])),
        _ => None,
    }
}

/// The number of the first line that is not blank, a comment or an assignment.
fn first_unparseable_line(text: &str) -> Option<usize> {
    lines(text)
        .find(|line| line.kind == LineKind::Unparseable)
        .map(|line| line.number)
}

/// How a value ends when a shell can read the next line as part of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpenEnd {
    /// Inside a quote.
    Quote,
    /// With a backslash that is outside quotes and not escaped.
    Backslash,
}

#[derive(Clone, Copy)]
enum Quote {
    /// `"…"`
    Double,
    /// `'…'`
    Single,
    /// `$'…'`
    DollarSingle,
}

/// How a value is left open at its end, in bash or in zsh. In `$$'…'`, bash reads `$$` and then
/// `'…'`, and zsh reads a `$'…'` after the first `$`.
fn open_end(value: &str) -> Option<OpenEnd> {
    open_end_in(value, true).or_else(|| open_end_in(value, false))
}

/// How a value is left open at its end. A backslash escapes the next character, except inside
/// `'…'`. Quotes may open anywhere in the value. `pairs_dollars` is whether the second `$` of `$$`
/// cannot start a `$'…'`.
fn open_end_in(value: &str, pairs_dollars: bool) -> Option<OpenEnd> {
    let mut quote = None;
    let mut after_dollar = false;
    let mut bytes = value.bytes();
    while let Some(b) = bytes.next() {
        match (quote, b) {
            (None | Some(Quote::Double | Quote::DollarSingle), b'\\') => {
                if bytes.next().is_none() && quote.is_none() {
                    return Some(OpenEnd::Backslash);
                }
            }
            (Some(Quote::Double), b'"') | (Some(Quote::Single | Quote::DollarSingle), b'\'') => {
                quote = None;
            }
            (None, b'"') => quote = Some(Quote::Double),
            (None, b'\'') if after_dollar => quote = Some(Quote::DollarSingle),
            (None, b'\'') => quote = Some(Quote::Single),
            _ => {}
        }
        after_dollar = quote.is_none() && b == b'$' && !(pairs_dollars && after_dollar);
    }
    quote.map(|_| OpenEnd::Quote)
}

/// A variable that a dotenv file assigns.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Assigned {
    pub(crate) name: String,
    /// The open end of the first of the variable's values that has one.
    pub(crate) open_end: Option<OpenEnd>,
}

/// The assigned variables, each once, in the order of their first assignment.
/// [`Unreadable::Unparseable`] for a line that is not an assignment, comment or blank line.
pub(crate) fn variables(text: &str) -> std::result::Result<Vec<Assigned>, Unreadable> {
    let mut assigned: Vec<Assigned> = Vec::new();
    for line in lines(text) {
        let (var, value) = match line.kind {
            LineKind::Assignment { var, value } => (var, value),
            LineKind::Unparseable => {
                return Err(Unreadable::Unparseable { line: line.number });
            }
            LineKind::Blank | LineKind::Comment => continue,
        };
        let open_end = open_end(&text[value]);
        match assigned.iter_mut().find(|a| a.name == var) {
            Some(existing) => existing.open_end = existing.open_end.or(open_end),
            None => assigned.push(Assigned {
                name: var.to_owned(),
                open_end,
            }),
        }
    }
    Ok(assigned)
}

/// Replaces every value of a secret variable with `encrypt(var, value)`. Every other byte is kept.
/// [`Error::UnparseableLine`] for a line that is not an assignment, comment or blank line, and
/// [`Error::UnclosedQuote`] or [`Error::TrailingBackslash`] for a secret value with an open end.
pub(crate) fn encrypt_values(
    text: &str,
    vars: &SecretVars,
    mut encrypt: impl FnMut(&str, &str) -> Result<String>,
) -> Result<String> {
    if let Some(line) = first_unparseable_line(text) {
        return Err(Error::UnparseableLine { line });
    }
    rewrite(text, vars, |var, value, line| match open_end(value) {
        None => encrypt(var, value).map(Some),
        Some(OpenEnd::Quote) => Err(Error::UnclosedQuote {
            identifier: var.to_owned(),
            line,
        }),
        Some(OpenEnd::Backslash) => Err(Error::TrailingBackslash {
            identifier: var.to_owned(),
            line,
        }),
    })
}

/// Replaces every secret variable's value that is a token with `decrypt(var, token, line)`.
pub(crate) fn decrypt_values(
    text: &str,
    vars: &SecretVars,
    mut decrypt: impl FnMut(&str, &str, usize) -> Result<String>,
) -> Result<String> {
    rewrite(text, vars, |var, value, line| {
        if is_token(value) {
            decrypt(var, value, line).map(Some)
        } else {
            Ok(None)
        }
    })
}

/// Calls `replace(var, value, line)` for each assignment to a secret variable; `Some` replaces the
/// value.
fn rewrite(
    text: &str,
    vars: &SecretVars,
    mut replace: impl FnMut(&str, &str, usize) -> Result<Option<String>>,
) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for line in lines(text) {
        let LineKind::Assignment { var, value } = line.kind else {
            continue;
        };
        if !vars.contains(var) {
            continue;
        }
        if let Some(new) = replace(var, &text[value.clone()], line.number)? {
            out.push_str(&text[copied..value.start]);
            out.push_str(&new);
            copied = value.end;
        }
    }
    out.push_str(&text[copied..]);
    Ok(out)
}

/// `start` is the byte offset of `content` in the whole text.
fn classify(content: &str, start: usize) -> LineKind<'_> {
    let rest = content.trim_start_matches([' ', '\t']);
    if rest.is_empty() {
        return LineKind::Blank;
    }
    if rest.starts_with('#') {
        return LineKind::Comment;
    }
    let after_export = rest
        .strip_prefix("export")
        .filter(|s| s.starts_with([' ', '\t']))
        .map(|s| s.trim_start_matches([' ', '\t']));
    // `export=1` and `export =1` assign to a variable named `export`.
    let assignment = after_export
        .and_then(assignment)
        .or_else(|| assignment(rest));
    match assignment {
        Some((var, value)) => {
            let value_start = start + content.len() - value.len();
            LineKind::Assignment {
                var,
                value: value_start..start + content.len(),
            }
        }
        None => LineKind::Unparseable,
    }
}

/// Splits `NAME[ \t]*=VALUE` into the variable name and the value.
fn assignment(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    if !VarName::is_start(*bytes.first()?) {
        return None;
    }
    let name_len = bytes
        .iter()
        .take_while(|&&b| VarName::is_continue(b))
        .count();
    let (var, rest) = text.split_at(name_len);
    let value = rest.trim_start_matches([' ', '\t']).strip_prefix('=')?;
    Some((var, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<LineKind<'_>> {
        lines(text).map(|line| line.kind).collect()
    }

    fn assignment_of(line: &str) -> Option<(&str, &str)> {
        match kinds(line).pop()? {
            LineKind::Assignment { var, value } => Some((var, &line[value])),
            _ => None,
        }
    }

    fn vars(names: &[&str]) -> SecretVars {
        let names: Vec<VarName> = names.iter().map(|n| n.parse().unwrap()).collect();
        SecretVars::try_from(names).unwrap()
    }

    #[test]
    fn var_name_rules() {
        for ok in ["A", "_", "API_KEY", "a1"] {
            assert!(ok.parse::<VarName>().is_ok(), "{ok}");
        }
        for bad in ["", "1A", "A-B", "A B", "é"] {
            assert!(bad.parse::<VarName>().is_err(), "{bad}");
        }
    }

    #[test]
    fn classifies_assignments() {
        assert_eq!(assignment_of("FOO=1"), Some(("FOO", "1")));
        assert_eq!(assignment_of("export FOO=1"), Some(("FOO", "1")));
        assert_eq!(assignment_of("export\t FOO=1"), Some(("FOO", "1")));
        assert_eq!(assignment_of("export=1"), Some(("export", "1")));
        assert_eq!(assignment_of("export =1"), Some(("export", "1")));
        assert_eq!(assignment_of("exportFOO=1"), Some(("exportFOO", "1")));
        assert_eq!(assignment_of("  FOO  =  v "), Some(("FOO", "  v ")));
        assert_eq!(assignment_of("FOO="), Some(("FOO", "")));
        assert_eq!(
            assignment_of("FOO=\"a b\" # c"),
            Some(("FOO", "\"a b\" # c"))
        );
        assert_eq!(assignment_of("FOO=a\rb\r\n"), Some(("FOO", "a\rb")));
        assert_eq!(assignment_of("FOO=a=b"), Some(("FOO", "a=b")));
    }

    #[test]
    fn classifies_blank_comment_and_unparseable_lines() {
        assert_eq!(kinds("#x\n  # x\n"), [LineKind::Comment, LineKind::Comment]);
        assert_eq!(
            kinds("\n \t\n\r\n"),
            [LineKind::Blank, LineKind::Blank, LineKind::Blank]
        );
        for unparseable in [
            "export FOO",
            "1FOO=x",
            "FOO-BAR=x",
            "FOO",
            "\u{feff}FOO=1",
            "=1",
        ] {
            assert_eq!(
                kinds(unparseable),
                [LineKind::Unparseable],
                "{unparseable:?}"
            );
        }
    }

    #[test]
    fn numbers_lines_from_one() {
        let numbers = |t| lines(t).map(|l| l.number).collect::<Vec<_>>();
        assert_eq!(numbers(""), Vec::<usize>::new());
        assert_eq!(numbers("A=1\n"), [1]);
        assert_eq!(numbers("A=1\nB=2"), [1, 2]);
        assert_eq!(numbers("A=1\n\n"), [1, 2]);
    }

    #[test]
    fn finds_first_unparseable_line() {
        assert_eq!(first_unparseable_line("A=1\n# c\nbad\nworse\n"), Some(3));
        assert_eq!(first_unparseable_line("A=1\n"), None);
    }

    #[test]
    fn finds_commented_out_assignments() {
        for (line, name, value) in [
            ("#A=1", "A", "1"),
            ("##A=1", "A", "1"),
            ("# # A=1", "A", "1"),
            (" \t#\texport A=1", "A", "1"),
            ("# A = 1 # note", "A", " 1 # note"),
            ("#A=", "A", ""),
        ] {
            assert_eq!(commented_out(line), Some((name, value)), "{line}");
        }
        for line in [
            "A=1",
            "A=1 # B=2",
            "# set token=x",
            "# token: x",
            "#",
            "",
            "#1=2",
        ] {
            assert_eq!(commented_out(line), None, "{line}");
        }
    }

    #[test]
    fn detects_open_ends() {
        for value in [
            r#""abc"#,
            "'abc",
            "O'Brien",
            r#""a\""#,
            r"'a\'b'",
            r#"x "y"#,
            r#"\"x""#,
            r#""a\"#,
            r"$'a\'",
            r"x$'\\\'",
            r"\$'a\'b'",
            r"$$'a\'b'",
            r"$$'a\'",
            r"$$$'a\'",
            r"$$$$'a\'b'",
        ] {
            assert_eq!(open_end(value), Some(OpenEnd::Quote), "{value}");
        }
        for value in [r"\", r"a\", r"a\\\", r#""a"\"#, r"'a'\", r"C:\dir\", r"é\"] {
            assert_eq!(open_end(value), Some(OpenEnd::Backslash), "{value}");
        }
        for value in [
            "",
            "abc",
            r#""a b""#,
            "'a'",
            r#""a\"b""#,
            r"'a\'",
            r#""a" 'b'"#,
            r#""\\""#,
            r#""it's""#,
            r"it\'s",
            r"a\\",
            r"a\é",
            r"'C:\dir\'",
            r"$'a\'b'",
            r"$$$'a\'b'",
            r"$$'a'",
            r"\$'a\'",
            r"$a'b\'",
            r#""$"'a\'"#,
        ] {
            assert_eq!(open_end(value), None, "{value}");
        }
    }

    fn assigned(name: &str, open_end: Option<OpenEnd>) -> Assigned {
        Assigned {
            name: name.to_owned(),
            open_end,
        }
    }

    #[test]
    fn lists_variables_once_in_first_assignment_order() {
        let text = "# c\nB=1\n\n  # d\nexport A=2\r\nB=3\r\n \t\nexport\tC = 4";
        assert_eq!(
            variables(text).unwrap(),
            [
                assigned("B", None),
                assigned("A", None),
                assigned("C", None)
            ]
        );
        assert_eq!(variables("").unwrap(), Vec::<Assigned>::new());
        assert_eq!(variables("# only\n\n").unwrap(), Vec::<Assigned>::new());
    }

    #[test]
    fn marks_variables_with_an_open_end() {
        let (quote, backslash) = (Some(OpenEnd::Quote), Some(OpenEnd::Backslash));
        let text = "A=\"open\nB=\"closed\"\nC='x'\nC='y\nD=\"a\\\"\"\nE='y\nE='x'\nF=a\\\nF='y\n";
        assert_eq!(
            variables(text).unwrap(),
            [
                assigned("A", quote),
                assigned("B", None),
                assigned("C", quote),
                assigned("D", None),
                assigned("E", quote),
                assigned("F", backslash)
            ]
        );
        assert_eq!(variables("A=\"x\r\n").unwrap(), [assigned("A", quote)]);
        assert_eq!(variables("A=\"x\"\r\n").unwrap(), [assigned("A", None)]);
        assert_eq!(variables("A=x\\\r\n").unwrap(), [assigned("A", backslash)]);
        assert_eq!(variables("A=x\\").unwrap(), [assigned("A", backslash)]);
    }

    #[test]
    fn lists_export_as_a_variable_name() {
        assert_eq!(
            variables("export=1\nexport A=2\n").unwrap(),
            [assigned("export", None), assigned("A", None)]
        );
    }

    #[test]
    fn variables_rejects_unparseable_lines_by_number() {
        assert_eq!(
            variables("A=1\n# c\nsecret garbage\n"),
            Err(Unreadable::Unparseable { line: 3 })
        );
    }

    /// Stands in for encryption: `<NAME:value length>`.
    fn fake_encrypt() -> impl FnMut(&str, &str) -> Result<String> {
        |var, value| Ok(format!("<{var}:{}>", value.len()))
    }

    #[test]
    fn encrypts_only_secret_values() {
        let text = "# c\r\nexport A=one\r\nB = two\nA=three\n\nC=\"x\" # y";
        let out = encrypt_values(text, &vars(&["A", "C"]), fake_encrypt()).unwrap();
        assert_eq!(out, "# c\r\nexport A=<A:3>\r\nB = two\nA=<A:5>\n\nC=<C:7>");
    }

    #[test]
    fn rejects_without_echoing_values() {
        let err =
            encrypt_values("A=1\nsecret garbage\n", &vars(&["A"]), fake_encrypt()).unwrap_err();
        assert!(matches!(err, Error::UnparseableLine { line: 2 }));
        assert!(!err.to_string().contains("garbage"));

        let err = encrypt_values("A='sec\n", &vars(&["A"]), fake_encrypt()).unwrap_err();
        assert!(matches!(err, Error::UnclosedQuote { line: 1, .. }));
        assert!(!err.to_string().contains("sec"));

        for next in ["MORE==", "#more"] {
            let text = format!("B=1\nA=sec\\\n{next}\n");
            let err = encrypt_values(&text, &vars(&["A"]), fake_encrypt()).unwrap_err();
            assert_eq!(
                err.to_string(),
                "value of 'A' on line 2 ends with a backslash, which can join the next line to it"
            );
        }
        let err =
            encrypt_values("A=\\\"sec\"\nB=more\"\n", &vars(&["A"]), fake_encrypt()).unwrap_err();
        assert!(matches!(err, Error::UnclosedQuote { line: 1, .. }));

        for other in ["B='open\n", "B=open\\\n"] {
            assert!(encrypt_values(other, &vars(&["A"]), fake_encrypt()).is_ok());
        }

        assert!(matches!(
            encrypt_values("\u{feff}A=1", &vars(&["A"]), fake_encrypt()),
            Err(Error::UnparseableLine { line: 1 })
        ));
    }

    #[test]
    fn unparseable_lines_take_precedence_over_open_quotes() {
        assert!(matches!(
            encrypt_values("A=\"l1\nl2\"\n", &vars(&["A"]), fake_encrypt()),
            Err(Error::UnparseableLine { line: 2 })
        ));
        assert!(matches!(
            encrypt_values("A=\"l1\n#l2\"\n", &vars(&["A"]), fake_encrypt()),
            Err(Error::UnclosedQuote { line: 1, .. })
        ));
    }

    #[test]
    fn decrypts_only_tokens_of_secret_vars() {
        let text = "A=ENC[AA==]\nB=ENC[AA==]\nA=plain\nA= ENC[AA==]\nbad line\n";
        let out = decrypt_values(text, &vars(&["A"]), |var, token, line| {
            Ok(format!("{var}{line}{}", token.len()))
        })
        .unwrap();
        assert_eq!(out, "A=A19\nB=ENC[AA==]\nA=plain\nA= ENC[AA==]\nbad line\n");
    }
}
