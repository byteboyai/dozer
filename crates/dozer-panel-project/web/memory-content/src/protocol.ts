import type { Envelope } from './types.ts';

export const PROTOCOL_VERSION = 1;

/** 旧 revision、版本不符或解析失败的包一律忽略,保留当前状态。 */
export function applyEnvelope(prev: Envelope | null, json: string): Envelope | null {
  let next: Envelope;
  try {
    next = JSON.parse(json) as Envelope;
  } catch {
    return prev;
  }
  if (next?.protocol_version !== PROTOCOL_VERSION || !next.payload) return prev;
  if (prev && next.revision <= prev.revision) return prev;
  return next;
}
