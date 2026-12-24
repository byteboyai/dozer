import test from 'node:test';
import assert from 'node:assert/strict';
import { ICONS, AGENT_ICONS } from './agentIcons.ts';

test('AGENT_ICONS covers all eight known agent labels with non-empty icon markup', () => {
  const labels = ['claude', 'codebuddy', 'opencode', 'codex', 'aider', 'goose', 'v8agent', 'shell'] as const;
  for (const label of labels) {
    const icon = AGENT_ICONS[label];
    assert.ok(icon, `missing AGENT_ICONS for ${label}`);
    assert.ok(icon.startsWith('<svg'), `${label} icon must be an <svg> string`);
  }
});

test('agent colors are not hardcoded in the web bundle', async () => {
  const fs = await import('node:fs');
  const src = fs.readFileSync(new URL('./agentIcons.ts', import.meta.url), 'utf8');
  const tail = src.slice(src.indexOf('export const AGENT_ICONS'));
  assert.doesNotMatch(tail, /#[0-9a-fA-F]{6}/, 'agent icon map must not embed fixed colors');
});

test('v8agent and shell fall back to the generic bot icon', () => {
  assert.equal(AGENT_ICONS.v8agent, ICONS.bot);
  assert.equal(AGENT_ICONS.shell, ICONS.bot);
});

test('ICONS.user is a distinct icon from ICONS.bot', () => {
  assert.notEqual(ICONS.user, ICONS.bot);
  assert.ok(ICONS.user.startsWith('<svg'));
});
