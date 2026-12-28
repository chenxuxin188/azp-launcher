#!/usr/bin/env bash
# Prints the text of a GitHub release: what CHANGELOG.md says of one version.
#
#   release-notes.sh <version> [folder the changelog is in]
#
# Fails if it has no section for the version or the section is empty: a release
# goes out with what changed in it, or not at all.
set -euo pipefail

version="${1:?usage: release-notes.sh <version> [folder]}"
folder="${2:-.}"

# What the changelog has from the heading `## [<version>]` to the next `## `
# heading or to the link definitions at the end of the file, without the
# heading itself and the empty lines around. The file may have Windows line
# endings.
section() {
  local notes
  notes="$(tr -d '\r' < "$1" | awk -v want="## [$version]" '
    index($0, want) == 1 { inside = 1; next }
    inside && (/^## / || /^\[[^]]+\]: /) { exit }
    inside { print }
  ' | sed -e '/./,$!d' | sed -e ':a' -e '/^\n*$/{$d;N;ba' -e '}')"
  if [ -z "$notes" ]; then
    echo "$(basename "$1") has nothing under \"## [$version]\"" >&2
    return 1
  fi
  printf '%s\n' "$notes"
}

section "$folder/CHANGELOG.md"
