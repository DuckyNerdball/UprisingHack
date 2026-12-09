#!/bin/sh
# Prints the body of one CHANGELOG.md section, from under its "## [<name>]" heading
# to the next "## [" heading, without the link references at the end of the file.
# Usage: changelog-section.sh <name> [CHANGELOG.md], where <name> is a version such
# as 0.5.0 or "Unreleased". Exits 1 if the section is missing or empty.
set -eu
name=$1
file=${2:-CHANGELOG.md}
awk -v head="## [$name]" '
  index($0, head) == 1 { found = 1; next }
  found && /^## \[/ { exit }
  found && /^\[[^]]+\]: / { next }
  found { print }
' "$file" | awk 'NF { seen = 1 } seen' > "${TMPDIR:-/tmp}/changelog-section.$$"
if ! grep -q . "${TMPDIR:-/tmp}/changelog-section.$$"; then
  rm -f "${TMPDIR:-/tmp}/changelog-section.$$"
  echo "CHANGELOG.md has no \"## [$name]\" section, or it is empty" >&2
  exit 1
fi
cat "${TMPDIR:-/tmp}/changelog-section.$$"
rm -f "${TMPDIR:-/tmp}/changelog-section.$$"
