// SPDX-License-Identifier: Apache-2.0
// The few WASI calls the measured programs make: arguments, a clock, output and an exit.

const ENOSYS = 52;
const EBADF = 8;

class Exit {
  constructor(code) {
    this.code = code;
  }
}

/** Runs a WASI program in this thread. Returns its output, its exit code and its instance. */
export async function runWasi(module, args) {
  let memory;
  let output = "";
  const decoder = new TextDecoder();
  const encoder = new TextEncoder();
  const view = () => new DataView(memory.buffer);
  const strings = args.map((arg) => encoder.encode(arg + "\0"));

  const calls = {
    args_sizes_get(count, size) {
      view().setUint32(count, strings.length, true);
      view().setUint32(size, strings.reduce((sum, s) => sum + s.length, 0), true);
      return 0;
    },
    args_get(pointers, bytes) {
      for (const [index, string] of strings.entries()) {
        view().setUint32(pointers + index * 4, bytes, true);
        new Uint8Array(memory.buffer).set(string, bytes);
        bytes += string.length;
      }
      return 0;
    },
    environ_sizes_get(count, size) {
      view().setUint32(count, 0, true);
      view().setUint32(size, 0, true);
      return 0;
    },
    environ_get: () => 0,
    clock_time_get(id, precision, time) {
      const now = id === 0 ? performance.timeOrigin + performance.now() : performance.now();
      view().setBigUint64(time, BigInt(Math.round(now * 1e6)), true);
      return 0;
    },
    clock_res_get(id, resolution) {
      view().setBigUint64(resolution, 5000n, true);
      return 0;
    },
    fd_write(fd, vectors, count, written) {
      let total = 0;
      for (let i = 0; i < count; i++) {
        const at = view().getUint32(vectors + i * 8, true);
        const size = view().getUint32(vectors + i * 8 + 4, true);
        output += decoder.decode(new Uint8Array(memory.buffer).slice(at, at + size));
        total += size;
      }
      view().setUint32(written, total, true);
      return 0;
    },
    fd_fdstat_get(fd, stat) {
      if (fd > 2) return EBADF;
      new Uint8Array(memory.buffer).fill(0, stat, stat + 24);
      view().setUint8(stat, 2); // a terminal, so that nothing seeks in it
      return 0;
    },
    fd_prestat_get: () => EBADF,
    fd_close: () => 0,
    random_get(at, size) {
      crypto.getRandomValues(new Uint8Array(memory.buffer, at, size));
      return 0;
    },
    proc_exit(code) {
      throw new Exit(code);
    },
  };

  const imports = {};
  for (const { module: from, name } of WebAssembly.Module.imports(module)) {
    imports[from] ??= {};
    imports[from][name] = calls[name] ?? (() => ENOSYS);
  }
  const instance = await WebAssembly.instantiate(module, imports);
  memory = instance.exports.memory;
  let code = 0;
  try {
    instance.exports._start();
  } catch (error) {
    if (!(error instanceof Exit)) throw new Error(`${error.stack}\n${output}`);
    code = error.code;
  }
  return { output, code, instance };
}
