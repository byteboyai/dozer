#!/usr/bin/env python3
"""Negative controls for probe acceptance; no CEF process is required."""
import base64
import copy
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('validate_report', Path(__file__).with_name('validate-report.py'))
validator = importlib.util.module_from_spec(spec)
spec.loader.exec_module(validator)
URL = 'http://127.0.0.1:8123/main.html'


class AcceptanceTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        root = Path(self.temp.name)
        self.report = root / 'report.jsonl'
        self.png = root / 'shots' / 'probe.png'
        self.png.parent.mkdir()
        self.png.write_bytes(base64.b64decode(
            'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aF1cAAAAASUVORK5CYII='))
        self.rows = [
            {'event': 'initialize', 'data': {'ok': 1}},
            {'event': 'load_end', 'data': {'url': URL, 'is_main': True, 'http_status': 200}},
            *[{'event': 'devtools_result', 'data': {
                'method': method, 'success': 1, 'body': '{"id":1,"result":{}}',
            }} for method in sorted(validator.REQUIRED_METHODS)],
            {'event': 'screenshot', 'data': {'path': str(self.png), 'bytes': self.png.stat().st_size}},
            {'event': 'shutdown_complete', 'data': {'remaining_targets': 0}},
        ]

    def errors(self, status=0):
        self.report.write_text(''.join(json.dumps(row) + '\n' for row in self.rows))
        return validator.validate(self.report, URL, status)[1]

    def response(self, method):
        return next(row['data'] for row in self.rows if row['event'] == 'devtools_result' and row['data']['method'] == method)

    def test_complete_evidence_passes(self):
        self.assertEqual(self.errors(), [])

    def test_http_200_alone_is_insufficient(self):
        self.rows = self.rows[:2]
        self.assertTrue(self.errors())

    def test_cdp_error_cannot_be_masked_by_success_flag(self):
        self.response('Accessibility.getFullAXTree')['body'] = '{"id":1,"error":{"code":-32000}}'
        self.assertTrue(self.errors())

    def test_evaluate_exception_is_failure(self):
        self.response('Runtime.evaluate')['body'] = '{"id":1,"result":{"exceptionDetails":{"text":"ReferenceError"}}}'
        self.assertTrue(self.errors())

    def test_large_response_uses_precomputed_status(self):
        data = self.response('Accessibility.getFullAXTree')
        data.update(body=None, success=0, failure={'code': -32000})
        self.assertTrue(self.errors())

    def test_missing_method_is_failure(self):
        self.rows = [row for row in self.rows if row['data'].get('method') != 'Page.getFrameTree']
        self.assertTrue(self.errors())

    def test_residual_or_pending_target_is_failure(self):
        for data in [{'remaining_targets': 1}, {'remaining_targets': 0, 'pending_create': True}, {}]:
            with self.subTest(data=data):
                self.rows[-1]['data'] = data
                self.assertTrue(self.errors())

    def test_missing_or_duplicate_shutdown_is_failure(self):
        original = copy.deepcopy(self.rows)
        self.rows.pop()
        self.assertTrue(self.errors())
        self.rows = original + [original[-1]]
        self.assertTrue(self.errors())

    def test_fatal_and_shutdown_error_are_failure(self):
        for event in validator.FAILURE_EVENTS:
            with self.subTest(event=event):
                self.rows.append({'event': event, 'data': {}})
                self.assertTrue(self.errors())
                self.rows.pop()

    def test_process_failure_cannot_be_masked_by_report(self):
        self.assertTrue(self.errors(status=70))

    def test_missing_screenshot_is_failure(self):
        self.png.unlink()
        self.assertTrue(self.errors())

    def test_screenshot_must_be_png_and_inside_this_run(self):
        self.png.write_bytes(b'not a PNG')
        self.assertTrue(self.errors())
        next(row['data'] for row in self.rows if row['event'] == 'screenshot')['path'] = '/tmp/unrelated.png'
        self.assertTrue(self.errors())


if __name__ == '__main__':
    unittest.main()
