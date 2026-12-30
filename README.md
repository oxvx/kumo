<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/cloud-dark.svg">
  <img src="assets/cloud-light.svg" width="180" alt="">
</picture>

# kumo

Sync your dotfiles between your Macs, encrypted, through your own private git repository.

<p><picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/menu-dark.svg">
  <img src="assets/menu-light.svg" alt="The menu of kumo: Sync, Files, Settings, Update and Quit">
</picture></p>

</div>

kumo is a terminal app for macOS. It has no server: your files go to a git repository you own, and
are encrypted by default before they are committed. You pick files from a list and enter one
passphrase. Sync shows what it will send and receive, and asks before it changes anything.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/oxvx/kumo/main/install.sh | sh
```

This installs the latest release in `~/.local/bin` after checking its SHA-256. kumo runs on Apple
silicon and Intel Macs and uses git 2.31 or later.

## Quick start

1. Create an empty **private** repository, for example
   [on GitHub](https://github.com/new?name=.kumo&visibility=private).
2. Let git sign in to it. With the [GitHub CLI](https://cli.github.com):

   ```sh
   gh auth login
   gh auth setup-git
   ```

3. Run `kumo`. Choose a theme, then enter the URL of the repository and a name for this Mac.
4. Press `f` for Files, mark files with Space and press Enter. kumo asks for a new passphrase when
   you add the first file.
5. Press `s` to sync.

On another Mac, install kumo, repeat steps 2 and 3 with the same URL, then press `s` and enter the
same passphrase.

The encrypted data in the repository is read only with this passphrase, and kumo never stores it.
Use a long, random one and keep it in a password manager.

## Encryption

In Files, press `e` on a marked or tracked file to choose how it is stored:

| Choice | What is encrypted |
|---|---|
| Encrypted (default) | the whole file |
| Values encrypted | the values you choose in a file of `NAME=value` lines, such as `.env` |
| Not encrypted | nothing |

<p><picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/values-dark.svg">
  <img src="assets/values-light.svg" alt="kumo asks which values of ~/.env to encrypt; the ones that look secret are checked">
</picture></p>

Files are encrypted with AES-256-GCM-SIV. The key is random and is stored in the repository,
encrypted with a key that scrypt derives from your passphrase.

The repository keeps these as plain text:

- the content of each file that is Not encrypted;
- with Values encrypted, everything except what follows `=` on the lines of the names you chose,
  so also comments and the later lines of a value of several lines;
- the path, permissions and encryption choice of each file;
- the name of each Mac, and the name, email and time of your git commits.

## How it works

- **Conflicts:** when two Macs change different lines of a file, kumo merges them. Otherwise it
  shows the differences and asks which version to keep.
- **Backups:** the version of a file that Sync replaces is kept for at least 30 days in
  `~/.kumo/backups`, as plain text.
- **Deleted files:** Sync restores a deleted file as long as it is tracked in Files.
- **Storage:** everything kumo keeps on a Mac is in `~/.kumo`. The repository holds only the files
  that kumo writes.
- **SSH:** kumo also accepts URLs such as `git@github.com:<you>/.kumo.git`, and uses the keys in
  `ssh-agent`.
- **Visibility:** at setup, kumo tries to read the repository without signing in, and refuses it
  when that works.

## Common tasks

**Start over with a new passphrase.** Create a new empty private repository, run
`mv ~/.kumo ~/.kumo-old` on every Mac, set up kumo again and add your files. After a leak, also
delete the old repository and replace the secrets that were in it.

**Undo a change.** To undo the latest edit of a file, revert its `Update …` commit, then sync; this
undoes every file in that commit. To undo an addition, stop tracking the file in Files, then sync.
Earlier versions stay in the git history.

```sh
git -C ~/.kumo/repo log
git -C ~/.kumo/repo revert <commit>
```

**Change the URL of the repository.**

```sh
git -C ~/.kumo/repo remote set-url origin <url>
```

## Update and uninstall

Press `u` in the menu to update. kumo checks the SHA-256 that GitHub gives for the file, then
replaces the program and starts again. It also looks for a new release by itself once a day.

To uninstall, sync, then delete the program and `~/.kumo`, which also holds the backups. Your
dotfiles stay where they are.

```sh
rm ~/.local/bin/kumo
rm -rf ~/.kumo
```

## License

[MIT](LICENSE)
