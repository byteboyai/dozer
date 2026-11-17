#!/usr/bin/env bash
# Read-only preflight. Does not create/import certificates or alter Keychain ACL/trust.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP="${1:-$ROOT/dist/CEF Browser Probe.app}"
if [[ ! -d "$APP" ]]; then
  echo "error: probe app not found: $APP" >&2
  exit 1
fi

echo "=== Available code-signing identities (current execution context) ==="
security find-identity -v -p codesigning
echo "=== Bundle verification (on-disk validity, not a renderer runtime test) ==="
codesign --verify --deep --strict --verbose=2 "$APP"
echo "=== Process and nested-library signatures ==="
python3 - "$APP" <<'PY'
from pathlib import Path
import subprocess, sys
root = Path(sys.argv[1])
magics = {b'\xfe\xed\xfa\xce', b'\xce\xfa\xed\xfe', b'\xfe\xed\xfa\xcf', b'\xcf\xfa\xed\xfe',
          b'\xca\xfe\xba\xbe', b'\xbe\xba\xfe\xca', b'\xca\xfe\xba\xbf', b'\xbf\xba\xfe\xca'}
for p in sorted(root.rglob('*')):
    if not p.is_file() or p.is_symlink(): continue
    with p.open('rb') as f: magic = f.read(4)
    if magic not in magics: continue
    result = subprocess.run(['codesign', '-d', '--verbose=2', str(p)], capture_output=True, text=True)
    if result.returncode: sys.exit(result.stderr)
    print(p.relative_to(root))
    for line in result.stderr.splitlines():
        if line.startswith(('Identifier=', 'TeamIdentifier=', 'Signature=', 'Authority=', 'CodeDirectory')):
            print('  ' + line)
PY
echo "For an Apple-signed control test: use an available Apple Development identity, or Developer ID Application for release validation."
echo "A self-signed certificate or successful codesign --verify is not proof that Chromium process validation will pass."
