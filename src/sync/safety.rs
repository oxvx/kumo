//! Signs that a file holds secrets, to warn before it is added without encryption or sent where
//! the remote can read them. A warning names variables, holds commented-out values only as their
//! SHA-256, and never decides the encryption.

use std::collections::{BTreeMap, BTreeSet};

use crate::crypto::ContentHash;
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
    /// Commented-out values of names that are not in `names`.
    pub commented: Commented,
    /// A line opens a PEM private key.
    pub private_key: bool,
}

impl SecretWarning {
    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && self.commented.is_empty() && !self.private_key
    }
}

/// The names of commented-out assignments, each with the hashes of its values. A value is hashed
/// without the whitespace and quotes around it; one that is then empty, only `=` or a comment after
/// a space is left out.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Commented(BTreeMap<String, BTreeSet<ContentHash>>);

impl Commented {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The names, sorted, each once.
    pub fn names(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }

    /// The names to warn about: those that look like they hold secrets or are in `encrypted`,
    /// except those in `warned`.
    #[must_use]
    pub fn to_warn_about<S: AsRef<str>>(&self, encrypted: &[&str], warned: &[S]) -> Self {
        let to_warn_about = self.0.iter().filter(|(name, _)| {
            (is_secret_name(name) || encrypted.contains(&name.as_str()))
                && !warned.iter().any(|warned| warned.as_ref() == *name)
        });
        Self(
            to_warn_about
                .map(|(name, hashes)| (name.clone(), hashes.clone()))
                .collect(),
        )
    }

    fn insert(&mut self, name: &str, value: &str) {
        const AROUND: [char; 5] = [' ', '\t', '\r', '"', '\''];
        let trimmed = value.trim_start_matches(AROUND);
        let before = &value[..value.len() - trimmed.len()];
        let comment = trimmed.starts_with('#') && before.ends_with([' ', '\t']);
        let trimmed = trimmed.trim_end_matches(AROUND);
        if comment || trimmed.trim_matches('=').is_empty() {
            return;
        }
        let hash = ContentHash::of(trimmed.as_bytes());
        self.0.entry(name.to_owned()).or_default().insert(hash);
    }

    fn contains(&self, name: &str, hash: &ContentHash) -> bool {
        self.0.get(name).is_some_and(|hashes| hashes.contains(hash))
    }
}

/// What looks secret in `bytes` stored without encryption: the secret-looking names assigned in
/// `NAME=value` or `name = value` lines, those assigned only in comments, and whether a line opens
/// a PEM private key. Lines from `-----BEGIN ` to the next `-----END `, both included, are never
/// names. Bytes that are not UTF-8 are read as replacement characters.
pub fn scan(bytes: &[u8]) -> SecretWarning {
    scan_all(bytes).0
}

/// [`scan`] of `bytes`, and every commented-out assignment of them, whatever its name.
pub fn scan_all(bytes: &[u8]) -> (SecretWarning, Commented) {
    let text = String::from_utf8_lossy(bytes);
    let mut names = BTreeSet::new();
    let mut commented = Commented::default();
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
        match line.kind {
            LineKind::Assignment { var, .. } if is_secret_name(var) => {
                names.insert(var);
            }
            LineKind::Comment => {
                if let Some((name, value)) = dotenv::commented_out(raw) {
                    commented.insert(name, value);
                }
            }
            _ => {}
        }
    }
    let names: Vec<String> = names.into_iter().map(str::to_owned).collect();
    let warning = SecretWarning {
        commented: commented.to_warn_about(&[], &names),
        names,
        private_key: text.lines().any(opens_private_key),
    };
    (warning, commented)
}

/// What of `bytes` the store under `encryption` leaves readable: nothing for file encryption,
/// [`scan`] for none, and for values encryption the names whose values it does not encrypt and the
/// commented-out values of names that look like they hold secrets or that it encrypts.
pub fn readable(encryption: &Encryption, bytes: &[u8]) -> SecretWarning {
    match encryption {
        Encryption::File => SecretWarning::default(),
        Encryption::None => scan(bytes),
        Encryption::Values(secrets) => {
            let encrypted = secrets.identifiers();
            let (SecretWarning { mut names, .. }, commented) = scan_all(bytes);
            names.retain(|name| !encrypted.contains(&name.as_str()));
            SecretWarning {
                commented: commented.to_warn_about(&encrypted, &names),
                names,
                private_key: false,
            }
        }
    }
}

/// What `sent` leaves readable that some of `baselines` did not: its names missing from any
/// baseline, its commented-out values that a baseline has neither in `commented` nor under a name
/// in `names`, and its private key when a baseline has none. All of `sent` without baselines.
pub fn newly_readable(baselines: &[SecretWarning], sent: &SecretWarning) -> SecretWarning {
    let all = baselines.is_empty();
    let mut commented = sent.commented.clone();
    commented.0.retain(|name, hashes| {
        hashes.retain(|hash| {
            all || baselines
                .iter()
                .any(|b| !b.names.contains(name) && !b.commented.contains(name, hash))
        });
        !hashes.is_empty()
    });
    let names = sent
        .names
        .iter()
        .filter(|name| all || baselines.iter().any(|b| !b.names.contains(name)))
        .cloned()
        .collect();
    let new_key = all || baselines.iter().any(|b| !b.private_key);
    SecretWarning {
        names,
        commented,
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
            ..SecretWarning::default()
        }
    }

    #[test]
    fn commented_out_values_are_secret_by_their_name_or_when_it_is_encrypted() {
        let text = b"#API_KEY=1\n# PORT=80\n#HOST=h\n#TOKEN=\n# TOKEN = ''\n#QUFBtoken==\n\
            API_KEY=2\nPORT=81\nDB_PASS=3\n#DB_PASS=4\n";
        let commented = |encryption| {
            let warning = readable(&encryption, text);
            let names: Vec<String> = warning
                .commented
                .names()
                .into_iter()
                .map(str::to_owned)
                .collect();
            (warning.names, names)
        };
        let owned = |names: &[&str]| names.iter().map(|&n| n.to_owned()).collect::<Vec<_>>();
        assert_eq!(
            commented(Encryption::None),
            (owned(&["API_KEY", "DB_PASS"]), owned(&[])),
            "the names are warned about already"
        );
        assert_eq!(
            commented(values(&["API_KEY", "PORT"])),
            (owned(&["DB_PASS"]), owned(&["API_KEY", "PORT"]))
        );
        assert_eq!(commented(Encryption::File), (owned(&[]), owned(&[])));

        let only_comments = scan(b"#API_KEY=1\n#PORT=80\n");
        assert_eq!(only_comments.commented.names(), ["API_KEY"]);
        assert!(!only_comments.is_empty());
        for empty in ["", " # note", "\"\" # note", "\t#", "=="] {
            let text = format!("#API_KEY={empty}\n");
            assert!(scan(text.as_bytes()).is_empty(), "{text}");
        }
        assert!(
            !scan(b"#API_KEY=#1\n").is_empty(),
            "a value starting with #"
        );
        let block = b"-----BEGIN X-----\n#API_KEY=1\n-----END X-----\n";
        assert!(scan(block).is_empty(), "lines of a PEM block");
    }

    #[test]
    fn a_commented_out_value_is_new_when_a_baseline_did_not_leave_it_readable() {
        let sent = scan(b"#API_KEY=1\n#API_KEY=2\n");
        let new = |baselines: &[&[u8]]| {
            let baselines: Vec<_> = baselines.iter().map(|bytes| scan(bytes)).collect();
            newly_readable(&baselines, &sent)
        };
        assert_eq!(new(&[]), sent, "no baseline");
        assert!(new(&[b"## API_KEY = '2'\n#API_KEY=\"1\"\n"]).is_empty());
        assert_eq!(new(&[b"#API_KEY=1\n"]), scan(b"#API_KEY=2\n"));
        assert!(new(&[b"API_KEY=0\n"]).is_empty(), "the name was readable");
        assert_eq!(
            new(&[b"API_KEY=0\n", b"#API_KEY=2\n"]),
            scan(b"#API_KEY=1\n"),
            "missing from one of several baselines"
        );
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
                let shown = format!("{warning:?}");
                prop_assert!(!shown.contains("MARK"), "{}", shown);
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
