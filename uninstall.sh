#!/usr/bin/env bash
# Removes Trackcast on Linux and macOS. Your projects and settings stay.
#
#   curl -fsSL https://raw.githubusercontent.com/spuntik1205/trackcast/main/uninstall.sh | bash
#
# --purge deletes your projects and settings too. install.sh does the work.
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
    bash -c "$script" install.sh --uninstall "$@"
}

main "$@"
