export interface Attribution {
  kind: 'created' | 'edited';
  actor: string;
}

function isAgent(actor: string | null): actor is string {
  return actor !== null && actor !== 'user';
}

/** 人是创建者且最后修改者也是人(或未知)时不显示;agent 修改优先于创建者。 */
export function attribution(
  created: string | null,
  updated: string | null,
): Attribution | null {
  if (isAgent(created) && (updated === null || created === updated)) {
    return { kind: 'created', actor: created };
  }
  if (isAgent(updated)) {
    return { kind: 'edited', actor: updated };
  }
  if (isAgent(created)) {
    return { kind: 'created', actor: created };
  }
  return null;
}
