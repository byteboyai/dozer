#!/usr/bin/env python3
"""Negative controls for the real-engine evidence validator, not engine tests."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class MultiEvidenceTests(unittest.TestCase):
    def test_missing_evidence_and_wrong_keychain_cannot_pass(self):
        rows = [{'event': 'initialize', 'data': {'scope': 'project-p1', 'sandbox': True, 'keychain_mode': 'mock'}}]
        rows += [{'event': 'target_created', 'data': {'target': f'target-{i}'}} for i in range(4)]
        rows += [{'event': 'multi_assert', 'data': {'step': i, 'passed': True}} for i in range(5)]
        rows += [{'event': 'multi_complete', 'data': {'passed': True, 'remaining_targets': 3}},
                 {'event': 'shutdown_complete', 'data': {'remaining_targets': 0}}]
        cases = [
            ('positive', rows, 'mock', True),
            ('wrong-keychain', rows, 'system', False),
            ('missing-complete', [r for r in rows if r['event'] != 'multi_complete'], 'mock', False),
            ('missing-target', rows[:4] + rows[5:], 'mock', False),
            ('missing-check', [r for r in rows if r['event'] != 'multi_assert' or r['data']['step'] != 2], 'mock', False),
            ('renderer-crash', rows + [{'event': 'renderer_crashed', 'data': {}}], 'mock', False),
        ]
        validator = Path(__file__).with_name('validate-multitarget.py')
        with tempfile.TemporaryDirectory() as folder:
            report = Path(folder) / 'report.jsonl'
            for name, evidence, mode, passed in cases:
                with self.subTest(name=name):
                    report.write_text('\n'.join(map(json.dumps, evidence)))
                    result = subprocess.run([sys.executable, str(validator), str(report), mode], capture_output=True)
                    self.assertEqual(result.returncode == 0, passed)


if __name__ == '__main__':
    unittest.main()
