//! Signs that a file holds secrets, to warn before it is added without encryption or sent where
//! the remote can read them. A warning names variables but never holds their values, and never
//! decides the encryption.

use std::collections::BTreeSet;

use crate::data::entry::Encryption;
use crate::data::syntax::dotenv::{self, LineKind};

/// Words that mark a secret anywhere in a lowercase name.
const ANYWHERE: [&str; 8] = [
    "secret",
    "token",
    "password",
    "passwd",
    "credential",
    "private",
    "apikey",
    "api_key",
];

/// Words that mark a secret only as a whole `_`-separated part of a name.
const WHOLE: [&str; 3] = ["pass", "key", "dsn"];

/// Services whose address, joined to one of [`SERVICE_ADDRESSES`] directly or with `_`, marks a
/// secret.
const SERVICES: [&str; 10] = [
    "database",
    "db",
    "postgres",
    "postgresql",
    "mysql",
    "mongo",
    "mongodb",
    "redis",
    "amqp",
    "rabbitmq",
];

const SERVICE_ADDRESSES: [&str; 3] = ["url", "uri", "dsn"];

/// Connection strings: one of these joined to one of [`CONNECTION_FORMS`] directly or with `_`.
const CONNECTIONS: [&str; 2] = ["conn", "connection"];

const CONNECTION_FORMS: [&str; 2] = ["str", "uri"];

/// What looks secret in one file.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SecretWarning {
    /// Assigned names that look like they hold secrets, sorted, each once.
    pub names: Vec<String>,
    /// A line opens a PEM private key.
    pub private_key: bool,
}

impl SecretWarning {
    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && !self.private_key
    }
}

/// The secret-looking names assigned in `NAME=value` or `name = value` lines of `bytes`, and
/// whether a line opens a PEM private key. Lines from `-----BEGIN ` to the next `-----END `, both
/// included, are never names. Bytes that are not UTF-8 are read as replacement characters.
pub fn scan(bytes: &[u8]) -> SecretWarning {
    let text = String::from_utf8_lossy(bytes);
    let mut names = BTreeSet::new();
    let mut in_block = false;
    for (raw, line) in text.lines().zip(dotenv::lines(&text)) {
        let trimmed = raw.trim();
        if in_block {
            in_block = !trimmed.starts_with("-----END ");
            continue;
        }
        if trimmed.starts_with("-----BEGIN ") {
            in_block = true;
            continue;
        }
        if let LineKind::Assignment { var, .. } = line.kind
            && is_secret_name(var)
        {
            names.insert(var);
        }
    }
    SecretWarning {
        names: names.into_iter().map(str::to_owned).collect(),
        private_key: text.lines().any(opens_private_key),
    }
}

/// What of [`scan`] the store of `bytes` under `encryption` leaves readable: nothing for file
/// encryption, everything for none, and for values encryption the names whose values it does not
/// encrypt.
pub fn readable(encryption: &Encryption, bytes: &[u8]) -> SecretWarning {
    match encryption {
        Encryption::File => SecretWarning::default(),
        Encryption::None => scan(bytes),
        Encryption::Values(secrets) => {
            let encrypted = secrets.identifiers();
            let mut names = scan(bytes).names;
            names.retain(|name| !encrypted.contains(&name.as_str()));
            SecretWarning {
                names,
                private_key: false,
            }
        }
    }
}

/// What `sent` leaves readable that some of `baselines` did not: its names missing from any
/// baseline, and its private key when a baseline has none. All of `sent` without baselines.
pub fn newly_readable(baselines: &[SecretWarning], sent: &SecretWarning) -> SecretWarning {
    let all = baselines.is_empty();
    let names = sent
        .names
        .iter()
        .filter(|name| all || baselines.iter().any(|b| !b.names.contains(name)))
        .cloned()
        .collect();
    let new_key = all || baselines.iter().any(|b| !b.private_key);
    SecretWarning {
        names,
        private_key: sent.private_key && new_key,
    }
}

/// Whether `name`, compared without ASCII case, looks like it names a secret.
fn is_secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let parts: Vec<&str> = name.split('_').collect();
    ANYWHERE.iter().any(|word| name.contains(word))
        || parts.iter().any(|part| WHOLE.contains(part))
        || parts.iter().skip(1).any(|part| *part == "pw")
        || joined(&name, &SERVICES, &SERVICE_ADDRESSES)
        || joined(&name, &CONNECTIONS, &CONNECTION_FORMS)
}

/// Whether `name` contains one of `firsts` followed by one of `seconds`, directly or after `_`.
fn joined(name: &str, firsts: &[&str], seconds: &[&str]) -> bool {
    firsts.iter().any(|first| {
        seconds.iter().any(|second| {
            name.contains(&format!("{first}{second}"))
                || name.contains(&format!("{first}_{second}"))
        })
    })
}

/// Whether `line` opens a PEM private key, such as `-----BEGIN OPENSSH PRIVATE KEY-----`.
fn opens_private_key(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("-----BEGIN ") && line.contains("PRIVATE KEY")
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::data::syntax::{Secrets, Syntax};

    fn values(names: &[&str]) -> Encryption {
        let names = names.iter().map(|name| (*name).to_owned()).collect();
        Encryption::Values(Secrets::new(Syntax::Dotenv, names).unwrap())
    }

    fn warning(names: &[&str], private_key: bool) -> SecretWarning {
        SecretWarning {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            private_key,
        }
    }

    #[test]
    fn the_remote_reads_what_the_encryption_leaves() {
        let text = b"API_KEY=1\nDB_PASS=2\nPATH=/bin\n";
        assert!(readable(&Encryption::File, text).is_empty());
        assert_eq!(
            readable(&Encryption::None, text),
            warning(&["API_KEY", "DB_PASS"], false)
        );
        assert_eq!(
            readable(&values(&["API_KEY"]), text),
            warning(&["DB_PASS"], false)
        );
        let key = b"-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n-----END OPENSSH PRIVATE KEY-----\n";
        assert!(readable(&Encryption::None, key).private_key);
        assert!(readable(&Encryption::File, key).is_empty());
    }

    #[test]
    fn only_what_some_baseline_did_not_leave_readable_is_new() {
        let sent = warning(&["API_KEY", "TOKEN"], true);
        assert_eq!(newly_readable(&[], &sent), sent, "no baseline");
        assert!(newly_readable(std::slice::from_ref(&sent), &sent).is_empty());
        assert_eq!(
            newly_readable(&[warning(&["TOKEN"], true)], &sent),
            warning(&["API_KEY"], false)
        );
        assert_eq!(
            newly_readable(&[sent.clone(), warning(&["TOKEN"], false)], &sent),
            warning(&["API_KEY"], true),
            "missing from one of several baselines"
        );
        assert!(newly_readable(&[warning(&[], false)], &SecretWarning::default()).is_empty());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn warnings_never_hold_values(
            lines in prop::collection::vec(
                (
                    prop::sample::select(vec!["API_KEY", "TOKEN", "PATH", "db_url", "x"]),
                    prop::sample::select(vec!["=", " = "]),
                    prop::sample::select(vec!["", "export ", "# "]),
                    any::<bool>(),
                    prop::sample::select(vec![
                        "",
                        "-----BEGIN RSA PRIVATE KEY-----\n",
                        "-----END RSA PRIVATE KEY-----\n",
                    ]),
                ),
                0..8,
            ),
            noise in prop::collection::vec(any::<u8>(), 0..64),
            encrypted in prop::sample::subsequence(vec!["API_KEY", "TOKEN"], 1..=2),
        ) {
            let mut bytes = Vec::new();
            for (index, (name, equals, prefix, quoted, pem)) in lines.iter().enumerate() {
                bytes.extend(pem.as_bytes());
                let value = format!("VALUE{index}MARK");
                let value = if *quoted { format!("\"{value}\"") } else { value };
                bytes.extend(format!("{prefix}{name}{equals}{value}\n").into_bytes());
            }
            bytes.extend(&noise);
            let warnings = [
                scan(&bytes),
                readable(&Encryption::None, &bytes),
                readable(&values(&encrypted), &bytes),
            ];
            for warning in &warnings {
                prop_assert!(!warning.names.iter().any(|name| name.contains("MARK")));
            }
            let new = newly_readable(&warnings[1..], &warnings[0]);
            prop_assert!(new.names.iter().all(|name| warnings[0].names.contains(name)));
        }
    }

    #[test]
    fn secret_names_are_judged_by_the_table() {
        let secret = [
            "GITHUB_TOKEN",
            "github_token",
            "DB_PASSWORD",
            "PASSWD",
            "DB_PASS",
            "PASS",
            "AWS_CREDENTIALS",
            "PRIVATE_KEY_PATH",
            "APIKEY",
            "API_KEY",
            "KEY",
            "KEY_ID",
            "SSH_KEY_PATH",
            "MY_PW",
            "DATABASE_URL",
            "DB_URI",
            "POSTGRESQL_URL",
            "MONGODB_URI",
            "REDIS_URL",
            "DSN",
            "SENTRY_DSN",
            "CONN_STR",
            "CONNECTION_STRING",
            "token",
        ];
        for name in secret {
            assert!(is_secret_name(name), "{name} should look secret");
        }
        let plain = [
            "PATH",
            "HOME",
            "EDITOR",
            "MONKEY",
            "KEYBOARD",
            "PASSAGE",
            "BYPASS",
            "PW",
            "PW_X",
            "DB_HOST",
            "ZSH_THEME",
            "name",
            "email",
        ];
        for name in plain {
            assert!(!is_secret_name(name), "{name} should not look secret");
        }
    }

    #[test]
    fn assignments_and_private_keys_are_found_without_values() {
        let text = "export API_KEY=abc123\nPATH=/bin\n\ttoken = gho_x\r\nDB_PASS=1\nAPI_KEY=2\n";
        let warning = scan(text.as_bytes());
        assert_eq!(warning.names, ["API_KEY", "DB_PASS", "token"]);
        assert!(!warning.private_key);
        assert!(!format!("{warning:?}").contains("abc123"));

        let key =
            scan(b"-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n-----END OPENSSH PRIVATE KEY-----\n");
        assert!(key.private_key);
        assert!(!key.is_empty());
        for public in [
            "-----BEGIN PUBLIC KEY-----\n",
            "-----BEGIN CERTIFICATE-----\n",
        ] {
            assert!(scan(public.as_bytes()).is_empty(), "{public}");
        }
        assert!(scan(&[0xff, b'\n']).is_empty());
    }

    #[test]
    fn an_npm_registry_token_line_is_not_a_name() {
        assert!(scan(b"//registry.npmjs.org/:_authToken=abc\n").is_empty());
        assert_eq!(scan(b"_authToken=abc\n").names, ["_authToken"]);
    }

    #[test]
    fn lines_inside_a_pem_block_are_not_names() {
        let body = "QUFBQUFBtokenQUFBQUFBQUFB==";
        assert_eq!(
            scan(body.as_bytes()).names,
            ["QUFBQUFBtokenQUFBQUFBQUFB"],
            "base64 can look like NAME="
        );
        let key = format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{body}\n-----END OPENSSH PRIVATE KEY-----\n\
             API_KEY=1\n"
        );
        let warning = scan(key.as_bytes());
        assert_eq!(warning.names, ["API_KEY"]);
        assert!(warning.private_key);
        let cert = format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
        assert!(scan(cert.as_bytes()).is_empty());
    }
}
