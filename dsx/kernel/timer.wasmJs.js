// SPDX-License-Identifier: Apache-2.0
// The kernel's timer. The kernel's Worker sleeps or computes and never returns to the browser, so no
// timer of the browser's could tell it anything. This Worker sleeps until the time the kernel asked
// for, sets the interrupt in the kernel's word and wakes the kernel if it sleeps.
import { clock } from "./time.wasmJs.js";

const TIMER = 1n; // HOSTED_IRQ_TIMER

onmessage = ({ data: { memory, deadline, pending } }) => {
  const words = new BigInt64Array(memory.buffer);
  for (;;) {
    const until = Atomics.load(deadline, 0);
    const left = until === 0n ? Infinity : Number(until - clock()) / 1e6;
    // The kernel wakes this only for an earlier time: a later one, or none, is found here.
    if (left > 0) Atomics.wait(deadline, 0, until, left);
    else if (Atomics.compareExchange(deadline, 0, until, 0n) === until) {
      Atomics.or(words, pending, TIMER);
      Atomics.notify(words, pending);
    }
  }
};
