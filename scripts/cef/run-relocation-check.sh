#!/usr/bin/env bash
# A08: relocate a DOZER_CEF=1 bundle to a path with a space and CJK characters, hide the
# SDK cache, deny the network (loopback excepted), launch it, drive it over MCP, quit, and
# assert nothing is left running.
#
# Usage:
#   scripts/cef/run-relocation-check.sh "<path/to/Dozer AI Coder.app>" [--break-framework] \
#       [--mode auto|sandbox|sample] [--out results.json]
#
# This starts a real CEF GUI. Only one such run may be active on the machine: take
#   mkdir /private/tmp/dozer-cef-gui.lock   (rmdir it afterwards, also on failure)
# before running. All state lives in a temp DOZER_STATE_DIR/HOME; the user's real profile is
# never touched. See relocation_check.py for the step list.
set -euo pipefail
[[ $# -ge 1 ]] || { sed -n '2,11p' "${BASH_SOURCE[0]}" >&2; exit 2; }
exec python3 -I "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/relocation_check.py" "$@"
