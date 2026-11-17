use kumo::crypto::kdf::KdfParams;
use kumo::crypto::sealed::SealedKey;
use kumo::crypto::{SecretString, StoreKeys};
use kumo::data::codec;
use kumo::data::entry::{Encryption, Entry, EntryId};
use kumo::data::manifest::Manifest;
use kumo::data::syntax::{Secrets, Syntax};

#[test]
fn passphrase_to_stored_content_and_back() {
    let passphrase = SecretString::from("passphrase");
    let params = KdfParams::new(4, 8, 1).unwrap();
    let (sealed, _) = SealedKey::create(&passphrase, params).unwrap();
    let text = Manifest {
        sealed_key: Some(sealed),
    }
    .to_toml()
    .unwrap();

    let data_key = Manifest::from_toml(text.as_bytes())
        .unwrap()
        .sealed_key
        .unwrap()
        .open(&passphrase)
        .unwrap();
    let keys = StoreKeys::derive(&data_key);

    let id = EntryId::generate().unwrap();
    let entry = Entry {
        path: "~/.env".parse().unwrap(),
        permissions: "0600".parse().unwrap(),
        encryption: Encryption::Values(
            Secrets::new(Syntax::Dotenv, vec!["TOKEN".to_owned()]).unwrap(),
        ),
    };
    let content = b"TOKEN=abc\nNAME=kumo\n";
    let stored = codec::encode(id, &entry, &keys, content).unwrap();
    assert_eq!(codec::decode(id, &entry, &keys, &stored).unwrap(), content);
}
