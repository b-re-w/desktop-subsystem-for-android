// SPDX-License-Identifier: Apache-2.0
// Starts the kernel in a browser tab: a Worker that runs its module, one that wakes it when its
// timer goes off, and the memory they share. The page needs to be isolated from other sites
// (Cross-Origin-Opener-Policy: same-origin, Cross-Origin-Embedder-Policy: require-corp), without
// which a browser gives no memory to share.

const PAGE = 65536;

/**
 * Runs the kernel at the address `module` (vmlinux.wasm) with `memory` bytes of memory, which take
 * none of the computer's before the kernel touches them. `print` is given what the kernel and
 * its console say, in pieces as they come.
 *
 * Returns a promise of how it ended: { code } when the kernel halted itself, and it is rejected
 * when the kernel could not go on. Its memory stays until `stop`, which ends the kernel as closing
 * the tab would.
 */
export function startKernel({ module, memory: size, commandLine = "", firstFiles, print }) {
  if (!globalThis.crossOriginIsolated) throw new Error("the page is not isolated from other sites, so its Workers cannot share memory");
  if (!WebAssembly.Suspending) throw new Error("this browser cannot suspend WebAssembly (JavaScript Promise Integration)");
  const pages = Math.ceil(size / PAGE);
  const memory = new WebAssembly.Memory({ initial: pages, maximum: pages, shared: true });
  const kernel = new Worker(new URL("./worker.wasmJs.js", import.meta.url), { type: "module", name: "kernel" });
  const timer = new Worker(new URL("./timer.wasmJs.js", import.meta.url), { type: "module", name: "kernel timer" });
  const stop = () => {
    kernel.terminate();
    timer.terminate();
  };
  // When the timer goes off next, as the clock of time.wasmJs.js reads then, or 0.
  const deadline = new BigInt64Array(new SharedArrayBuffer(8));
  const ended = new Promise((done, failed) => {
    for (const each of [kernel, timer])
      each.onerror = (event) => failed(new Error(`${event.message ?? "a Worker of the kernel did not start"} (${event.filename}:${event.lineno})`));
    kernel.onmessage = ({ data }) => {
      if (data.text !== undefined) print(data.text);
      else if (data.pending !== undefined) timer.postMessage({ memory, deadline, pending: data.pending });
      else if (data.error !== undefined) failed(new Error(data.error));
      else done({ code: data.code });
    };
  });
  kernel.postMessage({ module: String(new URL(module, location.href)), memory, deadline, commandLine, firstFiles });
  return { ended, stop };
}
