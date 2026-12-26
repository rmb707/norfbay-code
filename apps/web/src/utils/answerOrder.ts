/** A change that has not been saved by then no longer holds back updates. */
const SAVE_MS = 10_000;

/**
 * Tells which answers are still worth showing. They can overtake each other, and one worked out
 * before a change would undo that change on screen. Whoever makes a change asks again after it.
 */
export class AnswerOrder {
  private clock = 0;
  private saving = 0;
  private changedAt = 0;
  private newest = new Map<string, number>();

  /** Call when asking, and pass the result to `accept` with the answer. */
  ask(): number {
    return ++this.clock;
  }

  /** False for an answer that something newer has overtaken. */
  accept(key: string, asked: number): boolean {
    if (this.saving > 0 || asked < this.changedAt || asked < (this.newest.get(key) ?? 0)) return false;
    this.newest.set(key, asked);
    return true;
  }

  /** Whatever was asked about `key` until now is out of date. */
  outdate(key: string) {
    this.newest.set(key, ++this.clock);
  }

  /** Holds back every answer until the returned function is called. */
  startChange(): () => void {
    this.saving++;
    const end = () => {
      if (timer === undefined) return;
      window.clearTimeout(timer);
      timer = undefined;
      this.saving--;
      this.changedAt = ++this.clock;
    };
    let timer: number | undefined = window.setTimeout(end, SAVE_MS);
    return end;
  }
}
