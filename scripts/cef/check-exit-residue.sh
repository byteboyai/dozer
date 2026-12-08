#!/usr/bin/env bash
# Check for leftover Dozer / CEF helper processes after the app was quit.
#
# Exit 0: nothing left. Exit 1: residue found (PID and command line printed).
# Run it after each quit scenario of the G2 manual matrix (item 9). It matches
# on the executable path, not on arguments, so unrelated processes that merely
# mention "dozerd" on their command line (cargo, editors) are not reported, and
# `dozer-mcp serve` (owned by external agents) is deliberately not counted.
#
# DOZER_RESIDUE_PATTERN overrides the extended regex matched against the
# executable path; it exists so the script itself can be tested.
set -u

PATTERN=${DOZER_RESIDUE_PATTERN:-'/Contents/MacOS/(dozer|dozerd)$|/Dozer CEF Helper[^/]*\.app/Contents/MacOS/|/dozer-cef-helper$'}

found=0
while read -r pid path; do
  [ -n "${pid:-}" ] || continue
  [ "$pid" = "$$" ] && continue
  if printf '%s\n' "$path" | grep -Eq "$PATTERN"; then
    found=1
    printf 'RESIDUE %s %s\n' "$pid" "$(ps -p "$pid" -o command= 2>/dev/null | cut -c1-200)"
  fi
done < <(ps -axo pid=,comm=)

if [ "$found" -eq 0 ]; then
  echo "no Dozer/CEF residue"
fi
exit "$found"
