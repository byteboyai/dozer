import test from 'node:test';
import assert from 'node:assert/strict';
import { fitHeight, MAX_INPUT_HEIGHT } from '../../../../dozer-app/web/shared/autogrow.ts';

// 浏览器里:height=auto 时 scrollHeight 是正文实际需要的高度。
const area = (needed: number) => ({ scrollHeight: needed, style: { height: '999px', overflowY: '' } });

test('content within the default lines keeps the default height', () => {
  const el = area(40);
  fitHeight(el, 72);
  assert.equal(el.style.height, '72px');
  assert.equal(el.style.overflowY, 'hidden');
});

test('longer content grows the box, shorter content shrinks it back', () => {
  const el = area(150);
  fitHeight(el, 72);
  assert.equal(el.style.height, '150px');
  el.scrollHeight = 20;
  fitHeight(el, 72);
  assert.equal(el.style.height, '72px');
});

test('growth stops at the cap and the box scrolls from there', () => {
  const el = area(2000);
  fitHeight(el, 72);
  assert.equal(el.style.height, `${MAX_INPUT_HEIGHT}px`);
  assert.equal(el.style.overflowY, 'auto');
});
