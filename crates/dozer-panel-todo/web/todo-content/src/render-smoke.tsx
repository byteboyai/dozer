import test from 'node:test';
import assert from 'node:assert/strict';
import { render } from 'preact-render-to-string';
import { App } from './components/App.tsx';
import { Board } from './components/Board.tsx';
import {
  emptyFixture,
  threeSegmentsFixture,
  allDoneFixture,
  longTextFixture,
  englishFixture,
} from './fixtures.ts';
import type { ViewPayload } from './types.ts';
import { setLocale } from './i18n.ts';

const html = (p: ViewPayload) => render(<App payload={p} />);

test('empty list shows the no-match hint, toolbar and add box', () => {
  setLocale('en');
  const out = html(emptyFixture);
  assert.match(out, /No matching tasks/);
  assert.match(out, /Search tasks\.\.\./);
  assert.match(out, /Add a new task/);
});

test('three segments show dividers, numbers and status labels', () => {
  setLocale('en');
  const out = html(threeSegmentsFixture);
  assert.match(out, /#001/);
  assert.match(out, /#004/);
  assert.match(out, /Suggested/);
  assert.match(out, /Done/);
  assert.match(out, /In progress/);
  assert.match(out, /修复登录页闪烁/);
});

test('uncategorized cards show the placeholder, categorized show their name', () => {
  setLocale('en');
  const out = html(threeSegmentsFixture);
  assert.match(out, /Uncategorized/);
  assert.match(out, /后端/);
});

test('every card, finished or not, has a details button and an icon-only send button with a tooltip', () => {
  setLocale('en');
  for (const fixture of [threeSegmentsFixture, allDoneFixture]) {
    const out = html(fixture);
    assert.match(out, /class="detail-btn"/);
    assert.match(out, /class="send-btn" title="Send to Agent"/);
    assert.doesNotMatch(out, /<\/svg><\/button>[^<]*Send to Agent/); // 只有图标,无可见文字
  }
});

test('done cards show completion date and strikethrough class', () => {
  setLocale('en');
  const out = html(allDoneFixture);
  assert.match(out, /10-01/);
  assert.match(out, /is-done/);
});

test('plan dates in the current year show month-day, other years show the full date', () => {
  setLocale('en');
  const fixture: ViewPayload = {
    ...threeSegmentsFixture,
    items: [
      ...threeSegmentsFixture.items,
      {
        ...threeSegmentsFixture.items[0]!,
        id: 99,
        plan_date: '2027-01-05',
      },
    ],
  };
  const out = html(fixture);
  assert.match(out, />10-05</);
  assert.match(out, />2027-01-05</);
});

test('long and english text render', () => {
  setLocale('en');
  assert.match(html(longTextFixture), /非常非常长/);
  assert.match(html(englishFixture), /Fix the flaky login test/);
});

test('no popover is rendered initially', () => {
  setLocale('en');
  assert.doesNotMatch(html(threeSegmentsFixture), /class="popover/);
});

// 审阅 Important 5:输入框带与 Rust 一致的长度上限,超限根本输入不进去。
test('add box limits input length to the shared maximum', () => {
  setLocale('en');
  assert.match(html(emptyFixture), /maxlength="10000"/);
});

test('list toolbar shows the plan date range selector; board hides it', () => {
  setLocale('en');
  assert.match(html(emptyFixture), /class="date-range-btn/);
  const board = html({ ...emptyFixture, view: 'board' });
  assert.doesNotMatch(board, /class="date-range-btn/);
});

test('add box options put the actions on the right: spacer, category, date, submit', () => {
  setLocale('en');
  const out = html(emptyFixture);
  const options = out.slice(out.indexOf('class="add-options"'));
  const order = ['class="spacer"', 'class="chip add-category"', 'class="date-badge"', 'class="add-submit"'];
  let last = -1;
  for (const token of order) {
    const at = options.indexOf(token);
    assert.ok(at > last, `${token} should come after previous action`);
    last = at;
  }
});

// spec §4.3:切换语言后重渲染即换文案(用户任务正文保持原文)。
test('chrome switches to zh-CN while user text stays verbatim', () => {
  setLocale('zh-CN');
  const out = html(threeSegmentsFixture);
  assert.match(out, /建议/);
  assert.match(out, /已完成/);
  assert.match(out, /未分类/);
  assert.match(out, /详情/);
  assert.match(out, /发送给 Agent/);
  assert.match(out, /修复登录页闪烁/); // 用户任务正文不变
  setLocale('en');
});

test('board renders five columns with blocked folded into in_progress', () => {
  setLocale('en');
  const out = render(
    <Board items={threeSegmentsFixture.items} dragId={null} overState={null} renderCard={(it) => <i>{it.id}</i>} />,
  );
  assert.equal((out.match(/data-state="/g) ?? []).length, 5);
  for (const s of ['pending', 'in_progress', 'suspended', 'review', 'done']) assert.match(out, new RegExp(`data-state="${s}"`));
  assert.doesNotMatch(out, /data-state="blocked"/);
});

test('board highlights the hovered column while dragging', () => {
  setLocale('en');
  const out = render(<Board items={[]} dragId={1} overState="review" renderCard={() => null} />);
  assert.match(out, /is-over/);
});

test('list cards treat blocked as in-progress; the status menu has no blocked option', () => {
  setLocale('en');
  const fixture: ViewPayload = {
    ...threeSegmentsFixture,
    items: [
      ...threeSegmentsFixture.items,
      {
        ...threeSegmentsFixture.items[0]!,
        id: 51,
        state: 'blocked',
        text: '卡住了',
      },
    ],
  };
  const out = html(fixture);
  assert.match(out, /卡住了/);
  assert.doesNotMatch(out, />Blocked</);
  assert.match(out, />In progress</);
});

test('blocked cards are marked with is-blocked in all views and have no blocked text label', () => {
  setLocale('en');
  const items = [
    ...threeSegmentsFixture.items,
    {
      ...threeSegmentsFixture.items[0]!,
      id: 50,
      state: 'blocked' as const,
      text: '卡住了',
    },
  ];
  for (const view of ['list', 'board'] as const) {
    const out = html({ ...threeSegmentsFixture, view, items });
    assert.match(out, /class="todo-card[^"]* is-blocked/);
    assert.doesNotMatch(out, /class="blocked-badge"/);
  }
});

test('date buttons use a calendar icon, with a check once a date is set', () => {
  const out = html(threeSegmentsFixture);
  assert.doesNotMatch(out, /▦/);
  assert.match(out, /class="calendar-icon"/);
  assert.match(out, /class="calendar-icon has-date"/);
});

