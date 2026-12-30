#!/bin/sh
# Installs kumo from its GitHub releases into ~/.local/bin, replacing a kumo that is there.
#
# Usage: install.sh [v<version>]
# Without a version, installs the latest release.
#
# Everything is in functions and the last line runs them, so a script cut short while it was
# downloaded runs nothing.
set -eu

REPO=https://github.com/oxvx/kumo

die() {
    echo "install.sh: $*" >&2
    exit 1
}

# Downloads $1 to the file $2.
download() {
    curl -q -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 --max-redirs 5 \
        --connect-timeout 10 --speed-limit 1024 --speed-time 30 -o "$2" "$1" \
        || die "cannot download $1"
}

main() {
    [ $# -le 1 ] || die "usage: install.sh [v<version>]"
    case ${1-} in
        "") release=latest/download ;;
        *[!v0-9.]* | [!v]*) die "not a version: $1; versions look like v0.1.2612280" ;;
        *) release=download/$1 ;;
    esac
    [ "$(uname -s)" = Darwin ] || die "kumo supports macOS only"
    # A shell that runs under Rosetta says x86_64 on Apple silicon too.
    if [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ] || [ "$(uname -m)" = arm64 ]; then
        cpu=aarch64
    else
        cpu=x86_64
    fi
    archive=kumo-$cpu-apple-darwin.tar.gz
    case ${HOME-} in
        /*) ;;
        *) die "HOME must be an absolute path" ;;
    esac
    bin=$HOME/.local/bin

    mkdir -p "$bin"
    # In the folder of the program, so that the move at the end replaces it at once.
    tmp=$(mktemp -d "$bin/.kumo-install-XXXXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM HUP

    echo "Downloading $archive..."
    download "$REPO/releases/$release/$archive" "$tmp/$archive"
    download "$REPO/releases/$release/$archive.sha256" "$tmp/$archive.sha256"
    want=$(cut -c 1-64 "$tmp/$archive.sha256")
    have=$(shasum -a 256 "$tmp/$archive" | cut -c 1-64)
    [ -n "$have" ] && [ "$want" = "$have" ] \
        || die "$archive does not match its SHA-256; nothing was installed"
    /usr/bin/tar -xzOqnf "$tmp/$archive" kumo >"$tmp/kumo" \
        || die "cannot unpack $archive; nothing was installed"
    chmod 755 "$tmp/kumo"
    # An empty file, which tar gives for a link or a folder, runs without an error.
    version=$("$tmp/kumo" --version) || version=
    case $version in
        "kumo "*) ;;
        *) die "the downloaded kumo does not run on this Mac; nothing was installed" ;;
    esac
    [ ! -d "$bin/kumo" ] || die "$bin/kumo is a folder; nothing was installed"
    mv -f "$tmp/kumo" "$bin/kumo"
    echo "Installed $version in $bin."

    case ":$PATH:" in
        *":$bin:"*) ;;
        *)
            echo "$bin is not in your PATH. Add this line to ~/.zshrc, then open a new terminal:"
            # shellcheck disable=SC2016
            echo '  export PATH="$HOME/.local/bin:$PATH"'
            return
            ;;
    esac
    found=$(command -v kumo || true)
    if [ -n "$found" ] && [ "$found" != "$bin/kumo" ]; then
        echo "The command kumo runs $found, which comes first in your PATH."
    fi
}

# Without its last brace this line is a syntax error, so main always gets every argument.
{ main "$@"; }
