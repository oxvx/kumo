//! Golden files for data format v1, under `tests/fixtures/v1/`, built from the synthetic contents
//! below by [`generate_v1_fixtures`].
//!
//! Regenerate only while no real data repository exists:
//! `rm -r tests/fixtures/v1 && cargo test --test it -- --ignored --exact fixtures::generate_v1_fixtures`.
//! After real data exists, a format change gets a new `v2/` folder and `v1/` stays.

use std::path::{Path, PathBuf};

use kumo::crypto::kdf::KdfParams;
use kumo::crypto::sealed::SealedKey;
use kumo::crypto::{SecretString, StoreKeys};
use kumo::data::entry::{Encryption, Entry, EntryId};
use kumo::data::manifest::Manifest;
use kumo::data::{ATTRIBUTES_CONTENTS, codec};
use kumo::sync::tracked_entries;

use crate::support::{
    Answer, Machine, Remote, dotenv_values, expect_unchanged, sync_plan, try_sync,
};

const PASSPHRASE: &str = "kumo-fixture-passphrase";

const VALUES_CONTENT: &[u8] = b"# Example service settings\n\
\n\
export API_TOKEN=tok_example_123\n\
APP_NAME = example\n\
DB_PASSWORD=\"pa ss\" # inline comment\r\n\
API_TOKEN=tok_example_456\n\
EMPTY_SECRET=\n\
GREETING=\xec\x95\x88\xeb\x85\x95\n\
DB_PASSWORD='single'";

struct Fixture {
    id: &'static str,
    entry: Entry,
    content: &'static [u8],
}

fn fixtures() -> [Fixture; 3] {
    let entry = |path: &str, encryption| Entry {
        path: path.parse().unwrap(),
        permissions: "0600".parse().unwrap(),
        encryption,
    };
    [
        Fixture {
            id: "000000000001",
            entry: entry("~/.gitconfig", Encryption::None),
            content: b"[user]\n\tname = Example User\n\temail = user@example.com\n",
        },
        Fixture {
            id: "000000000002",
            entry: entry(
                "~/.config/example/.env",
                dotenv_values(&["API_TOKEN", "DB_PASSWORD", "EMPTY_SECRET"]),
            ),
            content: VALUES_CONTENT,
        },
        Fixture {
            id: "000000000003",
            entry: entry("~/.ssh/keys/example", Encryption::File),
            content: b"\0binary\xff\xfe\nkey material\0",
        },
    ]
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1")
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(root().join(path)).unwrap()
}

fn read_text(path: &str) -> String {
    String::from_utf8(read(path)).unwrap()
}

fn sealed_key() -> SealedKey {
    Manifest::from_toml(&read("kumo.toml"))
        .unwrap()
        .sealed_key
        .unwrap()
}

#[test]
fn sealed_key_opens_only_with_its_passphrase() {
    let sealed = sealed_key();
    assert!(sealed.open(&SecretString::from(PASSPHRASE)).is_ok());
    assert!(matches!(
        sealed.open(&SecretString::from("wrong")),
        Err(kumo::Error::WrongPassphrase)
    ));
}

#[test]
fn kumo_toml_round_trips_byte_for_byte() {
    let text = read_text("kumo.toml");
    assert_eq!(
        Manifest::from_toml(text.as_bytes())
            .unwrap()
            .to_toml()
            .unwrap(),
        text
    );
}

#[test]
fn stored_files_decode_and_encode_byte_for_byte() {
    let data_key = sealed_key().open(&SecretString::from(PASSPHRASE)).unwrap();
    let keys = StoreKeys::derive(&data_key);
    for fixture in fixtures() {
        let id: EntryId = fixture.id.parse().unwrap();
        let entry = read_text(&format!("entries/{id}.toml"));
        let stored = read(&format!("store/{id}"));
        assert_eq!(
            Entry::from_toml(id, entry.as_bytes()).unwrap(),
            fixture.entry,
            "{id}"
        );
        assert_eq!(fixture.entry.to_toml().unwrap(), entry, "{id}");
        let entry = &fixture.entry;
        assert_eq!(
            codec::decode(id, entry, &keys, &stored).unwrap(),
            fixture.content,
            "{id}"
        );
        assert_eq!(
            codec::encode(id, entry, &keys, fixture.content).unwrap(),
            stored,
            "{id}"
        );
    }
}

#[test]
fn stored_files_do_not_decode_with_changed_entry_fields() {
    let data_key = sealed_key().open(&SecretString::from(PASSPHRASE)).unwrap();
    let keys = StoreKeys::derive(&data_key);
    for fixture in fixtures() {
        let id: EntryId = fixture.id.parse().unwrap();
        let stored = read(&format!("store/{}", fixture.id));
        let mut moved = fixture.entry.clone();
        moved.path = "~/.ssh/authorized_keys".parse().unwrap();
        let mut widened = fixture.entry.clone();
        widened.permissions = "0644".parse().unwrap();
        for changed in [moved, widened] {
            assert!(
                codec::decode(id, &changed, &keys, &stored).is_err(),
                "{id} {changed:?}"
            );
        }
    }
}

#[test]
fn the_attributes_are_those_kumo_writes() {
    assert_eq!(read(".gitattributes"), ATTRIBUTES_CONTENTS.as_bytes());
}

/// A remote whose `main` holds the fixture files after `tamper` changes them.
fn seeded_remote(tamper: impl FnOnce(&Path)) -> Remote {
    let remote = Remote::new();
    remote.edit(|work| {
        for file in ["kumo.toml", ".gitattributes"] {
            std::fs::copy(root().join(file), work.join(file)).unwrap();
        }
        for dir in ["entries", "store"] {
            std::fs::create_dir(work.join(dir)).unwrap();
            for item in std::fs::read_dir(root().join(dir)).unwrap() {
                let path = item.unwrap().path();
                std::fs::copy(&path, work.join(dir).join(path.file_name().unwrap())).unwrap();
            }
        }
        tamper(work);
    });
    remote
}

#[test]
fn a_remote_seeded_with_the_fixtures_syncs_and_refuses_tampering() {
    let remote = seeded_remote(|_| {});
    let m = Machine::new("Test A");
    let ctx = m.first_run(&remote);
    assert_eq!(tracked_entries(&ctx).unwrap().len(), 3);
    let passphrase = Answer::Passphrase {
        retry: false,
        reply: Some(PASSPHRASE),
    };
    let plan = sync_plan(&ctx, [passphrase, Answer::Confirm(true)]);
    assert_eq!(plan.receive.len(), 3);
    for fixture in fixtures() {
        let rel = &fixture.entry.path.as_str()[2..];
        assert_eq!(m.read_home(rel).unwrap(), fixture.content, "{rel}");
    }

    remote.edit(|work| std::fs::write(work.join("README"), "x\n").unwrap());
    let check = expect_unchanged(&m, &remote);
    let err = try_sync(&ctx, []).unwrap_err();
    assert!(
        matches!(&err, kumo::Error::UnexpectedTopLevel { name, .. } if name == "README"),
        "{err}"
    );
    check();
}

#[test]
fn a_remote_seeded_with_tampered_fixtures_is_refused() {
    let remote = seeded_remote(|work| std::fs::remove_file(work.join(".gitattributes")).unwrap());
    let m = Machine::new("Test A");
    assert!(matches!(
        m.try_first_run(&remote),
        Err(kumo::Error::InvalidAttributes { .. })
    ));
    assert!(!m.repo().exists());
}

#[test]
#[ignore = "writes tests/fixtures/v1"]
fn generate_v1_fixtures() {
    let root = root();
    assert!(!root.exists(), "{} already exists", root.display());
    for dir in ["entries", "store"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }

    let params = KdfParams::new(8, 8, 1).unwrap();
    let (sealed, data_key) = SealedKey::create(&SecretString::from(PASSPHRASE), params).unwrap();
    let keys = StoreKeys::derive(&data_key);
    let manifest = Manifest {
        sealed_key: Some(sealed),
    };
    std::fs::write(root.join("kumo.toml"), manifest.to_toml().unwrap()).unwrap();
    std::fs::write(root.join(".gitattributes"), ATTRIBUTES_CONTENTS).unwrap();

    for fixture in fixtures() {
        let id = fixture.id;
        let stored =
            codec::encode(id.parse().unwrap(), &fixture.entry, &keys, fixture.content).unwrap();
        std::fs::write(
            root.join(format!("entries/{id}.toml")),
            fixture.entry.to_toml().unwrap(),
        )
        .unwrap();
        std::fs::write(root.join(format!("store/{id}")), stored).unwrap();
    }
}
