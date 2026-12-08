/**
 * Runs tasks one at a time per key, in the order they were added. Tasks
 * for different keys run in parallel. The rail client keys by signer
 * address, so one account's transactions never race for the same nonce.
 * A failed task does not stop the ones queued after it.
 */
export class SignerQueue {
  private readonly tails = new Map<string, Promise<unknown>>();

  run<T>(key: string, task: () => Promise<T>): Promise<T> {
    const prev = this.tails.get(key) ?? Promise.resolve();
    const result = prev.then(task, task);
    const tail = result.then(
      () => undefined,
      () => undefined,
    );
    this.tails.set(key, tail);
    void tail.then(() => {
      if (this.tails.get(key) === tail) this.tails.delete(key);
    });
    return result;
  }

  /** Number of keys with queued or running tasks. */
  get size(): number {
    return this.tails.size;
  }
}
