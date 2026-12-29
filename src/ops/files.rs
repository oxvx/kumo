//! The files kumo offers and tracks, and applying the user's choice of them in one commit.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use crate::crypto::sealed::SealedKey;
use crate::crypto::{ContentHash, StoreKeys};
use crate::data::entry::{Encryption, Entry, EntryId};
use crate::data::manifest::Manifest;
use crate::data::syntax::dotenv::{Assigned, OpenEnd};
use crate::data::syntax::{Syntax, Unreadable};
use crate::data::{codec, entry_file, store_file};
use crate::env::Paths;
use crate::fs;
use crate::fs::home::{FileId, HomeFile, HomePath, file_id_of, read_home_file};
use crate::git::Git;
use crate::state::State;
use crate::sync::commit::{RepoWrite, StartingHead, encode_store, files_subject};
use crate::sync::safety::{self, Commented, SecretWarning};
use crate::sync::{
    Ctx, Prompts, Session, Tracked, byte_size, check_encoded, check_entry_count, check_entry_file,
    check_store_total, new_sealed_key, read_upstream, tracked_at, tracked_entries,
};
use crate::{Error, Result, Source};

/// What a file is for, in the order the list shows the groups.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Group {
    Shell,
    Git,
    Ssh,
    Editor,
    Terminal,
    Tool,
    /// Any file the catalog does not name.
    Other,
}

/// The files offered when they exist in the home directory.
const CATALOG: [(Group, &str); 30] = [
    (Group::Shell, "~/.zshrc"),
    (Group::Shell, "~/.zshenv"),
    (Group::Shell, "~/.zprofile"),
    (Group::Shell, "~/.bashrc"),
    (Group::Shell, "~/.bash_profile"),
    (Group::Shell, "~/.profile"),
    (Group::Shell, "~/.inputrc"),
    (Group::Shell, "~/.config/fish/config.fish"),
    (Group::Git, "~/.gitconfig"),
    (Group::Git, "~/.gitignore_global"),
    (Group::Git, "~/.config/git/config"),
    (Group::Git, "~/.config/git/ignore"),
    (Group::Ssh, "~/.ssh/config"),
    (Group::Editor, "~/.vimrc"),
    (Group::Editor, "~/.config/nvim/init.lua"),
    (Group::Editor, "~/.config/nvim/init.vim"),
    (Group::Editor, "~/.editorconfig"),
    (Group::Terminal, "~/.tmux.conf"),
    (Group::Terminal, "~/.config/tmux/tmux.conf"),
    (Group::Terminal, "~/.config/starship.toml"),
    (Group::Terminal, "~/.config/ghostty/config"),
    (Group::Terminal, "~/.config/alacritty/alacritty.toml"),
    (Group::Terminal, "~/.config/kitty/kitty.conf"),
    (Group::Terminal, "~/.wezterm.lua"),
    (Group::Tool, "~/.npmrc"),
    (Group::Tool, "~/.curlrc"),
    (Group::Tool, "~/.config/gh/config.yml"),
    (Group::Tool, "~/.Brewfile"),
    (Group::Tool, "~/.config/karabiner/karabiner.json"),
    (Group::Tool, "~/.tool-versions"),
];

/// One file of the list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileRow {
    pub group: Group,
    pub path: HomePath,
    pub state: FileState,
}

/// The state of a file of the list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum FileState {
    /// Tracked by the entry `id`.
    Tracked { id: EntryId, encryption: Encryption },
    /// Can be added; the [`Scan`] is of its content.
    Addable(Scan),
    /// The same file is tracked at another path.
    SameFileAs(HomePath),
    /// No file is found at the path.
    Missing,
    /// Exists but cannot be added; the [`Refusal`] says why.
    Refused(Refusal),
}

/// Why a home file that exists cannot be added.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// Not a regular file, such as a folder or a FIFO.
    NotAFile,
    /// Larger than `limit` bytes.
    TooLarge { limit: u64 },
    /// Leads into the folder of kumo or the data repository.
    InRoot,
    /// Any other error, as its message.
    Other(String),
}

impl Refusal {
    /// The refusal for `error` from [`read_home_file`], which returns
    /// [`Error::InvalidHomePath`] only for a path of [`Refusal::InRoot`].
    fn of(error: Error) -> Self {
        match error {
            Error::NotAFile { .. } => Self::NotAFile,
            Error::HomeFileTooLarge { limit, .. } => Self::TooLarge { limit },
            Error::InvalidHomePath { .. } => Self::InRoot,
            Error::HomeFileUnreadable { reason, .. } => Self::Other(reason),
            error => Self::Other(error.to_string()),
        }
    }
}

/// A variable that a home file assigns, offered for values encryption.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Variable {
    pub name: String,
    /// The name looks like it holds a secret: it is one of [`SecretWarning::names`].
    pub suggested: bool,
    /// The open end of one of the variable's values, which prevents encrypting them.
    pub open_end: Option<OpenEnd>,
}

/// The variables of a home file read as a dotenv file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Variables {
    /// The file is a dotenv file; its variables, each once, in the order of their first
    /// assignment. Empty when the file assigns nothing, such as an empty file or one of only
    /// comments.
    Offered(Vec<Variable>),
    /// The file is not UTF-8.
    NotUtf8,
    /// Line `line`, counted from 1, is not an assignment, comment or blank line.
    Unparseable { line: usize },
}

impl Variables {
    /// The offered variables; empty unless [`Variables::Offered`].
    pub fn offered(&self) -> &[Variable] {
        match self {
            Self::Offered(variables) => variables,
            Self::NotUtf8 | Self::Unparseable { .. } => &[],
        }
    }

    /// Whether values encryption can be chosen: some offered variable has no open end.
    pub fn choosable(&self) -> bool {
        self.offered()
            .iter()
            .any(|variable| variable.open_end.is_none())
    }
}

/// What a file's content holds.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Scan {
    /// Applies when the content is stored without encryption.
    pub warning: SecretWarning,
    /// Every commented-out assignment, which values encryption leaves readable.
    pub commented: Commented,
    /// The variables values encryption can offer.
    pub variables: Variables,
}

impl Scan {
    /// The scan of the content `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        let (warning, commented) = safety::scan_all(bytes);
        let variables = variables(bytes, &warning);
        Self {
            warning,
            commented,
            variables,
        }
    }
}

/// The variables of `bytes` read as a dotenv file, where `warning` is [`safety::scan`] of the same
/// `bytes`.
fn variables(bytes: &[u8], warning: &SecretWarning) -> Variables {
    match Syntax::Dotenv.variables(bytes) {
        Ok(assigned) => Variables::Offered(
            assigned
                .into_iter()
                .map(|Assigned { name, open_end }| Variable {
                    suggested: warning.names.contains(&name),
                    name,
                    open_end,
                })
                .collect(),
        ),
        Err(Unreadable::NotUtf8) => Variables::NotUtf8,
        Err(Unreadable::Unparseable { line }) => Variables::Unparseable { line },
    }
}

/// The entries to stop tracking, then the home files to add.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Changes {
    pub untrack: Vec<EntryId>,
    pub add: Vec<NewFile>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NewFile {
    pub path: HomePath,
    pub encryption: Encryption,
}

/// What [`apply`] committed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Applied {
    pub untracked: Vec<HomePath>,
    pub added: Vec<AddedFile>,
}

/// A file that [`apply`] added: the id of its new entry and its path.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AddedFile {
    pub id: EntryId,
    pub path: HomePath,
}

/// The group of the catalog file `path`, or [`Group::Other`].
fn catalog_group(path: &HomePath) -> Group {
    CATALOG
        .iter()
        .find(|(_, p)| *p == path.as_str())
        .map_or(Group::Other, |(group, _)| *group)
}

/// A row for each entry committed at `HEAD`, then for each catalog path whose state is not
/// [`FileState::Missing`] and each path the user typed in `typed`, leaving out a path that,
/// ignoring ASCII case, already has a row; sorted by group, then path. Home files are read only to
/// judge them, and a problem with one of them is kept in its row.
pub fn list_files(ctx: &Ctx, typed: &[HomePath]) -> Result<Vec<FileRow>> {
    let home = &ctx.env().home;
    let entries = tracked_entries(ctx)?;
    let tracked: Vec<(&Entry, Option<FileId>)> = entries
        .values()
        .map(|entry| (entry, file_id_of(&entry.path.expand(home))))
        .collect();
    let mut rows: Vec<FileRow> = entries
        .iter()
        .map(|(id, entry)| FileRow {
            group: catalog_group(&entry.path),
            path: entry.path.clone(),
            state: FileState::Tracked {
                id: *id,
                encryption: entry.encryption.clone(),
            },
        })
        .collect();
    let mut seen: HashSet<String> = entries.values().map(|entry| entry.path.folded()).collect();
    let catalog = CATALOG.iter().map(|(_, path)| {
        let path = path.parse::<HomePath>().expect("a catalog path is valid");
        (path, true)
    });
    for (path, offered) in catalog.chain(typed.iter().map(|path| (path.clone(), false))) {
        if seen.contains(&path.folded()) {
            continue;
        }
        let state = file_state(&path, home, ctx.paths(), &tracked);
        if offered && state == FileState::Missing {
            continue;
        }
        seen.insert(path.folded());
        rows.push(FileRow {
            group: catalog_group(&path),
            path,
            state,
        });
    }
    rows.sort_by(|a, b| (a.group, &a.path).cmp(&(b.group, &b.path)));
    Ok(rows)
}

/// What `path`, not tracked at that path, is now.
fn file_state(
    path: &HomePath,
    home: &Path,
    paths: &Paths,
    tracked: &[(&Entry, Option<FileId>)],
) -> FileState {
    match read_home_file(path, home, paths) {
        Ok(file) => {
            if let Some((entry, _)) = tracked.iter().find(|(_, id)| *id == Some(file.file_id)) {
                return FileState::SameFileAs(entry.path.clone());
            }
            FileState::Addable(Scan::of(&file.bytes))
        }
        Err(Error::HomeFileMissing { .. }) => FileState::Missing,
        Err(e) => FileState::Refused(Refusal::of(e)),
    }
}

/// Stops tracking `changes.untrack`, then adds `changes.add`, in one local commit; the home files
/// of the entries no longer tracked stay.
///
/// The entries are read from `HEAD`, like [`list_files`]. The home files to add are read and
/// checked against the entries that stay, against each other and against their encryption before
/// any question, and so are the number of entries after the commit, against
/// [`crate::data::MAX_ENTRIES`], and the size of each new entry file, against
/// [`crate::data::MAX_TEXT_BYTES`]; each new store, against [`crate::git::MAX_BLOB_BYTES`], and
/// the total size of the stores after the commit, against [`crate::data::MAX_STORE_BYTES`], are
/// checked once they are encoded, before the data repository changes. The passphrase is asked only when a file is added. The first data key is created
/// only when the remote has none: [`Error::RemoteHasDataKey`] otherwise. A new data key is kept in
/// `session` only once the commit and the state are saved. Until the last question is answered,
/// only undoing a merge an earlier run left unfinished and fetching change the data repository;
/// then [`RepoWrite::begin`] refuses a git operation started meanwhile and, with
/// [`Error::HeadMoved`], a `HEAD` moved meanwhile. `None` when the user cancels.
pub fn apply(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
    changes: &Changes,
) -> Result<Option<Applied>> {
    if changes.untrack.is_empty() && changes.add.is_empty() {
        return Err(Error::NothingToCommit);
    }
    let start = StartingHead::read(ctx)?;
    let paths = ctx.paths();
    let home = &ctx.env().home;
    let Tracked {
        sealed_key,
        entries,
        mut store_sizes,
    } = tracked_at(ctx.git(), start.commit())?;
    let untracked = untracked_paths(&entries, &changes.untrack)?;
    let staying: Vec<&Entry> = entries
        .iter()
        .filter(|(id, _)| !changes.untrack.contains(id))
        .map(|(_, entry)| entry)
        .collect();
    let files = read_new_files(home, paths, &staying, &changes.add)?;
    check_entry_count(staying.len() + files.len(), Source::Change)?;
    let mut state = State::load(&paths.state)?;
    let new = new_entries(&paths.repo, &entries, changes, &files)?;
    for NewEntry { entry, file, .. } in &new {
        codec::check_encodable(entry, &file.bytes)?;
        check_entry_file(entry)?;
    }
    let Some(Encoded { stores, new_key }) =
        encode_new(ctx, sealed_key.as_ref(), session, prompts, &new)?
    else {
        return Ok(None);
    };
    for (NewEntry { entry, .. }, stored) in new.iter().zip(&stores) {
        check_encoded(entry, stored)?;
    }
    store_sizes.retain(|id, _| !changes.untrack.contains(id));
    let new_sizes = stores.iter().map(|stored| byte_size(stored));
    check_store_total(store_sizes.into_values().chain(new_sizes), Source::Change)?;

    let mut repo_write = RepoWrite::begin(ctx, &start)?;
    if let Some((sealed_key, _)) = &new_key {
        repo_write.write_manifest(&Manifest {
            sealed_key: Some(sealed_key.clone()),
        })?;
    }
    for id in &changes.untrack {
        repo_write.remove_entry(*id);
        state.recorded.remove(id);
    }
    for (NewEntry { id, entry, file }, stored) in new.iter().zip(&stores) {
        repo_write.write_store_file(*id, stored)?;
        repo_write.write_entry_file(*id, entry)?;
        state.record(*id, &entry.path, ContentHash::of(&file.bytes));
    }
    let untracked_refs: Vec<&HomePath> = untracked.iter().collect();
    let added_refs: Vec<&HomePath> = new.iter().map(|new_entry| &new_entry.entry.path).collect();
    repo_write.commit(&files_subject(&untracked_refs, &added_refs), &mut state)?;
    if let Some((sealed_key, keys)) = new_key {
        session.remember_store_keys(sealed_key, keys);
    }
    Ok(Some(Applied {
        untracked,
        added: new
            .into_iter()
            .map(|NewEntry { id, entry, .. }| AddedFile {
                id,
                path: entry.path,
            })
            .collect(),
    }))
}

/// The paths of `ids` in `entries`, in the same order. [`Error::NotTracked`] when one is missing
/// and [`Error::SelectedTwice`] when one is given twice.
fn untracked_paths(entries: &BTreeMap<EntryId, Entry>, ids: &[EntryId]) -> Result<Vec<HomePath>> {
    let mut seen = BTreeSet::new();
    ids.iter()
        .map(|id| {
            let path = entries
                .get(id)
                .map(|entry| entry.path.clone())
                .ok_or(Error::NotTracked)?;
            if !seen.insert(*id) {
                return Err(Error::SelectedTwice {
                    path: path.to_string(),
                });
            }
            Ok(path)
        })
        .collect()
}

/// Reads the home files of `add`. [`Error::AlreadyTracked`] for one that an entry in `staying`
/// tracks, and [`Error::SelectedTwice`] for one that an earlier file of `add` is; both compare
/// paths ignoring ASCII case, and the files the paths lead to.
fn read_new_files(
    home: &Path,
    paths: &Paths,
    staying: &[&Entry],
    add: &[NewFile],
) -> Result<Vec<HomeFile>> {
    let mut files: Vec<HomeFile> = Vec::with_capacity(add.len());
    for new_file in add {
        let path = &new_file.path;
        let file = read_home_file(path, home, paths)?;
        let same = |other: &HomePath, other_file: Option<FileId>| {
            other.folded() == path.folded() || other_file == Some(file.file_id)
        };
        if staying
            .iter()
            .any(|entry| same(&entry.path, file_id_of(&entry.path.expand(home))))
        {
            return Err(Error::AlreadyTracked {
                path: path.to_string(),
            });
        }
        if add
            .iter()
            .zip(&files)
            .any(|(earlier, earlier_file)| same(&earlier.path, Some(earlier_file.file_id)))
        {
            return Err(Error::SelectedTwice {
                path: path.to_string(),
            });
        }
        files.push(file);
    }
    Ok(files)
}

/// An entry to add: its new id, the entry and its home file.
struct NewEntry<'f> {
    id: EntryId,
    entry: Entry,
    file: &'f HomeFile,
}

/// The stores of the entries to add, in their order, and the sealed key and store keys of the data
/// key created for them; `None` when no data key was created.
struct Encoded {
    stores: Vec<Vec<u8>>,
    new_key: Option<(SealedKey, StoreKeys)>,
}

/// The entries of `changes.add`, whose home files are `files`, each with a new id that is not one
/// of `entries` or `changes.untrack`.
fn new_entries<'f>(
    repo: &Path,
    entries: &BTreeMap<EntryId, Entry>,
    changes: &Changes,
    files: &'f [HomeFile],
) -> Result<Vec<NewEntry<'f>>> {
    let mut taken: BTreeSet<EntryId> = entries.keys().chain(&changes.untrack).copied().collect();
    let mut new = Vec::with_capacity(files.len());
    for (new_file, file) in changes.add.iter().zip(files) {
        let id = unused_id(repo, &taken)?;
        taken.insert(id);
        let entry = Entry {
            path: new_file.path.clone(),
            permissions: file.permissions,
            encryption: new_file.encryption.clone(),
        };
        new.push(NewEntry { id, entry, file });
    }
    Ok(new)
}

/// The stores of `new`, encoded with the data key `sealed_key` seals, the one of `HEAD`, unlocked
/// with `session`, or, when there is none, with a new data key whose sealed key is returned for
/// `kumo.toml`. [`Error::RemoteHasDataKey`] when the upstream already has one, and
/// [`Error::RemoteBranchMissing`] when the remote has only other branches. Asks nothing when `new`
/// is empty. `None` when the user cancels.
fn encode_new(
    ctx: &Ctx,
    sealed_key: Option<&SealedKey>,
    session: &mut Session,
    prompts: &mut dyn Prompts,
    new: &[NewEntry<'_>],
) -> Result<Option<Encoded>> {
    if new.is_empty() {
        return Ok(Some(Encoded {
            stores: Vec::new(),
            new_key: None,
        }));
    }
    if let Some(sealed_key) = sealed_key {
        let Some(keys) = session.unlock(sealed_key, prompts)? else {
            return Ok(None);
        };
        return Ok(Some(Encoded {
            stores: encode_all(new, keys)?,
            new_key: None,
        }));
    }
    if upstream_has_sealed_key(ctx.git())? {
        return Err(Error::RemoteHasDataKey);
    }
    let Some((sealed_key, keys)) = new_sealed_key(ctx.kdf(), prompts)? else {
        return Ok(None);
    };
    let stores = encode_all(new, &keys)?;
    Ok(Some(Encoded {
        stores,
        new_key: Some((sealed_key, keys)),
    }))
}

/// The stores of `new`, encoded with `keys`.
fn encode_all(new: &[NewEntry<'_>], keys: &StoreKeys) -> Result<Vec<Vec<u8>>> {
    new.iter()
        .map(|NewEntry { id, entry, file }| encode_store(*id, entry, keys, &file.bytes))
        .collect()
}

/// Fetches, then whether the upstream's `kumo.toml` has a sealed key, once [`read_upstream`] has
/// checked the upstream. When the fetch fails or the remote has no branches, the upstream fetched
/// before is used; `false` when there is none. [`Error::RemoteBranchMissing`] when the remote has
/// only other branches.
fn upstream_has_sealed_key(git: &Git) -> Result<bool> {
    if let Err(e @ Error::RemoteBranchMissing { .. }) = git.fetch() {
        return Err(e);
    }
    match git.upstream_head()? {
        Some(upstream) => Ok(read_upstream(git, &upstream)?.sealed_key.is_some()),
        None => Ok(false),
    }
}

/// A new entry id that is not in `taken` and whose entry and store files do not exist in `repo`.
fn unused_id(repo: &Path, taken: &BTreeSet<EntryId>) -> Result<EntryId> {
    loop {
        let id = EntryId::generate()?;
        if !taken.contains(&id)
            && !fs::exists_no_follow(&repo.join(entry_file(id)))?
            && !fs::exists_no_follow(&repo.join(store_file(id)))?
        {
            return Ok(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_files_have_groups() {
        let group = |p: &str| catalog_group(&p.parse().unwrap());
        assert_eq!(group("~/.zshrc"), Group::Shell);
        assert_eq!(group("~/.config/git/config"), Group::Git);
        assert_eq!(group("~/.ssh/config"), Group::Ssh);
        assert_eq!(group("~/.vimrc"), Group::Editor);
        assert_eq!(group("~/.tmux.conf"), Group::Terminal);
        assert_eq!(group("~/.npmrc"), Group::Tool);
        assert_eq!(group("~/.ssh/keys/github"), Group::Other);
        assert_eq!(group("~/.testrc"), Group::Other);

        let mut seen = HashSet::new();
        for (_, path) in CATALOG {
            let path: HomePath = path.parse().unwrap();
            assert!(seen.insert(path.folded()), "{path} twice");
        }
    }

    fn variable(name: &str, suggested: bool, open_end: Option<OpenEnd>) -> Variable {
        Variable {
            name: name.to_owned(),
            suggested,
            open_end,
        }
    }

    #[test]
    fn variables_are_suggested_from_the_warning() {
        let bytes = b"PORT=8080\nAPI_TOKEN=x\nNOTE=\"open\nAPI_TOKEN=y\napi_token=z\\\n";
        assert_eq!(
            variables(bytes, &safety::scan(bytes)),
            Variables::Offered(vec![
                variable("PORT", false, None),
                variable("API_TOKEN", true, None),
                variable("NOTE", false, Some(OpenEnd::Quote)),
                variable("api_token", true, Some(OpenEnd::Backslash)),
            ])
        );
        assert_eq!(
            variables(b"# only\n\n", &SecretWarning::default()),
            Variables::Offered(Vec::new())
        );
    }

    #[test]
    fn variables_of_files_that_are_not_dotenv() {
        let bytes = b"A=\xff\n";
        assert_eq!(variables(bytes, &safety::scan(bytes)), Variables::NotUtf8);
        let bytes = b"A=1\n# c\n[section]\n";
        assert_eq!(
            variables(bytes, &safety::scan(bytes)),
            Variables::Unparseable { line: 3 }
        );
    }

    #[test]
    fn only_offered_variables_without_an_open_end_are_choosable() {
        let open = [
            variable("NOTE", false, Some(OpenEnd::Quote)),
            variable("PATHS", false, Some(OpenEnd::Backslash)),
        ];
        let offered = Variables::Offered(open.to_vec());
        assert_eq!(offered.offered(), open);
        assert!(!offered.choosable());
        let closed = Variables::Offered([&open[..], &[variable("PORT", false, None)]].concat());
        assert!(closed.choosable());
        for variables in [
            Variables::Offered(Vec::new()),
            Variables::NotUtf8,
            Variables::Unparseable { line: 1 },
        ] {
            assert_eq!(variables.offered(), []);
            assert!(!variables.choosable());
        }
    }
}
