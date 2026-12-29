import type { DiffBody } from './types.ts';
import type { DiffLine } from './types.ts';

export interface SplitSide {
  line: DiffLine;
  kind: 'context' | 'added' | 'removed';
}

export interface SplitRow {
  left: SplitSide | null;
  right: SplitSide | null;
  noNewline?: boolean;
  text?: string;
}

/**
 * 并排配对:连续被删行与新增行按行号配对成左右两侧,上下文行左右同时出现。
 * 与 GitLab/GitHub 并排 diff 的行为一致。
 */
export function pairHunkLines(lines: DiffLine[]): SplitRow[] {
  const rows: SplitRow[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (line.kind === 'context') {
      rows.push({
        left: { line, kind: 'context' },
        right: { line, kind: 'context' },
      });
      i++;
      continue;
    }
    if (line.kind === 'no_newline') {
      rows.push({ left: null, right: null, noNewline: true, text: line.text });
      i++;
      continue;
    }
    const removed: DiffLine[] = [];
    const added: DiffLine[] = [];
    while (
      i < lines.length &&
      (lines[i].kind === 'removed' || lines[i].kind === 'added')
    ) {
      if (lines[i].kind === 'removed') removed.push(lines[i]);
      else added.push(lines[i]);
      i++;
    }
    const count = Math.max(removed.length, added.length);
    for (let j = 0; j < count; j++) {
      rows.push({
        left: removed[j] ? { line: removed[j], kind: 'removed' } : null,
        right: added[j] ? { line: added[j], kind: 'added' } : null,
      });
    }
  }
  return rows;
}

/** 一份 diff 里新增与删除的行数。 */
export function countChanges(body: DiffBody): { additions: number; deletions: number } {
  let additions = 0;
  let deletions = 0;
  if (body.kind === 'hunks') {
    for (const hunk of body.hunks) {
      for (const line of hunk.lines) {
        if (line.kind === 'added') additions += 1;
        else if (line.kind === 'removed') deletions += 1;
      }
    }
  }
  return { additions, deletions };
}
