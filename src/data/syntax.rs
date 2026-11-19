//! File syntaxes for values encryption: one parser per syntax.

pub mod dotenv;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// The syntax of a file under values encryption.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "&'static str")]
pub enum Syntax {
    Dotenv,
}

impl Syntax {
    const ALL: [Self; 1] = [Self::Dotenv];

    /// The name written in `entries/<id>.toml` and authenticated by stores.
    pub fn name(self) -> &'static str {
        match self {
            Self::Dotenv => "dotenv",
        }
    }

    /// The variables a file assigns, each once, in the order of their first assignment.
    pub(crate) fn variables(
        self,
        bytes: &[u8],
    ) -> std::result::Result<Vec<dotenv::Assigned>, Unreadable> {
        let text = std::str::from_utf8(bytes).map_err(|_| Unreadable::NotUtf8)?;
        match self {
            Self::Dotenv => dotenv::variables(text),
        }
    }
}

/// Why [`Syntax::variables`] cannot read a file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Unreadable {
    /// The content is not UTF-8.
    NotUtf8,
    /// Line `line`, counted from 1, is not one the syntax can read.
    Unparseable { line: usize },
}

impl TryFrom<String> for Syntax {
    type Error = Error;

    fn try_from(name: String) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|syntax| syntax.name() == name)
            .ok_or(Error::InvalidEntry("unknown syntax"))
    }
}

impl From<Syntax> for &'static str {
    fn from(syntax: Syntax) -> Self {
        syntax.name()
    }
}

/// The identifiers whose values are encrypted, checked by the rules of their syntax.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Secrets {
    Dotenv(dotenv::SecretVars),
}

impl Secrets {
    /// Fails on an empty list, a duplicate or an identifier the syntax does not allow.
    pub fn new(syntax: Syntax, identifiers: Vec<String>) -> Result<Self> {
        match syntax {
            Syntax::Dotenv => {
                let vars = identifiers
                    .into_iter()
                    .map(dotenv::VarName::try_from)
                    .collect::<Result<Vec<_>>>()?;
                Ok(Self::Dotenv(vars.try_into()?))
            }
        }
    }

    pub fn syntax(&self) -> Syntax {
        match self {
            Self::Dotenv(_) => Syntax::Dotenv,
        }
    }

    /// The identifiers in sorted order.
    pub fn identifiers(&self) -> Vec<&str> {
        match self {
            Self::Dotenv(vars) => vars.names().collect(),
        }
    }

    /// Replaces every secret value with `encrypt(identifier, value)`.
    pub(crate) fn encrypt_values(
        &self,
        text: &str,
        encrypt: impl FnMut(&str, &str) -> Result<String>,
    ) -> Result<String> {
        match self {
            Self::Dotenv(vars) => dotenv::encrypt_values(text, vars, encrypt),
        }
    }

    /// Replaces every secret value that is a token with `decrypt(identifier, token, line)`.
    pub(crate) fn decrypt_values(
        &self,
        text: &str,
        decrypt: impl FnMut(&str, &str, usize) -> Result<String>,
    ) -> Result<String> {
        match self {
            Self::Dotenv(vars) => dotenv::decrypt_values(text, vars, decrypt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dotenv_secrets(identifiers: &[&str]) -> Result<Secrets> {
        Secrets::new(
            Syntax::Dotenv,
            identifiers.iter().map(|&i| i.to_owned()).collect(),
        )
    }

    #[test]
    fn dotenv_names_are_checked_and_sorted() {
        let secrets = dotenv_secrets(&["B", "A"]).unwrap();
        assert_eq!(secrets.syntax(), Syntax::Dotenv);
        assert_eq!(secrets.syntax().name(), "dotenv");
        assert_eq!(secrets.identifiers(), ["A", "B"]);
        assert!(matches!(dotenv_secrets(&[]), Err(Error::InvalidEntry(_))));
        assert!(matches!(
            dotenv_secrets(&["A", "A"]),
            Err(Error::DuplicateIdentifier(_))
        ));
        assert!(matches!(
            dotenv_secrets(&["1A"]),
            Err(Error::InvalidVarName(_))
        ));
    }

    #[test]
    fn variables_reject_non_utf8() {
        assert_eq!(
            Syntax::Dotenv.variables(b"A=\xff\n"),
            Err(Unreadable::NotUtf8)
        );
        let vars = Syntax::Dotenv.variables(b"A=1\n").unwrap();
        assert_eq!(vars.len(), 1);
        assert_eq!(vars[0].name, "A");
    }
}
