// SPDX-License-Identifier: Apache-2.0
// The host of the kernel in a browser: what the kernel's table of host calls (host_table.calls) gives
// it there, and its tasks.
//
// Each task of the kernel has a WebAssembly stack of its own, which only the browser can switch
// (JavaScript Promise Integration). The kernel decides which task runs, and asks for it by
// `task_switch`.
import { clock } from "./time.wasmJs.js";

const ENOENT = 2n;
const COMMAND_LINE_SIZE = 4096;
/** What the kernel's halt throws, to leave its code for good. */
class Halted {
  constructor(code) {
    this.code = code;
  }
}

/**
 * Runs the kernel until it halts, and returns its code. `deadline` is shared with the timer's Worker
 * (timer.wasmJs.js), and `say` takes what is for the page: { text }, and once { pending }, the place
 * of the kernel's word of waiting interrupts, counted in words of 64 bits.
 */
export async function runKernel({ module: url, memory, deadline, commandLine, firstFiles, say }) {
  const module = await WebAssembly.compileStreaming(fetch(url));
  const bytes = new Uint8Array(memory.buffer);
  const view = new DataView(memory.buffer);
  const words = new BigInt64Array(memory.buffer);
  // The kernel's text may hold parts of a character at its ends, and may be any bytes.
  const decoder = new TextDecoder();
  const print = (at, length) => {
    // A copy, since the decoder takes no memory that is shared.
    say({ text: decoder.decode(bytes.slice(Number(at), Number(at + length)), { stream: true }) });
  };

  let ended, failed;
  const end = new Promise((done, reject) => ([ended, failed] = [done, reject]));
  const leave = (reason) => (reason instanceof Halted ? ended(reason.code) : failed(reason));

  // The tasks that are suspended, by where their stacks stand, each with what lets it go on.
  const suspended = new Map();
  const task_switch = (from, to, left, dead) => {
    const waits = new Promise((goOn) => {
      if (!dead) suspended.set(from, goOn);
    });
    const goOn = suspended.get(to);
    if (goOn) {
      suspended.delete(to);
      goOn(left);
    } else {
      // A task that never ran begins on a stack of its own, once this one has left the kernel.
      queueMicrotask(() => begin(to, left).catch(leave));
    }
    return waits;
  };

  const given = {
    task_switch: new WebAssembly.Suspending(task_switch),
    print,
    halt(code) {
      throw new Halted(code);
    },
    print_stack() {
      const { stackTraceLimit } = Error;
      Error.stackTraceLimit = 64;
      say({ text: `${new Error().stack.split("\n").slice(2).join("\n")}\n` });
      Error.stackTraceLimit = stackTraceLimit;
    },

    clock,
    wall_clock: () => BigInt(Date.now()) * 1_000_000n,
    timer(nanoseconds) {
      const before = Atomics.load(deadline, 0);
      const next = nanoseconds === 0n ? 0n : clock() + nanoseconds;
      Atomics.store(deadline, 0, next);
      // The timer's Worker is woken only to sleep shorter. It sees a later time when it wakes.
      if (next !== 0n && (before === 0n || next < before)) Atomics.notify(deadline, 0);
    },
    random(at, count) {
      // The browser gives 64 KiB at most at a time, and none into memory that is shared.
      for (let left = Number(count) * 8, to = Number(at); left > 0; ) {
        const some = crypto.getRandomValues(new Uint8Array(Math.min(left, 65536)));
        bytes.set(some, to);
        [left, to] = [left - some.length, to + some.length];
      }
      return 1n;
    },

    // All of the kernel's memory is ready from the start, and none can go back to the browser.
    memory_commit: () => 1n,
    memory_free: () => 0n,
    memory_empty: () => 0n,
    /** The page of zeros that a guest process may be shown: it is the kernel's own here. */
    page_of_zeros() {},
    /** The guest's programs are not this processor's: nothing is known of the ARM64 they run on. */
    processor_ids(at) {
      bytes.fill(0, Number(at), Number(at) + 64 * 8);
      return 64n;
    },
    guest_vector_length: () => 0n,
    /** One processor is one group. */
    processor_group: () => 0,
    /** The browser does not say what a Worker is at. */
    processor_doing: () => 0n,

    interrupt_send(processor, interrupts) {
      const word = Number(exports.hosted_pending()) / 8 + Number(processor);
      Atomics.or(words, word, interrupts);
      Atomics.notify(words, word);
    },

    /** Nothing here runs a guest's program yet, so there is room for none: the kernel says it cannot start it. */
    space_open: () => 0n,

    // What there is none of yet: each answers so, as the table has it.
    input: () => 0n,
    folder_find: () => -ENOENT,
    link_name: () => 0n,
    link_open: () => -ENOENT,
    link_news: () => 0n,
    link_presence: () => 0n,
    link_presence_news: () => 0n,
    link_shares_gone: () => 0n,
    networks: () => 0n,
    /** No socket of the guest's has one of the host's here, so none lacks another for a new address. */
    sockets_wanted: () => 0n,
    memory_figures: () => 0n,
    device_find: () => 0n,
    device_others: () => 0n,
    guests_woken: () => 0n,
  };
  // A call of the table that has no answer here says so when the kernel makes it.
  const host = {};
  for (const { module: from, name, kind } of WebAssembly.Module.imports(module)) {
    if (from !== "host" || kind !== "function") continue;
    host[name] =
      given[name] ??
      (() => {
        throw new Error(`the kernel called ${name}, which the browser's host does not have`);
      });
  }

  const { exports } = await WebAssembly.instantiate(module, { host, env: { memory } });
  const begin = WebAssembly.promising(exports.hosted_task_begin);

  // struct hosted_boot (linux/arch/hosted/include/asm/host_wasm.h).
  const boot = Number(exports.hosted_boot());
  const text = new TextEncoder().encode(commandLine);
  if (text.length >= COMMAND_LINE_SIZE) throw new Error(`the kernel's command line is longer than ${COMMAND_LINE_SIZE - 1} bytes`);
  view.setBigUint64(boot, BigInt(bytes.length), true);
  if (firstFiles) {
    // At the end of memory, where the kernel puts nothing before it has unpacked them.
    const at = Math.floor((bytes.length - firstFiles.byteLength) / 4096) * 4096;
    bytes.set(new Uint8Array(firstFiles), at);
    view.setBigUint64(boot + 8, BigInt(at), true);
    view.setBigUint64(boot + 16, BigInt(firstFiles.byteLength), true);
  }
  bytes.set(text, boot + 24);
  bytes[boot + 24 + text.length] = 0;

  say({ pending: Number(exports.hosted_pending()) / 8 });
  WebAssembly.promising(exports.hosted_start)().catch(leave);
  return end;
}
