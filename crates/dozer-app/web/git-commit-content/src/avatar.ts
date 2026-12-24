/**
 * 本地按作者生成头像:只对邮箱(缺省用名字)做确定性哈希得到色相与首字母,
 * 不请求任何外部服务(不联网取 Gravatar,避免把作者邮箱发到外部)。
 */

export interface Avatar {
  key: string;
  initials: string;
  hue: number;
  background: string;
  foreground: string;
}

/** FNV-1a 32-bit 哈希,纯本地、结果稳定。 */
export function hashString(input: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

export function avatarFor(
  name: string | null | undefined,
  email: string | null | undefined,
): Avatar {
  const emailKey = (email ?? '').trim().toLowerCase();
  const nameKey = (name ?? '').trim().toLowerCase();
  const key = emailKey || nameKey || 'unknown';
  const hash = hashString(key);
  const hue = hash % 360;
  const displayName = (name ?? '').trim();
  const words = displayName.split(/\s+/).filter(Boolean);
  let initials = words
    .slice(0, 2)
    .map((word) => Array.from(word)[0] ?? '')
    .join('');
  if (!initials) {
    initials = Array.from(key).slice(0, 2).join('').toUpperCase();
  }
  return {
    key,
    initials: Array.from(initials).slice(0, 2).join(''),
    hue,
    background: `hsl(${hue} 45% 32%)`,
    foreground: '#FFE5B4',
  };
}
