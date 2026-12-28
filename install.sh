#!/usr/bin/env bash
# Installs the newest release of Trackcast from GitHub for the current user, on Linux and
# macOS. update.sh and uninstall.sh use it too.
#
#   curl -fsSL https://raw.githubusercontent.com/spuntik1205/trackcast/main/install.sh | bash
#
# Everything is inside main, so that a download cut off halfway does nothing.
set -euo pipefail

REPO="${TRACKCAST_REPO:-spuntik1205/trackcast}"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"

usage() {
    cat <<EOF
Usage: install.sh [--version <1.2.3>] [--prefix <dir>] [--update | --uninstall [--purge]]

  --version     install this version instead of the newest
  --prefix      Linux: put the program in <dir>/bin (default: ~/.local)
  --update      only install if there is a newer version, in the place it is in now
  --uninstall   remove Trackcast
  --purge       with --uninstall, also delete projects and settings
EOF
}

fail() {
    echo "Error: $*" >&2
    exit 1
}

# Works when this script is piped into bash, where standard input is the script itself.
confirm() {
    local answer=""
    { true </dev/tty; } 2>/dev/null || return 1
    read -r -p "$1 [y/N] " answer </dev/tty
    [[ "$answer" == [yY]* ]]
}

fetch() {
    curl -fL --retry 3 --proto '=https' --proto-redir '=https' "$@"
}

sha256() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

newest_version() {
    # The page of the newest release redirects to .../releases/tag/v1.2.3
    local url
    url="$(fetch -sSI -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest")" ||
        fail "could not reach https://github.com/$REPO/releases"
    [[ "$url" == */tag/v* ]] || fail "https://github.com/$REPO has no releases yet"
    echo "${url##*/tag/v}"
}

refresh_desktop() {
    if command -v update-desktop-database >/dev/null; then
        update-desktop-database "$DATA_HOME/applications" >/dev/null 2>&1 || true
    fi
    if command -v gtk-update-icon-cache >/dev/null; then
        gtk-update-icon-cache -f -t "$DATA_HOME/icons/hicolor" >/dev/null 2>&1 || true
    fi
}

missing_libraries() {
    LC_ALL=C ldd "$PREFIX/bin/trackcast" 2>/dev/null | awk '/=> not found/ { print $1 }' | sort -u | xargs || true
}

install_linux() {
    local files="$1" version="$2" bin="$PREFIX/bin" escaped
    if [[ "$(LC_ALL=C ldd "$files/trackcast" 2>&1)" == *'version `GLIBC_'*'not found'* ]]; then
        fail "this system is too old for Trackcast. It needs glibc 2.35 or newer, as in Ubuntu 22.04 and Debian 12."
    fi
    mkdir -p "$bin" "$DATA_HOME/applications"
    # Replaced in one step, which also works while Trackcast is running.
    install -m 755 "$files/trackcast" "$bin/.trackcast.new"
    mv -f "$bin/.trackcast.new" "$bin/trackcast"
    escaped="$(printf '%s' "$bin" | sed 's/[&|]/\\&/g')"
    {
        sed "s|^Exec=trackcast|Exec=\"$escaped/trackcast\"|" "$files/trackcast.desktop"
        echo "X-Trackcast-Version=$version"
    } >"$DATA_HOME/applications/trackcast.desktop"
    if [[ -f "$files/trackcast.png" ]]; then
        mkdir -p "$DATA_HOME/icons/hicolor/256x256/apps"
        install -m 644 "$files/trackcast.png" "$DATA_HOME/icons/hicolor/256x256/apps/trackcast.png"
    fi
    refresh_desktop
    echo "Installed to $bin/trackcast and added to your app menu."
    case ":$PATH:" in
        *":$bin:"*) ;;
        *) echo "Note: $bin is not in your PATH, so 'trackcast' will not work in a terminal." ;;
    esac
}

# macOS does not open apps without a certificate from Apple when they were downloaded, but
# it does open what was built on the same Mac.
build_macos() {
    local files="$1" version="$2" source="$WORK/source"
    echo "Building Trackcast on this Mac. This takes several minutes…"
    mkdir "$source"
    fetch -sS -o "$WORK/source.tar.gz" "https://github.com/$REPO/archive/refs/tags/v$version.tar.gz" ||
        fail "could not download the source code"
    tar -xzf "$WORK/source.tar.gz" -C "$source" --strip-components 1
    (cd "$source" && CARGO_TARGET_DIR="$WORK/target" cargo build --release --locked -p trackcast </dev/null) ||
        fail "Trackcast could not be built. The reason is above."

    # The rest of the app, such as its icon, is the same as in the release.
    rm -rf "$files/Trackcast.app/Contents/_CodeSignature"
    cp "$WORK/target/release/trackcast" "$files/Trackcast.app/Contents/MacOS/trackcast"
    xattr -cr "$files/Trackcast.app"
    codesign --force --sign - "$files/Trackcast.app" || fail "the app could not be signed"
}

need_build_tools() {
    xcode-select -p >/dev/null 2>&1 ||
        fail "Apple's command line tools are needed. Run this, wait until it is done, and try again: xcode-select --install"
    # Rust may have been installed without a new terminal since.
    PATH="$PATH:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin"
    command -v cargo >/dev/null && return 0
    echo "Trackcast is built on this Mac, which needs Rust."
    if command -v brew >/dev/null; then
        offer brew install rust
        hash -r
    fi
    command -v cargo >/dev/null || fail "install Rust from https://rustup.rs, then try again"
}

install_macos() {
    local files="$1" apps="$HOME/Applications"
    mkdir -p "$apps"
    rm -rf "$apps/.Trackcast.new"
    cp -R "$files/Trackcast.app" "$apps/.Trackcast.new"
    rm -rf "$apps/Trackcast.app"
    mv "$apps/.Trackcast.new" "$apps/Trackcast.app"
    touch "$apps/Trackcast.app"
    echo "Installed to $apps/Trackcast.app"
}

# Asks before running the given command.
offer() {
    if confirm "Run '$*' now?"; then
        "$@" </dev/tty || echo "That did not work." >&2
    else
        echo "You can do it later with: $*"
    fi
}

offer_libraries() {
    local missing alsa=libasound2
    missing="$(missing_libraries)"
    [[ -n "$missing" ]] || return 0
    echo
    echo "Trackcast will not start until these libraries are installed: $missing"
    if command -v pacman >/dev/null; then
        offer sudo pacman -S --needed alsa-lib libxcb libxkbcommon libxkbcommon-x11
    elif command -v dnf >/dev/null; then
        offer sudo dnf install alsa-lib libxcb libxkbcommon libxkbcommon-x11
    elif command -v apt-get >/dev/null; then
        # The name since Ubuntu 24.04 and Debian 13.
        if apt-cache show libasound2t64 >/dev/null 2>&1; then alsa=libasound2t64; fi
        offer sudo apt-get install "$alsa" libxcb1 libxkbcommon0 libxkbcommon-x11-0
    fi
}

has_ffmpeg() {
    local folder encoders
    for folder in "" /opt/homebrew/opt/ffmpeg-full/bin/ /usr/local/opt/ffmpeg-full/bin/; do
        encoders="$("${folder}ffmpeg" -hide_banner -encoders 2>/dev/null)" || continue
        [[ "$encoders" == *libx264* && "$encoders" == *libtheora* ]] && return 0
    done
    return 1
}

offer_ffmpeg() {
    has_ffmpeg && return 0
    local -a install=()
    local slow=0
    if [[ "$OS" == Darwin ]]; then
        # Homebrew's plain "ffmpeg" cannot make Choicer Voicer packs.
        if command -v brew >/dev/null; then install=(brew install ffmpeg-full); fi
        if [[ "$(uname -m)" == x86_64 || "$(sw_vers -productVersion | cut -d. -f1)" -lt 15 ]]; then
            slow=1
        fi
    elif command -v pacman >/dev/null; then
        install=(sudo pacman -S --needed ffmpeg)
    elif command -v apt-get >/dev/null; then
        install=(sudo apt-get install ffmpeg)
    fi

    echo
    echo "Trackcast works with videos through FFmpeg, which is missing or lacks H.264 or Theora."
    if [[ ${#install[@]} -gt 0 ]]; then
        if [[ "$slow" == 1 ]]; then
            echo "Homebrew has no ready-made ffmpeg-full for this Mac, so it builds it, which can take hours."
        fi
        offer "${install[@]}"
    elif [[ "$OS" == Darwin ]]; then
        echo "Install Homebrew from https://brew.sh, then run: brew install ffmpeg-full"
    elif command -v dnf >/dev/null; then
        echo "Fedora's own FFmpeg has no H.264 encoder. Install the full one from https://rpmfusion.org"
    else
        echo "Install FFmpeg with your package manager."
    fi
}

# The menu entry knows the --prefix that was used.
program_in_menu() {
    local entry="$DATA_HOME/applications/trackcast.desktop"
    [[ ! -f "$entry" ]] || sed -n 's/^Exec="\(\/.*\/bin\/trackcast\)" %f$/\1/p' "$entry"
}

# Says whether there is something to do. Nothing if the newest version is installed.
wants_update() {
    local newest="$1" entry="$DATA_HOME/applications/trackcast.desktop" program="" current=""
    local app="$HOME/Applications/Trackcast.app"
    if [[ "$OS" == Darwin ]]; then
        [[ -d "$app" ]] || fail "Trackcast was not found in $HOME/Applications. Install it with install.sh first."
        current="$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist" 2>/dev/null)" || current=""
    else
        program="$(program_in_menu)"
        if [[ "$PREFIX_GIVEN" == 0 && -f "$program" ]]; then PREFIX="${program%/bin/trackcast}"; fi
        [[ -f "$PREFIX/bin/trackcast" ]] ||
            fail "Trackcast was not found in $PREFIX/bin. Install it with install.sh first."
        # Version 1.0.0 did not write this down yet.
        if [[ "$program" -ef "$PREFIX/bin/trackcast" ]]; then
            current="$(sed -n 's/^X-Trackcast-Version=//p' "$entry")"
        fi
    fi
    if [[ "$current" == "$newest" ]]; then
        echo "Trackcast $current is the newest version."
        return 1
    fi
    echo "Updating Trackcast ${current:+from $current }to $newest"
}

uninstall() {
    local data entry="$DATA_HOME/applications/trackcast.desktop" program="" other="" found=0
    case "$OS" in
        Linux)
            [[ ! -f "$PREFIX/bin/trackcast" ]] || found=1
            program="$(program_in_menu)"
            # A copy in another place than the given one stays, and the menu entry with it.
            if [[ "$PREFIX_GIVEN" == 1 && -f "$program" && ! "$program" -ef "$PREFIX/bin/trackcast" ]]; then
                other="$program"
                rm -f "$PREFIX/bin/trackcast"
            else
                [[ ! -f "$entry" ]] || found=1
                rm -f "${program:-$PREFIX/bin/trackcast}" "$PREFIX/bin/trackcast" "$entry" \
                    "$DATA_HOME/icons/hicolor/256x256/apps/trackcast.png"
                refresh_desktop
            fi
            data="$DATA_HOME/trackcast"
            ;;
        Darwin)
            [[ ! -d "$HOME/Applications/Trackcast.app" ]] || found=1
            rm -rf "$HOME/Applications/Trackcast.app"
            data="$HOME/Library/Application Support/trackcast"
            ;;
    esac
    if [[ "$found" == 1 ]]; then
        echo "Trackcast was removed."
    elif [[ -n "$other" ]]; then
        echo "Trackcast was not found in $PREFIX/bin."
    elif [[ "$OS" == Linux ]]; then
        echo "Trackcast was not found. If you installed it with --prefix, add the same --prefix."
    else
        echo "Trackcast was not found in $HOME/Applications."
    fi
    [[ -z "$other" ]] || echo "Another copy is still at $other"
    if [[ "$PURGE" == 1 ]]; then
        rm -rf "$data"
        echo "Projects and settings were deleted."
    elif [[ -d "$data" ]]; then
        echo "Your projects and settings are still in $data"
    fi
}

main() {
    local version="" remove=0 update=0 asset base
    PREFIX_GIVEN=0
    [[ -z "${PREFIX:-}" ]] || PREFIX_GIVEN=1
    PREFIX="${PREFIX:-$HOME/.local}"
    PURGE=0
    OS="$(uname -s)"
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --version) version="${2:?--version needs a value}"; version="${version#v}"; shift 2 ;;
            --prefix) PREFIX="${2:?--prefix needs a value}"; PREFIX_GIVEN=1; shift 2 ;;
            --update) update=1; shift ;;
            --uninstall) remove=1; shift ;;
            --purge) PURGE=1; shift ;;
            -h | --help) usage; exit 0 ;;
            *) usage >&2; fail "unknown option $1" ;;
        esac
    done
    [[ "$PURGE" == 0 || "$remove" == 1 ]] || fail "--purge only works together with --uninstall"
    [[ "$update" == 0 || "$remove" == 0 ]] || fail "choose either --update or --uninstall"
    [[ "$PREFIX" == /* ]] || PREFIX="$PWD/$PREFIX"
    # These have a special meaning in the menu entry.
    [[ "$PREFIX" != *[\"\`\$\\%]* ]] || fail "--prefix cannot contain \" \` \$ \\ or %"

    case "$OS-$(uname -m)" in
        Linux-x86_64) asset="Trackcast-linux-x64.tar.gz" ;;
        Darwin-*) asset="Trackcast-macos-universal.tar.gz" ;;
        Linux-*) fail "there is no ready-made version for $(uname -m) yet. Build it from source." ;;
        *) fail "this script is for Linux and macOS. On Windows, use the setup from https://github.com/$REPO/releases/latest" ;;
    esac
    if [[ "$remove" == 1 ]]; then
        uninstall
        return
    fi
    [[ "$(id -u)" != 0 ]] || fail "run this as yourself, not as root"
    command -v curl >/dev/null || fail "curl is needed"

    [[ -n "$version" ]] || version="$(newest_version)"
    [[ "$version" =~ ^[0-9A-Za-z.+-]+$ ]] || fail "'$version' is not a version"
    if [[ "$update" == 1 ]]; then wants_update "$version" || return 0; fi
    [[ "$OS" != Darwin ]] || need_build_tools
    base="https://github.com/$REPO/releases/download/v$version"
    WORK="$(mktemp -d)"
    trap 'rm -rf "$WORK"' EXIT

    # The braces matter: the bash of macOS takes the "…" for a part of the name.
    echo "Downloading Trackcast ${version}…"
    fetch --progress-bar -o "$WORK/$asset" "$base/$asset" || fail "could not download $base/$asset"
    fetch -sS -o "$WORK/SHA256SUMS" "$base/SHA256SUMS" || fail "could not download the checksums"
    local expected
    expected="$(awk -v name="$asset" '$2 == name { print $1 }' "$WORK/SHA256SUMS")"
    [[ -n "$expected" && "$expected" == "$(sha256 "$WORK/$asset")" ]] ||
        fail "the download is damaged. Try again."

    mkdir "$WORK/files"
    tar -xzf "$WORK/$asset" -C "$WORK/files"
    case "$OS" in
        Linux)
            install_linux "$WORK/files" "$version"
            offer_libraries
            ;;
        Darwin)
            build_macos "$WORK/files" "$version"
            install_macos "$WORK/files"
            ;;
    esac
    offer_ffmpeg
    [[ "$OS" == Linux && -n "$(missing_libraries)" ]] || echo "Trackcast $version is ready."
}

main "$@"
