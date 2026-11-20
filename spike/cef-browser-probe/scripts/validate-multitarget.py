#!/usr/bin/env python3
"""Require actual engine evidence for coexistence, scope isolation and child close."""
import json
import sys
from pathlib import Path
rows = [json.loads(line) for line in Path(sys.argv[1]).read_text().splitlines() if line.strip()]
initialized = [row['data'] for row in rows if row['event'] == 'initialize']
assert len(initialized) == 1 and initialized[0]['scope'] == 'project-p1'
if len(sys.argv) > 2:
    assert initialized[0].get('keychain_mode') == sys.argv[2], 'wrong Keychain mode'
assert initialized[0]['sandbox'] is True, 'sandbox must stay enabled'
created = [row['data']['target'] for row in rows if row['event'] == 'target_created']
assert len(created) == 4 and len(set(created)) == 4, 'expected four unique live target identities'
checks = [row['data'] for row in rows if row['event'] == 'multi_assert']
assert [check['step'] for check in checks] == list(range(5)), 'missing multi-target checks'
assert all(check['passed'] is True for check in checks), 'multi-target assertion failed'
complete = [row['data'] for row in rows if row['event'] == 'multi_complete']
assert len(complete) == 1 and complete[0] == {'passed': True, 'remaining_targets': 3}
assert not any(row['event'] in ('fatal', 'renderer_crashed', 'shutdown_error') for row in rows)
shutdown = [row['data'] for row in rows if row['event'] == 'shutdown_complete']
assert len(shutdown) == 1 and shutdown[0]['remaining_targets'] == 0, 'must drain all targets'
print('PASS: four targets, three scopes, shared/isolated storage, retained form after child close, clean shutdown')
