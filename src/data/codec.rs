//! Converts between a home file's bytes and the bytes stored in `store/<id>`.
//!
//! A store is a 6-byte header naming the encryption, then a body that authenticates the entry's
//! fields as well as the content: a store decodes only with the entry it was encoded for.

use crate::crypto::{StoreKeys, file, mac, values};
use crate::data::entry::{Encryption, Entry, EntryId};
use crate::{Error, Result};

const HEADER_LEN: usize = 6;
const HEADER_NONE: &[u8; HEADER_LEN] = b"KUMO1N";
const HEADER_VALUES: &[u8; HEADER_LEN] = b"KUMO1V";
const HEADER_FILE: &[u8; HEADER_LEN] = b"KUMO1F";
const HEADERS: [&[u8; HEADER_LEN]; 3] = [HEADER_NONE, HEADER_VALUES, HEADER_FILE];

/// First field of every entry context.
const CONTEXT_LABEL: &[u8] = b"kumo-v1 entry";

/// Encodes `plaintext` as the store of entry `id`. For values, content that is not UTF-8 or does
/// not parse fails with [`Error::CannotEncode`] naming the entry's path.
pub fn encode(id: EntryId, entry: &Entry, keys: &StoreKeys, plaintext: &[u8]) -> Result<Vec<u8>> {
    let context = entry_context(id, entry);
    let body = match &entry.encryption {
        Encryption::None => add_mac(keys, &context, plaintext),
        Encryption::File => file::encrypt(keys, &context, plaintext)?,
        Encryption::Values(secrets) => {
            let text =
                std::str::from_utf8(plaintext).map_err(|_| in_content(entry, Error::NotUtf8))?;
            let encoded = secrets
                .encrypt_values(text, |identifier, value| {
                    values::encrypt_token(keys, &token_aad(&context, identifier), value)
                })
                .map_err(|error| in_content(entry, error))?;
            add_mac(keys, &context, encoded.as_bytes())
        }
    };
    Ok([header(&entry.encryption).as_slice(), &body].concat())
}

/// Fails with the error that [`encode`] returns for `entry` and `plaintext` with any keys: for
/// values, [`Error::CannotEncode`] whose source is [`Error::NotUtf8`], [`Error::UnparseableLine`],
/// [`Error::UnclosedQuote`] or [`Error::TrailingBackslash`].
pub(crate) fn check_encodable(entry: &Entry, plaintext: &[u8]) -> Result<()> {
    match &entry.encryption {
        Encryption::None | Encryption::File => Ok(()),
        Encryption::Values(secrets) => {
            let text =
                std::str::from_utf8(plaintext).map_err(|_| in_content(entry, Error::NotUtf8))?;
            secrets
                .encrypt_values(text, |_, _| Ok(String::new()))
                .map_err(|error| in_content(entry, error))?;
            Ok(())
        }
    }
}

/// Wraps an error about the content of `entry`'s home file in [`Error::CannotEncode`]; any other
/// error is returned unchanged.
fn in_content(entry: &Entry, error: Error) -> Error {
    match error {
        Error::NotUtf8
        | Error::UnparseableLine { .. }
        | Error::UnclosedQuote { .. }
        | Error::TrailingBackslash { .. } => Error::CannotEncode {
            path: entry.path.to_string(),
            source: Box::new(error),
        },
        other => other,
    }
}

/// Reverses [`encode`]. Fails with [`Error::EncryptionMismatch`] when the store was encoded for
/// another encryption, and [`Error::CorruptStore`] when it does not authenticate with `entry`.
pub fn decode(id: EntryId, entry: &Entry, keys: &StoreKeys, stored: &[u8]) -> Result<Vec<u8>> {
    let (found, body) = split_header(stored)?;
    if found != header(&entry.encryption) {
        return Err(Error::EncryptionMismatch);
    }
    let context = entry_context(id, entry);
    match &entry.encryption {
        Encryption::None => strip_verified_mac(keys, &context, body).map(<[u8]>::to_vec),
        Encryption::File => file::decrypt(keys, &context, body).ok_or(Error::CorruptStore),
        Encryption::Values(secrets) => {
            let text = strip_verified_mac(keys, &context, body)?;
            let text = std::str::from_utf8(text).map_err(|_| Error::NotUtf8)?;
            let decoded = secrets.decrypt_values(text, |identifier, token, line| {
                values::decrypt_token(keys, &token_aad(&context, identifier), token).ok_or_else(
                    || Error::CorruptToken {
                        identifier: identifier.to_owned(),
                        line,
                    },
                )
            })?;
            Ok(decoded.into_bytes())
        }
    }
}

fn header(encryption: &Encryption) -> &'static [u8; HEADER_LEN] {
    match encryption {
        Encryption::None => HEADER_NONE,
        Encryption::Values(_) => HEADER_VALUES,
        Encryption::File => HEADER_FILE,
    }
}

/// The header and the body. [`Error::CorruptStore`] for an unknown header.
fn split_header(stored: &[u8]) -> Result<(&[u8; HEADER_LEN], &[u8])> {
    let (found, body) = stored.split_first_chunk().ok_or(Error::CorruptStore)?;
    if HEADERS.contains(&found) {
        Ok((found, body))
    } else {
        Err(Error::CorruptStore)
    }
}

/// `MAC(context ‖ bytes) ‖ bytes`.
fn add_mac(keys: &StoreKeys, context: &[u8], bytes: &[u8]) -> Vec<u8> {
    [mac::compute(keys, context, bytes).as_slice(), bytes].concat()
}

/// The bytes of a body made by [`add_mac`]. [`Error::CorruptStore`] unless it authenticates.
fn strip_verified_mac<'a>(keys: &StoreKeys, context: &[u8], body: &'a [u8]) -> Result<&'a [u8]> {
    let (found, bytes) = body
        .split_at_checked(mac::MAC_LEN)
        .ok_or(Error::CorruptStore)?;
    if mac::verify(keys, context, bytes, found) {
        Ok(bytes)
    } else {
        Err(Error::CorruptStore)
    }
}

/// The fields of entry `id` that its store authenticates, each length-prefixed:
/// [`CONTEXT_LABEL`], id, path, permissions, encryption, then for values the syntax, the number of
/// identifiers and each identifier in sorted order.
fn entry_context(id: EntryId, entry: &Entry) -> Vec<u8> {
    let mut context = Vec::new();
    push_field(&mut context, CONTEXT_LABEL);
    push_field(&mut context, id.to_string().as_bytes());
    push_field(&mut context, entry.path.as_str().as_bytes());
    push_field(&mut context, entry.permissions.to_string().as_bytes());
    push_field(&mut context, entry.encryption.name().as_bytes());
    if let Encryption::Values(secrets) = &entry.encryption {
        push_field(&mut context, secrets.syntax().name().as_bytes());
        let identifiers = secrets.identifiers();
        push_len(&mut context, identifiers.len());
        for identifier in identifiers {
            push_field(&mut context, identifier.as_bytes());
        }
    }
    context
}

/// Associated data for one value: the entry context, then the identifier as a field.
fn token_aad(context: &[u8], identifier: &str) -> Vec<u8> {
    let mut aad = context.to_vec();
    push_field(&mut aad, identifier.as_bytes());
    aad
}

/// Appends `bytes`, preceded by their length.
fn push_field(out: &mut Vec<u8>, bytes: &[u8]) {
    push_len(out, bytes.len());
    out.extend_from_slice(bytes);
}

/// Appends `len` as a big-endian u32.
fn push_len(out: &mut Vec<u8>, len: usize) {
    let len = u32::try_from(len).expect("entry fields are far shorter than 4 GiB");
    out.extend_from_slice(&len.to_be_bytes());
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

    fn entry(encryption: Encryption) -> Entry {
        Entry {
            path: "~/.env".parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption,
        }
    }

    fn values_entry(identifiers: &[&str]) -> Entry {
        let identifiers = identifiers.iter().map(|&i| i.to_owned()).collect();
        entry(Encryption::Values(
            Secrets::new(Syntax::Dotenv, identifiers).unwrap(),
        ))
    }

    /// `content` under a header and a valid MAC, as an attacker without the keys cannot make.
    fn with_header_and_mac(entry: &Entry, keys: &StoreKeys, content: &[u8]) -> Vec<u8> {
        let body = add_mac(keys, &entry_context(id(), entry), content);
        [header(&entry.encryption).as_slice(), &body].concat()
    }

    /// The text of a values store, after its header and MAC.
    fn values_text(stored: &[u8]) -> &str {
        std::str::from_utf8(&stored[HEADER_LEN + mac::MAC_LEN..]).unwrap()
    }

    #[test]
    fn context_bytes_are_length_prefixed_fields() {
        let file = b"\0\0\0\x0dkumo-v1 entry\0\0\0\x0c0123456789ab\0\0\0\x06~/.env\
                     \0\0\0\x040600\0\0\0\x04file";
        assert_eq!(entry_context(id(), &entry(Encryption::File)), file);

        let values = b"\0\0\0\x0dkumo-v1 entry\0\0\0\x0c0123456789ab\0\0\0\x06~/.env\
                       \0\0\0\x040600\0\0\0\x06values\0\0\0\x06dotenv\0\0\0\x02\
                       \0\0\0\x01A\0\0\0\x02BB";
        let context = entry_context(id(), &values_entry(&["BB", "A"]));
        assert_eq!(context, values);
        assert_eq!(
            token_aad(&context, "A"),
            [&values[..], b"\0\0\0\x01A"].concat()
        );

        let mut short = entry(Encryption::File);
        short.permissions = "600".parse().unwrap();
        assert_eq!(entry_context(id(), &short), file);
    }

    #[test]
    fn round_trips_every_encryption_deterministically() {
        let keys = keys();
        for (entry, input) in [
            (entry(Encryption::None), &b"\0plain\xff"[..]),
            (entry(Encryption::None), b""),
            (entry(Encryption::File), b"\0binary\xff"),
            (values_entry(&["A"]), b"A=secret\r\nB=open\n"),
        ] {
            let stored = encode(id(), &entry, &keys, input).unwrap();
            assert!(stored.starts_with(header(&entry.encryption)));
            assert_eq!(encode(id(), &entry, &keys, input).unwrap(), stored);
            assert_eq!(decode(id(), &entry, &keys, &stored).unwrap(), input);
        }
    }

    #[test]
    fn other_keys_are_rejected() {
        let other = StoreKeys::derive(&DataKey::from_bytes([6; 32]));
        for entry in [
            entry(Encryption::None),
            entry(Encryption::File),
            values_entry(&["A"]),
        ] {
            let stored = encode(id(), &entry, &keys(), b"A=1\n").unwrap();
            assert!(
                matches!(
                    decode(id(), &entry, &other, &stored),
                    Err(Error::CorruptStore)
                ),
                "{entry:?}"
            );
        }
    }

    #[test]
    fn changed_entry_fields_are_rejected() {
        let keys = keys();
        let other_id: EntryId = "0123456789ac".parse().unwrap();
        for original in [
            entry(Encryption::None),
            entry(Encryption::File),
            values_entry(&["A", "B"]),
        ] {
            let stored = encode(id(), &original, &keys, b"A=1\nB=2\n").unwrap();
            assert!(matches!(
                decode(other_id, &original, &keys, &stored),
                Err(Error::CorruptStore)
            ));
            let mut moved = original.clone();
            moved.path = "~/.ssh/authorized_keys".parse().unwrap();
            let mut widened = original.clone();
            widened.permissions = "0644".parse().unwrap();
            for changed in [moved, widened] {
                assert!(
                    matches!(
                        decode(id(), &changed, &keys, &stored),
                        Err(Error::CorruptStore)
                    ),
                    "{changed:?}"
                );
            }
            for encryption in [
                Encryption::None,
                Encryption::File,
                values_entry(&["A", "B"]).encryption,
            ] {
                if encryption.name() != original.encryption.name() {
                    assert!(matches!(
                        decode(id(), &entry(encryption), &keys, &stored),
                        Err(Error::EncryptionMismatch)
                    ));
                }
            }
        }
    }

    #[test]
    fn changed_secrets_are_rejected() {
        let keys = keys();
        let both = values_entry(&["A", "B"]);
        let stored = encode(id(), &both, &keys, b"B=2\n").unwrap();
        for changed in [values_entry(&["A"]), values_entry(&["A", "B", "C"])] {
            assert!(
                matches!(
                    decode(id(), &changed, &keys, &stored),
                    Err(Error::CorruptStore)
                ),
                "{changed:?}"
            );
        }
    }

    #[test]
    fn changed_stores_are_rejected() {
        let keys = keys();
        let values = values_entry(&["A", "B"]);
        let stored = encode(id(), &values, &keys, b"A=1\nB=2\nX=3\n").unwrap();
        let text = values_text(&stored);
        let tokens: Vec<&str> = text.lines().take(2).map(|l| &l[2..]).collect();
        let edits = [
            text.replace("X=3", "X=4"),
            format!("A={}\nB={}\nX=3\n", tokens[1], tokens[0]),
            format!("B={}\nA={}\nX=3\n", tokens[1], tokens[0]),
        ];
        let prefix = &stored[..HEADER_LEN + mac::MAC_LEN];
        for edit in edits {
            let tampered = [prefix, edit.as_bytes()].concat();
            assert!(matches!(
                decode(id(), &values, &keys, &tampered),
                Err(Error::CorruptStore)
            ));
        }

        for entry in [entry(Encryption::None), entry(Encryption::File), values] {
            let stored = encode(id(), &entry, &keys, b"A=1\n").unwrap();
            // Every byte changed in turn, then one byte added at the end.
            let mut copies = vec![stored.clone(); stored.len()];
            for (at, changed) in copies.iter_mut().enumerate() {
                changed[at] ^= 1;
            }
            copies.push([&stored[..], b"\n"].concat());
            for (at, changed) in copies.iter().enumerate() {
                assert!(
                    matches!(
                        decode(id(), &entry, &keys, changed),
                        Err(Error::CorruptStore)
                    ),
                    "{entry:?} byte {at}"
                );
            }
            let header = header(&entry.encryption);
            for short in [&b""[..], b"KUMO1", header, &stored[..header.len() + 15]] {
                assert!(
                    matches!(decode(id(), &entry, &keys, short), Err(Error::CorruptStore)),
                    "{short:?}"
                );
            }
        }
        assert!(matches!(
            decode(id(), &entry(Encryption::File), &keys, b"KUMO1\0rest"),
            Err(Error::CorruptStore)
        ));
    }

    #[test]
    fn tokens_are_bound_to_their_entry_and_identifier() {
        let keys = keys();
        let values = values_entry(&["A", "B"]);
        let tokens = |id: EntryId| -> Vec<String> {
            let stored = encode(id, &values, &keys, b"A=1\nB=2\n").unwrap();
            values_text(&stored)
                .lines()
                .map(|line| line[2..].to_owned())
                .collect()
        };
        let own = tokens(id());
        let swapped = format!("A={}\nB={}\n", own[1], own[0]);
        let other = tokens("0123456789ac".parse().unwrap());
        let copied = format!("A={}\nB={}\n", other[0], own[1]);
        for text in [swapped, copied] {
            let forged = with_header_and_mac(&values, &keys, text.as_bytes());
            assert!(
                matches!(
                    decode(id(), &values, &keys, &forged),
                    Err(Error::CorruptToken { identifier, line: 1 }) if identifier == "A"
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn values_need_utf8_and_valid_tokens() {
        let keys = keys();
        let values = values_entry(&["A"]);
        let error = encode(id(), &values, &keys, b"A=\xff").unwrap_err();
        assert!(
            matches!(
                &error,
                Error::CannotEncode { path, source }
                    if path == "~/.env" && matches!(**source, Error::NotUtf8)
            ),
            "{error:?}"
        );
        assert_eq!(error.to_string(), "cannot encrypt the values of '~/.env'");
        let not_utf8 = with_header_and_mac(&values, &keys, b"A=\xff");
        assert!(matches!(
            decode(id(), &values, &keys, &not_utf8),
            Err(Error::NotUtf8)
        ));
        let bad_token = with_header_and_mac(&values, &keys, b"X=1\nA=ENC[AAAA]\n");
        assert!(matches!(
            decode(id(), &values, &keys, &bad_token),
            Err(Error::CorruptToken { identifier, line: 2 }) if identifier == "A"
        ));
    }

    #[test]
    fn check_encodable_fails_like_encode() {
        let keys = keys();
        let values = values_entry(&["A"]);
        for plaintext in [
            &b"A=\xff\n"[..],
            b"not an assignment\n",
            b"A=\"open\n",
            b"export A='open\n",
            b"A=open\\\nMORE==\n",
            "\u{feff}A=1\n".as_bytes(),
        ] {
            let checked = check_encodable(&values, plaintext).unwrap_err();
            let encoded = encode(id(), &values, &keys, plaintext).unwrap_err();
            assert_eq!(format!("{checked:?}"), format!("{encoded:?}"));
            assert!(
                matches!(&checked, Error::CannotEncode { path, .. } if path == "~/.env"),
                "{checked:?}"
            );
            assert!(!checked.to_string().contains("open"), "{checked}");
        }
        for plaintext in [&b""[..], b"A=1\nB=\"open\n# c\n", b"A=\"p w\"\n"] {
            check_encodable(&values, plaintext).unwrap();
            encode(id(), &values, &keys, plaintext).unwrap();
        }
        for encryption in [Encryption::None, Encryption::File] {
            check_encodable(&entry(encryption), b"\xff not an assignment").unwrap();
        }
    }

    #[test]
    fn values_with_an_open_end_decode() {
        let keys = keys();
        let values = values_entry(&["A"]);
        let aad = token_aad(&entry_context(id(), &values), "A");
        for value in ["\"open", "open\\"] {
            let token = values::encrypt_token(&keys, &aad, value).unwrap();
            let text = format!("A={token}\nMORE==\n");
            let stored = with_header_and_mac(&values, &keys, text.as_bytes());
            assert_eq!(
                decode(id(), &values, &keys, &stored).unwrap(),
                format!("A={value}\nMORE==\n").as_bytes()
            );
        }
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
                "([a-zA-Z0-9 #=_.:/-]|\\\\[a-zA-Z0-9\\\\]){0,16}",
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
            let values = values_entry(&secret);

            let stored = encode(id(), &values, &keys, text.as_bytes()).unwrap();
            let decoded = decode(id(), &values, &keys, &stored).unwrap();
            prop_assert_eq!(&decoded, text.as_bytes());

            let stored = values_text(&stored);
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
            let values = values_entry(&["A"]);
            let encoded = encode(id(), &values, &keys, text.as_bytes());
            let checked = check_encodable(&values, text.as_bytes());
            prop_assert_eq!(
                format!("{:?}", checked.err()),
                format!("{:?}", encoded.as_ref().err())
            );
            if let Ok(stored) = encoded {
                let decoded = decode(id(), &values, &keys, &stored).unwrap();
                prop_assert_eq!(decoded, text.as_bytes());
            }
        }
    }
}
