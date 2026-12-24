export type RelativeUnit =
  | 'just_now'
  | 'minutes'
  | 'hours'
  | 'days'
  | 'months'
  | 'years';

export function relativeTimeParts(
  unixSeconds: number,
  nowSeconds: number,
): { unit: RelativeUnit; count: number } {
  const diff = Math.max(0, nowSeconds - unixSeconds);
  if (diff < 60) return { unit: 'just_now', count: 0 };
  const minutes = Math.floor(diff / 60);
  if (minutes < 60) return { unit: 'minutes', count: minutes };
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return { unit: 'hours', count: hours };
  const days = Math.floor(hours / 24);
  if (days < 30) return { unit: 'days', count: days };
  const months = Math.floor(days / 30);
  if (months < 12) return { unit: 'months', count: months };
  return { unit: 'years', count: Math.floor(days / 365) };
}
