#!/usr/bin/env bash
# Updates Trackcast to the newest release, if there is one, on Linux and macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/spuntik1205/trackcast/main/update.sh | bash
#
# --prefix <dir> updates a copy in <dir>/bin. install.sh does the work.
set -euo pipefail

main() {
    local here script url
    url="https://raw.githubusercontent.com/${TRACKCAST_REPO:-spuntik1205/trackcast}/main/install.sh"
    here="$(dirname "${BASH_SOURCE[0]:-}")"
    # Empty when this script is piped into bash.
    if [[ -n "${BASH_SOURCE[0]:-}" && -f "$here/install.sh" ]]; then
        script="$(cat "$here/install.sh")"
    else
        script="$(curl -fsSL --retry 3 --proto '=https' --proto-redir '=https' "$url")" || {
            echo "Error: could not download $url" >&2
            exit 1
        }
    fi
    bash -c "$script" install.sh --update "$@"
}

main "$@"
