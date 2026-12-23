// 脏标记的基准:磁盘上确认过的正文。保存请求发出后要等 Rust 回执才换基准——
// 写盘可能失败或被拒,提前换基准会把没落盘的内容判成"干净"。

export class Baseline {
  private saved = '';
  private pending: string | null = null;

  /** 正文刚与磁盘对齐(打开 / 重读)。 */
  reset(text: string): void {
    this.saved = text;
    this.pending = null;
  }

  saveRequested(text: string): void {
    this.pending = text;
  }

  saveFinished(ok: boolean): void {
    if (ok && this.pending !== null) this.saved = this.pending;
    this.pending = null;
  }

  /** 保存在途时一律按脏算:还不知道磁盘上最终是哪一版。 */
  isDirty(current: string): boolean {
    return this.pending !== null || current !== this.saved;
  }
}
