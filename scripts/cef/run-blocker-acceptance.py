#!/usr/bin/env python3
"""Run isolated CEF acceptance from a normal desktop terminal.

No user profile, installed app or Keychain settings are changed. System-Keychain
runs may require the user to handle an OS authorization prompt themselves.
"""
import argparse
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import tempfile

parser = argparse.ArgumentParser()
parser.add_argument('--probe-dir', type=Path, default=Path(__file__).resolve().parents[2] / 'spike/cef-browser-probe')
parser.add_argument('--out', type=Path)
args = parser.parse_args()
root = args.probe_dir.resolve()
base = (args.out or Path(tempfile.mkdtemp(prefix='dozer-cef-blocker-acceptance.'))).resolve()
base.mkdir(parents=True, exist_ok=True)
if (base / 'summary.json').exists():
    raise SystemExit('Choose a fresh output directory; existing evidence will not be overwritten')
if not (root / 'dist/CEF Browser Probe.app/Contents/MacOS/cef-browser-probe').is_file():
    raise SystemExit('Build the candidate probe bundle first')
bash = '/opt/homebrew/bin/bash' if Path('/opt/homebrew/bin/bash').exists() else '/bin/bash'
results = []
for name, script, options in [
    ('multi-mock', 'run-multitarget-fixture.sh', ['--mock-keychain']),
    ('multi-system', 'run-multitarget-fixture.sh', []),
    ('login-mock', 'run-login-fixture.sh', ['--scope', 'project:p1', '--mock-keychain']),
    ('login-system', 'run-login-fixture.sh', ['--scope', 'project:p1']),
]:
    env = {key: value for key, value in os.environ.items() if not key.startswith(('PROBE_', 'LOGIN_FIXTURE_'))}
    case = base / name
    if name.startswith('multi'):
        env['PROBE_OUT'] = str(case)
    else:
        env['LOGIN_FIXTURE_OUT'] = str(case)
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            env['LOGIN_FIXTURE_PORT'] = str(sock.getsockname()[1])
    print(f'Running {name}; evidence: {case}', flush=True)
    timed_out = False
    with (base / (name + '.log')).open('w') as log:
        child = subprocess.Popen([bash, str(root / 'scripts' / script), *options],
                                 cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT,
                                 start_new_session=True)
        try:
            status = child.wait(timeout=150)
        except subprocess.TimeoutExpired:
            timed_out = True
            os.killpg(child.pid, signal.SIGTERM)
            try:
                status = child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                status = child.wait()
            # Include descendants still in this test's own group, never other apps.
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
    passed = status == 0 and not timed_out
    results.append({'case': name, 'passed': passed, 'exit': status, 'timed_out': timed_out})
    (base / 'summary.json').write_text(json.dumps(results, indent=2) + '\n')
    print(('PASS ' if passed else 'FAIL ') + name, flush=True)
print(f'Report: {base / "summary.json"}', flush=True)
raise SystemExit(0 if all(row['passed'] for row in results) else 1)
