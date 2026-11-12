//! Converts between a home file's bytes and the bytes stored in `store/<id>`.

use crate::crypto::{StoreKeys, file, values};
use crate::data::entry::{Encryption, EntryId};
use crate::{Error, Result};

/// Encodes `plaintext` for storage. `keys` is needed unless `encryption` is none.
pub fn encode(
    id: EntryId,
    encryption: &Encryption,
    keys: Option<&StoreKeys>,
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    match encryption {
        Encryption::None => Ok(plaintext.to_vec()),
        Encryption::File => file::seal(required(keys)?, &file_aad(id), plaintext),
        Encryption::Values(secrets) => {
            let keys = required(keys)?;
            let text = std::str::from_utf8(plaintext).map_err(|_| Error::NotUtf8)?;
            let encoded = secrets.encode(text, |var, value| {
                values::seal_token(keys, &value_aad(id, var), value)
            })?;
            Ok(encoded.into_bytes())
        }
    }
}

/// Reverses [`encode`].
pub fn decode(
    id: EntryId,
    encryption: &Encryption,
    keys: Option<&StoreKeys>,
    stored: &[u8],
) -> Result<Vec<u8>> {
    match encryption {
        Encryption::None => Ok(stored.to_vec()),
        Encryption::File => file::open(required(keys)?, &file_aad(id), stored),
        Encryption::Values(secrets) => {
            let keys = required(keys)?;
            if stored.starts_with(file::HEADER) {
                return Err(Error::EncryptionMismatch);
            }
            let text = std::str::from_utf8(stored).map_err(|_| Error::NotUtf8)?;
            let decoded = secrets.decode(text, |var, token, line| {
                values::open_token(keys, &value_aad(id, var), token).ok_or_else(|| {
                    Error::CorruptToken {
                        var: var.to_owned(),
                        line,
                    }
                })
            })?;
            Ok(decoded.into_bytes())
        }
    }
}

fn required(keys: Option<&StoreKeys>) -> Result<&StoreKeys> {
    keys.ok_or(Error::StoreKeysRequired)
}

/// Associated data for file encryption: the entry id as ASCII hex.
fn file_aad(id: EntryId) -> Vec<u8> {
    id.to_string().into_bytes()
}

/// Associated data for one value: `id hex ‖ 0x00 ‖ secret identifier`.
fn value_aad(id: EntryId, secret: &str) -> Vec<u8> {
    let mut aad = file_aad(id);
    aad.push(0);
    aad.extend_from_slice(secret.as_bytes());
    aad
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::crypto::DataKey;
    use crate::crypto::values::is_token;
    use crate::data::syntax::{Secrets, Syntax};

    fn id() -> EntryId {
        "0123456789ab".parse().unwrap()
    }

    fn keys() -> StoreKeys {
        StoreKeys::derive(&DataKey::from_bytes([5; 32]))
    }

    fn values_encryption(names: &[&str]) -> Encryption {
        let names = names.iter().map(|&n| n.to_owned()).collect();
        Encryption::Values(Secrets::new(Syntax::Dotenv, names).unwrap())
    }

    #[test]
    fn aad_bytes_match_the_spec() {
        assert_eq!(file_aad(id()), b"0123456789ab");
        assert_eq!(value_aad(id(), "NAME"), b"0123456789ab\0NAME");
    }

    #[test]
    fn aad_binds_entry_id_and_var_name() {
        let keys = keys();
        let encryption = values_encryption(&["A", "B"]);
        let stored = encode(id(), &encryption, Some(&keys), b"A=x\nB=y\n").unwrap();
        let stored = String::from_utf8(stored).unwrap();
        let a_token = stored.lines().next().unwrap().strip_prefix("A=").unwrap();
        let moved = format!("A={a_token}\nB={a_token}\n");
        assert!(matches!(
            decode(id(), &encryption, Some(&keys), moved.as_bytes()),
            Err(Error::CorruptToken { var, line: 2 }) if var == "B"
        ));

        let other: EntryId = "0123456789ac".parse().unwrap();
        assert!(matches!(
            decode(other, &encryption, Some(&keys), stored.as_bytes()),
            Err(Error::CorruptToken { line: 1, .. })
        ));
        let file = encode(id(), &Encryption::File, Some(&keys), b"x").unwrap();
        assert!(matches!(
            decode(other, &Encryption::File, Some(&keys), &file),
            Err(Error::CorruptStore)
        ));
    }

    #[test]
    fn no_encryption_is_identity_and_needs_no_keys() {
        let bytes = [0, 0xFF, b'a'];
        assert_eq!(
            encode(id(), &Encryption::None, None, &bytes).unwrap(),
            bytes
        );
        assert_eq!(
            decode(id(), &Encryption::None, None, &bytes).unwrap(),
            bytes
        );
    }

    #[test]
    fn round_trips_file_and_values_encryption() {
        let keys = keys();
        for (encryption, input) in [
            (Encryption::File, &b"\0binary\xff"[..]),
            (values_encryption(&["A"]), b"A=secret\r\nB=open\n"),
        ] {
            let stored = encode(id(), &encryption, Some(&keys), input).unwrap();
            assert_ne!(stored, input);
            assert_eq!(
                decode(id(), &encryption, Some(&keys), &stored).unwrap(),
                input
            );
        }
    }

    #[test]
    fn needs_store_keys_and_utf8() {
        let keys = keys();
        for encryption in [Encryption::File, values_encryption(&["A"])] {
            assert!(matches!(
                encode(id(), &encryption, None, b"A=1\n"),
                Err(Error::StoreKeysRequired)
            ));
            assert!(matches!(
                decode(id(), &encryption, None, b"A=1\n"),
                Err(Error::StoreKeysRequired)
            ));
        }
        assert!(matches!(
            encode(id(), &values_encryption(&["A"]), Some(&keys), b"A=\xff"),
            Err(Error::NotUtf8)
        ));
        assert!(matches!(
            decode(id(), &values_encryption(&["A"]), Some(&keys), b"A=\xff"),
            Err(Error::NotUtf8)
        ));
    }

    #[test]
    fn reports_corrupt_tokens_and_encryption_mismatch() {
        let keys = keys();
        let stored = encode(id(), &values_encryption(&["A"]), Some(&keys), b"X=1\nA=s\n").unwrap();
        let tampered = String::from_utf8(stored)
            .unwrap()
            .replace("ENC[", "ENC[AAAA");
        assert!(matches!(
            decode(
                id(),
                &values_encryption(&["A"]),
                Some(&keys),
                tampered.as_bytes()
            ),
            Err(Error::CorruptToken { line: 2, .. })
        ));

        let file = encode(id(), &Encryption::File, Some(&keys), b"A=1\n").unwrap();
        assert!(matches!(
            decode(id(), &values_encryption(&["A"]), Some(&keys), &file),
            Err(Error::EncryptionMismatch)
        ));
        assert!(matches!(
            decode(id(), &Encryption::File, Some(&keys), b"A=1\n"),
            Err(Error::EncryptionMismatch)
        ));
    }

    const VARS: [&str; 3] = ["A", "SECRET", "PLAIN"];

    /// A generated line. `assigns` is set for an assignment: the variable and the byte length of
    /// the text up to and including `=`.
    #[derive(Clone, Debug)]
    struct EnvLine {
        text: String,
        assigns: Option<(&'static str, usize)>,
    }

    fn env_line() -> impl Strategy<Value = EnvLine> {
        let other =
            prop_oneof!["[ \t]{0,3}", "[ \t]{0,2}#[a-zA-Z0-9 =\"']{0,12}"].prop_map(|text| {
                EnvLine {
                    text,
                    assigns: None,
                }
            });
        let assignment = (
            "[ \t]{0,2}",
            prop_oneof![Just(""), Just("export "), Just("export\t")],
            prop::sample::select(VARS.to_vec()),
            "[ \t]{0,2}",
            prop_oneof![
                "[a-zA-Z0-9 #=_.:/\\\\-]{0,16}",
                "\"[a-z #']{0,8}\"[ #a-z]{0,6}",
                "'[a-z #\"]{0,8}'",
                "[a-z]{0,4}\r[a-z]{0,4}",
                "[가-힣]{0,4}",
                "ENC\\[[A-Za-z0-9+/=]{0,8}\\]",
            ],
        )
            .prop_map(|(indent, export, var, space, value)| {
                let prefix = format!("{indent}{export}{var}{space}=");
                EnvLine {
                    assigns: Some((var, prefix.len())),
                    text: prefix + &value,
                }
            });
        prop_oneof![2 => other, 4 => assignment]
    }

    /// Text that is mostly dotenv-shaped, so encode accepts it often enough for decode to run.
    fn messy_text() -> impl Strategy<Value = String> {
        let line = prop_oneof![
            // Anything from an awkward alphabet; usually rejected.
            1 => "[A-Z_= \t#\"'\\\\\r\u{feff}가]{0,12}",
            // An assignment, to the secret `A` or not, with an awkward value.
            3 => "[ \t]{0,2}(export[ \t])?(A|B|AB)[ \t]?=[A-Z가=#\"' \t\\\\\r\u{feff}]{0,10}",
            // A value that already looks like a token.
            1 => "(A|B)=ENC\\[[A-Za-z0-9+/=]{0,8}\\]\r?",
            // Blank and comment lines.
            1 => "[ \t]{0,2}(#[A-Z \"']{0,6})?\r?",
        ];
        prop::collection::vec(line, 0..6).prop_map(|lines| lines.join("\n"))
    }

    /// The text and its generated lines, in order.
    fn env_text() -> impl Strategy<Value = (String, Vec<EnvLine>)> {
        (
            prop::collection::vec((env_line(), prop_oneof![Just("\n"), Just("\r\n")]), 0..12),
            any::<bool>(),
        )
            .prop_map(|(lines, final_newline)| {
                let mut text = String::new();
                for (line, end) in &lines {
                    text.push_str(&line.text);
                    text.push_str(end);
                }
                if !final_newline {
                    let end = lines.last().map_or("", |(_, end)| *end);
                    text.truncate(text.len() - end.len());
                }
                (text, lines.into_iter().map(|(line, _)| line).collect())
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn values_encryption_round_trips_and_changes_only_secret_values(
            (text, lines) in env_text(),
            secret in prop::sample::subsequence(VARS[..2].to_vec(), 1..=2),
        ) {
            let keys = keys();
            let encryption = values_encryption(&secret);

            let stored = encode(id(), &encryption, Some(&keys), text.as_bytes()).unwrap();
            let decoded = decode(id(), &encryption, Some(&keys), &stored).unwrap();
            prop_assert_eq!(&decoded, text.as_bytes());

            let stored = String::from_utf8(stored).unwrap();
            let before: Vec<&str> = text.split('\n').collect();
            let after: Vec<&str> = stored.split('\n').collect();
            prop_assert_eq!(before.len(), after.len());
            for (i, (old, new)) in before.iter().zip(&after).enumerate() {
                match lines.get(i).and_then(|line| line.assigns) {
                    Some((var, prefix)) if secret.contains(&var) => {
                        prop_assert_eq!(&new[..prefix], &old[..prefix]);
                        // A `\r` at the end of the line stays outside the token.
                        prop_assert!(is_token(new[prefix..].trim_end_matches('\r')), "{new:?}");
                    }
                    _ => prop_assert_eq!(old, new),
                }
            }
        }

        #[test]
        fn messy_text_is_rejected_or_round_trips(text in messy_text()) {
            let keys = keys();
            let encryption = values_encryption(&["A"]);
            if let Ok(stored) = encode(id(), &encryption, Some(&keys), text.as_bytes()) {
                let decoded = decode(id(), &encryption, Some(&keys), &stored).unwrap();
                prop_assert_eq!(decoded, text.as_bytes());
            }
        }
    }
}
