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
    pub fn syntax(&self) -> Syntax {
        match self {
            Self::Dotenv(_) => Syntax::Dotenv,
        }
    }

    /// Fails on an empty list, a duplicate or a name the syntax does not allow.
    pub fn new(syntax: Syntax, names: Vec<String>) -> Result<Self> {
        match syntax {
            Syntax::Dotenv => {
                let vars = names
                    .into_iter()
                    .map(dotenv::VarName::try_from)
                    .collect::<Result<Vec<_>>>()?;
                Ok(Self::Dotenv(vars.try_into()?))
            }
        }
    }

    /// The identifiers in sorted order.
    pub fn names(&self) -> Vec<&str> {
        match self {
            Self::Dotenv(vars) => vars.names().collect(),
        }
    }

    /// Replaces every secret value with `seal(identifier, value)`.
    pub(crate) fn encode(
        &self,
        text: &str,
        seal: impl FnMut(&str, &str) -> Result<String>,
    ) -> Result<String> {
        match self {
            Self::Dotenv(vars) => dotenv::encode(text, vars, seal),
        }
    }

    /// Replaces every secret value that is a token with `open(identifier, token, line)`.
    pub(crate) fn decode(
        &self,
        text: &str,
        open: impl FnMut(&str, &str, usize) -> Result<String>,
    ) -> Result<String> {
        match self {
            Self::Dotenv(vars) => dotenv::decode(text, vars, open),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dotenv_secrets(names: &[&str]) -> Result<Secrets> {
        Secrets::new(
            Syntax::Dotenv,
            names.iter().map(|&n| n.to_owned()).collect(),
        )
    }

    #[test]
    fn dotenv_names_are_checked_and_sorted() {
        let secrets = dotenv_secrets(&["B", "A"]).unwrap();
        assert_eq!(secrets.syntax(), Syntax::Dotenv);
        assert_eq!(secrets.syntax().name(), "dotenv");
        assert_eq!(secrets.names(), ["A", "B"]);
        assert!(matches!(dotenv_secrets(&[]), Err(Error::InvalidEntry(_))));
        assert!(matches!(
            dotenv_secrets(&["A", "A"]),
            Err(Error::DuplicateSecret(_))
        ));
        assert!(matches!(
            dotenv_secrets(&["1A"]),
            Err(Error::InvalidVarName(_))
        ));
    }
}
