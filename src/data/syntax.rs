//! File syntaxes for values encryption: one parser per syntax.

pub mod dotenv;

use serde::{Deserialize, Serialize};

use crate::Result;

/// The syntax of a file under values encryption.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Syntax {
    Dotenv,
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
    pub(crate) fn into_names(self) -> Vec<String> {
        match self {
            Self::Dotenv(vars) => vars.into_iter().map(String::from).collect(),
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
    use crate::Error;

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
        assert_eq!(secrets.into_names(), ["A", "B"]);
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
