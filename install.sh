#!/bin/sh
# Install vilu2: download the latest release for this machine and put the
# binary in ~/.local/bin.
#
#   curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu2/master/install.sh | sh
#
# VILU2_VERSION picks a release other than the latest, as in v0.1.0.
# VILU2_INSTALL_DIR picks a directory other than ~/.local/bin.

set -eu

REPO="amirbilu/vilu2"
# The binary, and the start of each archive's name: release.yml's BINARY.
NAME="vilu2"

fail() {
    echo "$NAME: $1" >&2
    exit 1
}

# All in a function, so that a download cut short runs none of it.
main() {
    command -v curl >/dev/null || fail "curl is needed to download the release"
    command -v tar >/dev/null || fail "tar is needed to unpack the release"

    os=$(uname -s)
    arch=$(uname -m)
    case "$os-$arch" in
        Linux-x86_64 | Linux-amd64) name="linux-x86_64" ;;
        Linux-aarch64 | Linux-arm64) name="linux-aarch64" ;;
        Darwin-arm64) name="macos-aarch64" ;;
        Darwin-x86_64)
            # A shell under Rosetta says x86_64 on Apple silicon; the native
            # build is the better one there.
            if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
                name="macos-aarch64"
            else
                name="macos-x86_64"
            fi
            ;;
        *) fail "there is no release for $os $arch yet; build it with cargo instead" ;;
    esac

    archive="$NAME-$name.tar.gz"
    if [ -n "${VILU2_VERSION:-}" ]; then
        url="https://github.com/$REPO/releases/download/$VILU2_VERSION"
    else
        url="https://github.com/$REPO/releases/latest/download"
    fi
    dir="${VILU2_INSTALL_DIR:-$HOME/.local/bin}"

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    # Some shells, such as dash, run no EXIT trap when a signal ends them, so
    # a signal exits here instead and the temp dir is still removed.
    trap 'exit 1' HUP INT TERM

    echo "Downloading $archive"
    curl -fsSL "$url/$archive" -o "$tmp/$archive" ||
        fail "could not download $url/$archive"
    curl -fsSL "$url/$archive.sha256" -o "$tmp/$archive.sha256" ||
        fail "could not download the checksum of $archive"

    # The checksum file names the archive, so it is checked from beside it.
    if command -v sha256sum >/dev/null; then
        (cd "$tmp" && sha256sum -c "$archive.sha256" >/dev/null) ||
            fail "the download does not match its checksum"
    elif command -v shasum >/dev/null; then
        (cd "$tmp" && shasum -a 256 -c "$archive.sha256" >/dev/null) ||
            fail "the download does not match its checksum"
    else
        fail "sha256sum or shasum is needed to check the download"
    fi

    tar -xzf "$tmp/$archive" -C "$tmp"
    mkdir -p "$dir"
    # Moved into place in one step, so a vilu2 that is running is not cut
    # short. A server already running goes on as it was until it is stopped.
    cp "$tmp/$NAME-$name/$NAME" "$dir/.$NAME.new"
    chmod 755 "$dir/.$NAME.new"
    mv "$dir/.$NAME.new" "$dir/$NAME"

    echo "Installed $NAME in $dir"
    case ":$PATH:" in
        *":$dir:"*) ;;
        *) echo "$dir is not on your PATH. Add it, or run $dir/$NAME" ;;
    esac
}

main
