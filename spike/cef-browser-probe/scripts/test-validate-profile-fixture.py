#!/usr/bin/env python3
"""Negative controls for project-profile evidence validation."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

VALIDATOR = Path(__file__).with_name('validate-profile-fixture.py')


class ProfileEvidenceTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        for i in (1, 2, 3):
            fresh = i == 3
            state = {
                'pageRuns': 2 if i == 2 else 1,
                'cookie': '' if fresh else 'probe_persistent=1; probe_session=1',
                'localStorage': None if fresh else 'kept',
                'idbPrevious': 'run1-value' if i == 2 else 'none',
            }
            root = self.base / ('profile-b' if fresh else 'profile-a')
            rows = [
                {'event': 'initialize', 'data': {
                    'scope': 'project-p1',
                    'profile': str(root / 'browser/cef/profiles/project-p1'),
                }},
                {'event': 'devtools_result', 'data': {
                    'method': 'Runtime.evaluate',
                    'body': json.dumps({'result': {'result': {'value': json.dumps(state)}}}),
                }},
            ]
            folder = self.base / f'run{i}'
            folder.mkdir()
            (folder / 'report.jsonl').write_text('\n'.join(map(json.dumps, rows)))

    def mutate(self, change):
        for report in self.base.glob('run*/report.jsonl'):
            rows = [json.loads(line) for line in report.read_text().splitlines()]
            change(rows)
            report.write_text('\n'.join(map(json.dumps, rows)))

    def validate(self, scope='project:p1'):
        return subprocess.run([sys.executable, str(VALIDATOR), str(self.base), scope],
                              capture_output=True, text=True)

    def test_valid_project(self):
        self.assertEqual(self.validate().returncode, 0)

    def test_global_evidence_cannot_pass_as_project(self):
        def change(rows):
            data = rows[0]['data']
            data['scope'] = 'global'
            data['profile'] = str(Path(data['profile']).with_name('global'))
        self.mutate(change)
        self.assertNotEqual(self.validate().returncode, 0)
        self.assertEqual(self.validate('global').returncode, 0)

    def test_wrong_project_is_rejected(self):
        self.assertNotEqual(self.validate('project:p2').returncode, 0)

    def test_nested_old_path_is_rejected(self):
        self.mutate(lambda rows: rows[0]['data'].update(
            profile=str(Path(rows[0]['data']['profile']).parent / 'projects/p1')))
        self.assertNotEqual(self.validate().returncode, 0)

    def test_wrong_product_root_is_rejected(self):
        self.mutate(lambda rows: rows[0]['data'].update(
            profile='/tmp/unrelated/browser/cef/profiles/project-p1'))
        self.assertNotEqual(self.validate().returncode, 0)

    def test_missing_or_duplicate_initialize_is_rejected(self):
        self.mutate(lambda rows: rows.insert(0, rows[0].copy()))
        self.assertNotEqual(self.validate().returncode, 0)
        self.mutate(lambda rows: rows.__setitem__(slice(None),
                    [row for row in rows if row['event'] != 'initialize']))
        self.assertNotEqual(self.validate().returncode, 0)

    def test_invalid_scope_is_rejected_before_launch(self):
        runner = VALIDATOR.with_name('run-profile-fixture.sh')
        for args in (['--scope'], ['--scope', 'project:'],
                     ['--scope', 'project:../escape'], ['--scope', 'projects:p1']):
            result = subprocess.run(['bash', str(runner), *args], capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0, args)
            self.assertNotIn('--- run1 ---', result.stdout)


if __name__ == '__main__':
    unittest.main()
