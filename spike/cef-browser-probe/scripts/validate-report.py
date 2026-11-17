#!/usr/bin/env python3
"""Validate actual CEF outcomes; process exit or receiving CDP is insufficient."""
import argparse
import json
from pathlib import Path
import sys

REQUIRED_METHODS = {
    'Page.enable', 'Network.enable', 'Runtime.evaluate', 'Page.getFrameTree',
    'Target.getTargets', 'Accessibility.getFullAXTree', 'Page.captureScreenshot',
}
FAILURE_EVENTS = {
    'fatal', 'shutdown_error', 'screenshot_error', 'renderer_crashed',
    'provider_unavailable', 'devtools_dispatch_error',
}


def validate(report, target_url, process_status=0):
    rows = [json.loads(line) for line in report.read_text().splitlines() if line.strip()]
    failures = []
    if process_status != 0:
        failures.append(f'process exited with status {process_status}')
    for row in rows:
        event, data = row['event'], row.get('data', {})
        if event in FAILURE_EVENTS:
            failures.append(f'{event}: {data}')
        if event == 'devtools_event' and data.get('method') == 'Inspector.targetCrashed':
            failures.append('Inspector.targetCrashed')
    if not any(row['event'] == 'initialize' and row.get('data', {}).get('ok') == 1 for row in rows):
        failures.append('missing successful initialize')
    if target_url.startswith(('http://', 'https://')):
        if not any(row['event'] == 'load_end'
                   and row.get('data', {}).get('is_main') is True
                   and row['data'].get('url') == target_url
                   and 200 <= row['data'].get('http_status', 0) < 400 for row in rows):
            failures.append('HTTP(S) main document did not finish loading')

    succeeded = set()
    for row in rows:
        if row['event'] != 'devtools_result':
            continue
        data = row.get('data', {})
        method = data.get('method')
        valid = data.get('success') == 1 and not data.get('failure')
        # Small raw bodies provide an additional independent check. Large ones
        # rely on the structured status computed before the host truncates them.
        if data.get('body') is not None:
            body = json.loads(data['body'])
            valid = valid and isinstance(body.get('result'), dict) and 'error' not in body
            valid = valid and 'exceptionDetails' not in body.get('result', {})
        if not valid:
            failures.append(f'CDP failure: {method}')
        else:
            succeeded.add(method)
    missing = REQUIRED_METHODS - succeeded
    if missing:
        failures.append(f'missing successful CDP methods: {", ".join(sorted(missing))}')

    shutdowns = [row['data'] for row in rows if row['event'] == 'shutdown_complete']
    if len(shutdowns) != 1 or shutdowns[0].get('remaining_targets') != 0 or shutdowns[0].get('pending_create', False):
        failures.append('missing clean shutdown (remaining_targets must be 0, no pending creation)')

    screenshots = [row['data'] for row in rows if row['event'] == 'screenshot']
    if not screenshots:
        failures.append('missing screenshot artifact')
    for shot in screenshots:
        path = Path(shot.get('path', '')).resolve()
        if not path.is_relative_to((report.parent / 'shots').resolve()):
            failures.append('screenshot path is outside this run')
            continue
        if not path.is_file():
            failures.append(f'screenshot missing: {path}')
            continue
        content = path.read_bytes()
        if len(content) != shot.get('bytes') or len(content) < 24 or not content.startswith(b'\x89PNG\r\n\x1a\n'):
            failures.append(f'invalid PNG screenshot: {path}')
    return rows, failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('report', type=Path)
    parser.add_argument('target_url')
    parser.add_argument('--process-status', type=int, default=0)
    args = parser.parse_args()
    try:
        rows, failures = validate(args.report, args.target_url, args.process_status)
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f'FAIL: invalid probe evidence: {error}', file=sys.stderr)
        return 1
    for row in rows:
        # Raw CDP bodies may contain cookies/page content or huge screenshots.
        data = {key: value for key, value in row.get('data', {}).items() if key != 'body'}
        print(f'{row["event"]}: {json.dumps(data, ensure_ascii=False)[:300]}')
    for failure in failures:
        print(f'FAIL: {failure}', file=sys.stderr)
    if not failures:
        print('PASS: navigation, DevTools, screenshot artifact and clean shutdown')
    return int(bool(failures))


if __name__ == '__main__':
    sys.exit(main())
