//! What a sync newly leaves readable on the remote: entries whose encryption the merge weakens, and
//! home files to send that leave secrets readable.
//!
//! The baselines of an entry are the entry with its id at `HEAD`, else every entry at `HEAD` with
//! its path ignoring ASCII case; without either, the version the merge takes from the upstream.
//! Weakening is also judged against the upstream's versions of the repository conflicts, matched in
//! the same way.

use std::collections::BTreeMap;

use super::{HomeSend, Part};
use crate::Result;
use crate::crypto::StoreKeys;
use crate::data::entry::{Encryption, Entry, EntryId};
use crate::git::Git;
use crate::sync::detect;
use crate::sync::layout::EntryTree;
use crate::sync::safety::{self, SecretWarning};
use crate::sync::{Exposed, Weakened};

/// The entries of `kept` whose encryption is weaker than one of their baselines among
/// `head_entries`, the entries at `HEAD`, or among `conflicting_entries`, the upstream's versions of
/// the repository conflicts, in the order of their paths.
pub(super) fn weakened(
    head_entries: &BTreeMap<EntryId, Entry>,
    conflicting_entries: &BTreeMap<EntryId, Entry>,
    kept: &BTreeMap<EntryId, &Part>,
) -> Vec<Weakened> {
    let mut weakened: Vec<Weakened> = kept
        .iter()
        .filter_map(|(id, part)| {
            let entry = &part.entries[id];
            let (_, baseline) = baselines(head_entries, *id, entry)
                .into_iter()
                .chain(baselines(conflicting_entries, *id, entry))
                .find(|(_, baseline)| baseline.encryption.encrypts_beyond(&entry.encryption))?;
            Some(Weakened {
                path: entry.path.clone(),
                before: baseline.encryption.clone(),
                after: entry.encryption.clone(),
            })
        })
        .collect();
    weakened.sort_by(|a, b| a.path.cmp(&b.path));
    weakened
}

/// The home files of `sends` that leave readable a secret one of their baselines did not, in the
/// order of their paths. `head_entries` are the entries of `head_tree`, and a baseline missing
/// from them is the version `kept` holds. Fails when the store in `head_tree` of a baseline that
/// does not use file encryption does not decode with `keys`.
pub(super) fn exposed(
    git: &Git,
    head_tree: &EntryTree,
    head_entries: &BTreeMap<EntryId, Entry>,
    kept: &BTreeMap<EntryId, &Part>,
    sends: &[HomeSend<'_>],
    keys: &StoreKeys,
) -> Result<Vec<Exposed>> {
    let candidates: Vec<_> = sends
        .iter()
        .filter_map(|send| {
            let sent = safety::readable(&send.entry.encryption, &send.bytes);
            let found = baselines(head_entries, send.id, send.entry);
            (!sent.is_empty()).then_some((send, sent, found))
        })
        .collect();
    let needed = candidates
        .iter()
        .flat_map(|(_, _, found)| found.iter().copied());
    let contents = decode_baselines(git, head_tree, needed, keys)?;

    let mut exposed = Vec::new();
    for (send, sent, found) in &candidates {
        let before: Vec<SecretWarning> = if found.is_empty() {
            let upstream = kept[&send.id].content(send.id);
            vec![safety::readable(&send.entry.encryption, upstream)]
        } else {
            found
                .iter()
                .map(|(id, baseline)| match &baseline.encryption {
                    Encryption::File => SecretWarning::default(),
                    encryption => safety::readable(encryption, &contents[id]),
                })
                .collect()
        };
        let warning = safety::newly_readable(&before, sent);
        if !warning.is_empty() {
            exposed.push(Exposed {
                path: send.entry.path.clone(),
                warning,
            });
        }
    }
    exposed.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(exposed)
}

/// The baselines among `entries` of the entry `id`: the entry with that id, else the entries with
/// its path ignoring ASCII case.
fn baselines<'e>(
    entries: &'e BTreeMap<EntryId, Entry>,
    id: EntryId,
    entry: &Entry,
) -> Vec<(EntryId, &'e Entry)> {
    if let Some(baseline) = entries.get(&id) {
        return vec![(id, baseline)];
    }
    let path = entry.path.folded();
    entries
        .iter()
        .filter(|(_, baseline)| baseline.path.folded() == path)
        .map(|(id, baseline)| (*id, baseline))
        .collect()
}

/// The contents in `head_tree` of the `baselines` that do not use file encryption.
fn decode_baselines<'h>(
    git: &Git,
    head_tree: &EntryTree,
    baselines: impl Iterator<Item = (EntryId, &'h Entry)>,
    keys: &StoreKeys,
) -> Result<BTreeMap<EntryId, Vec<u8>>> {
    let entries: BTreeMap<EntryId, Entry> = baselines
        .filter(|(_, baseline)| baseline.encryption != Encryption::File)
        .map(|(id, baseline)| (id, baseline.clone()))
        .collect();
    let ids: Vec<EntryId> = entries.keys().copied().collect();
    let tree = detect::subtree(head_tree, &ids);
    detect::decode_all(git, &tree, &entries, keys)
}
