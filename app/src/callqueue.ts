/**
 * 串行执行队列：前一个调用结束（无论成败）后才发出下一个。
 *
 * 后端的发送在线程池里执行（对端不收数据时会一直等着，不能占住界面线程），
 * 线程池不保证先后；而终端击键一旦乱序就是错的命令。顺序因此由这里保证。
 */
export interface CallQueue {
  run<T>(call: () => Promise<T>): Promise<T>;
  /**
   * 换一条新队列：还没发出的调用一律拒绝，之后的调用不等旧的。
   * 用在连接边界 —— 否则新连接要排在旧连接卡住的发送后面，旧数据还会发进新连接。
   */
  reset(): void;
  /** 会话已关闭：此后的调用也全部拒绝 */
  close(): void;
}

/** `dropped`：拒绝被丢弃调用时的错误值（直接显示给用户） */
export function createCallQueue(dropped: () => unknown): CallQueue {
  let tail: Promise<unknown> = Promise.resolve();
  let gen = 0;
  let closed = false;
  const reset = () => {
    gen++;
    tail = Promise.resolve();
  };
  return {
    run(call) {
      const mine = gen;
      const p = tail.then(() => {
        if (closed || mine !== gen) throw dropped();
        return call();
      });
      tail = p.catch(() => {});
      return p;
    },
    reset,
    close() {
      closed = true;
      reset();
    },
  };
}
