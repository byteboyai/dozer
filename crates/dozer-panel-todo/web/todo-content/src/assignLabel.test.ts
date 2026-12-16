import test from 'node:test';
import assert from 'node:assert/strict';
import { assignedAgent } from './assignLabel.ts';

const agents = [{ kind: 'claude', label: 'Claude', icon_svg: '<svg/>', preserves_color: true }];

test('an assigned task names its agent', () => {
  assert.equal(assignedAgent('claude', agents)?.label, 'Claude');
});
test('an unassigned task or an unlisted agent has none', () => {
  assert.equal(assignedAgent(null, agents), null);
  assert.equal(assignedAgent('codex', agents), null);
});
