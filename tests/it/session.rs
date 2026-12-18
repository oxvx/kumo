use kumo::Error;
use kumo::crypto::sealed::SealedKey;
use kumo::crypto::{SecretString, StoreKeys};
use kumo::data::codec;
use kumo::data::entry::{Encryption, Entry, EntryId};
use kumo::sync::{Session, new_sealed_key};

use crate::support::{Answer, ScriptedPrompts, test_kdf};

fn sealed(passphrase: &str) -> SealedKey {
    SealedKey::create(&SecretString::from(passphrase), test_kdf())
        .unwrap()
        .0
}

fn first(reply: &'static str) -> Answer {
    Answer::Passphrase {
        retry: false,
        reply: Some(reply),
    }
}

fn again(reply: &'static str) -> Answer {
    Answer::Passphrase {
        retry: true,
        reply: Some(reply),
    }
}

/// Whether `keys` decrypt what the keys behind `sealed` and `passphrase` encrypt.
fn same_keys(keys: &StoreKeys, sealed: &SealedKey, passphrase: &str) -> bool {
    let id: EntryId = "000000000001".parse().unwrap();
    let entry = Entry {
        path: "~/.zshrc".parse().unwrap(),
        permissions: "0600".parse().unwrap(),
        encryption: Encryption::File,
    };
    let expected = StoreKeys::derive(&sealed.open(&SecretString::from(passphrase)).unwrap());
    let stored = codec::encode(id, &entry, &expected, b"x").unwrap();
    codec::decode(id, &entry, keys, &stored).is_ok_and(|plain| plain == b"x")
}

#[test]
fn asks_once_and_reuses_the_keys() {
    let key = sealed("right");
    let mut session = Session::default();
    let mut prompts = ScriptedPrompts::new([first("right")]);
    let keys = session.unlock(&key, &mut prompts).unwrap().unwrap();
    assert!(same_keys(keys, &key, "right"));
    assert!(
        session
            .unlock(&key, &mut ScriptedPrompts::new([]))
            .unwrap()
            .is_some()
    );
}

#[test]
fn another_data_key_is_asked_for_again() {
    let mut session = Session::default();
    let a = sealed("a");
    let b = sealed("b");
    session
        .unlock(&a, &mut ScriptedPrompts::new([first("a")]))
        .unwrap();
    let keys = session
        .unlock(&b, &mut ScriptedPrompts::new([first("b")]))
        .unwrap()
        .unwrap();
    assert!(same_keys(keys, &b, "b"));
}

#[test]
fn a_sealed_key_with_the_same_key_id_is_asked_for_again() {
    let mut session = Session::default();
    let a = sealed("a");
    let data_key = a.open(&SecretString::from("a")).unwrap();
    let resealed =
        SealedKey::seal(a.key_id(), &data_key, &SecretString::from("b"), test_kdf()).unwrap();
    session
        .unlock(&a, &mut ScriptedPrompts::new([first("a")]))
        .unwrap();
    let keys = session
        .unlock(&resealed, &mut ScriptedPrompts::new([first("b")]))
        .unwrap()
        .unwrap();
    assert!(same_keys(keys, &resealed, "b"));
}

#[test]
fn wrong_passphrases_are_asked_again_up_to_three_times() {
    let key = sealed("right");
    let mut session = Session::default();
    let mut prompts = ScriptedPrompts::new([first("x"), again("y"), again("right")]);
    assert!(session.unlock(&key, &mut prompts).unwrap().is_some());

    let mut session = Session::default();
    let mut prompts = ScriptedPrompts::new([first("x"), again("y"), again("z")]);
    assert!(matches!(
        session.unlock(&key, &mut prompts),
        Err(Error::WrongPassphrase)
    ));
}

#[test]
fn cancelling_is_not_an_error() {
    let key = sealed("right");
    for script in [
        vec![Answer::Passphrase {
            retry: false,
            reply: None,
        }],
        vec![
            first("x"),
            Answer::Passphrase {
                retry: true,
                reply: None,
            },
        ],
    ] {
        let mut session = Session::default();
        let mut prompts = ScriptedPrompts::new(script);
        assert!(session.unlock(&key, &mut prompts).unwrap().is_none());
    }
}

#[test]
fn new_sealed_key_uses_the_new_passphrase() {
    let mut prompts = ScriptedPrompts::new([Answer::NewPassphrase(Some("new passphrase"))]);
    let (key, keys) = new_sealed_key(test_kdf(), &mut prompts).unwrap().unwrap();
    assert!(same_keys(&keys, &key, "new passphrase"));

    let mut prompts = ScriptedPrompts::new([Answer::NewPassphrase(None)]);
    assert!(new_sealed_key(test_kdf(), &mut prompts).unwrap().is_none());
}

#[test]
fn a_new_passphrase_needs_at_least_twelve_characters() {
    assert_eq!(kumo::sync::MIN_PASSPHRASE_CHARS, 12);
    // The Hangul values are 12 and 11 syllables of 3 bytes each in UTF-8.
    for accepted in ["abcdefghijkl", "가나다라마바사아자차카타"] {
        let mut prompts = ScriptedPrompts::new([Answer::NewPassphrase(Some(accepted))]);
        let (key, keys) = new_sealed_key(test_kdf(), &mut prompts).unwrap().unwrap();
        assert!(same_keys(&keys, &key, accepted), "{accepted}");
    }
    for refused in ["", "abcdefghijk", "가나다라마바사아자차카"] {
        let mut prompts = ScriptedPrompts::new([Answer::NewPassphrase(Some(refused))]);
        assert!(
            matches!(
                new_sealed_key(test_kdf(), &mut prompts),
                Err(Error::PassphraseTooShort { min: 12 })
            ),
            "{refused}"
        );
    }
}
