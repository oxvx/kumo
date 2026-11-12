use kumo::crypto::kdf::KdfParams;
use kumo::crypto::sealed::SealedKey;
use kumo::crypto::{SecretString, StoreKeys};
use kumo::data::codec;
use kumo::data::entry::{Encryption, EntryId};
use kumo::data::meta::Meta;
use kumo::data::syntax::{Secrets, Syntax};

#[test]
fn passphrase_to_stored_content_and_back() {
    let passphrase = SecretString::from("passphrase");
    let params = KdfParams::new(4, 8, 1).unwrap();
    let (sealed, _) = SealedKey::create(&passphrase, params).unwrap();
    let text = Meta {
        sealed_key: Some(sealed),
    }
    .to_toml()
    .unwrap();

    let data_key = Meta::from_toml(&text)
        .unwrap()
        .sealed_key
        .unwrap()
        .open(&passphrase)
        .unwrap();
    let keys = StoreKeys::derive(&data_key);

    let id = EntryId::generate().unwrap();
    let encryption =
        Encryption::Values(Secrets::parse(Syntax::Dotenv, vec!["TOKEN".to_owned()]).unwrap());
    let content = b"TOKEN=abc\nNAME=kumo\n";
    let stored = codec::encode(id, &encryption, Some(&keys), content).unwrap();
    assert_eq!(
        codec::decode(id, &encryption, Some(&keys), &stored).unwrap(),
        content
    );
}
