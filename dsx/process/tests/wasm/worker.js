// SPDX-License-Identifier: Apache-2.0
// One Worker of the measurements: the place a guest process has in the browser.
import { runWasi } from "./wasi.js";

let kept;
const PAGE = 65536;

async function bytesOf(url) {
  const answer = await fetch(url);
  if (!answer.ok) throw new Error(`${url}: ${answer.status}`);
  return answer.arrayBuffer();
}

async function compiled(url) {
  const bytes = await bytesOf(url);
  const start = performance.now();
  const module = await WebAssembly.compile(bytes);
  return { module, compile: performance.now() - start, size: bytes.byteLength };
}

/** Sleeps while the word is `old`. waitAsync goes back to the browser meanwhile, and gives a promise. */
function asleep(how, words, at, old) {
  if (how === "waitAsync") return Atomics.waitAsync(words, at, old).value;
  Atomics.wait(words, at, old);
}

const steps = {
  async wasi({ url, args }) {
    const { module, compile, size } = await compiled(url);
    const { output, code, instance } = await runWasi(module, args);
    kept = instance;
    return { output, code, compile, size, memory: instance.exports.memory.buffer.byteLength };
  },

  async compile({ url }) {
    const { module, compile, size } = await compiled(url);
    kept = module;
    return { compile, size };
  },

  async chain({ count }) {
    const { module } = await compiled("/out/chain.wasm");
    const { exports } = await WebAssembly.instantiate(module, {});
    const result = {};
    const sums = new Set();
    for (const name of ["nested", "nested_pointer", "chained"]) {
      let best = Infinity;
      for (let round = 0; round < 5; round++) {
        // Each form starts from the same registers.
        const fresh = (await WebAssembly.instantiate(module, {})).exports;
        fresh[name](count >> 4);
        const start = performance.now();
        sums.add(`${round}:${fresh[name](count)}`);
        best = Math.min(best, performance.now() - start);
      }
      result[name] = (best * 1e6) / count;
    }
    if (sums.size !== 5) throw new Error("the forms of the call do not give the same result");
    kept = exports;
    return result;
  },

  async probe({ count }) {
    const { module } = await compiled("/out/probe.wasm");
    const none = { suspend() {}, load: () => 0 };
    const other = (await WebAssembly.instantiate(module, { host: none })).exports;
    const result = {};
    const time = async (run, times) => {
      let best = Infinity;
      for (let round = 0; round < 5; round++) {
        const start = performance.now();
        await run(times);
        best = Math.min(best, performance.now() - start);
      }
      return (best * 1e6) / times;
    };
    const direct = (await WebAssembly.instantiate(module, { host: { suspend() {}, load: other.own_load } })).exports;
    result.load = await time(direct.load_direct, count);
    result.load_in_other_instance = await time(direct.load_other, count);
    if (WebAssembly.Suspending) {
      const suspending = (
        await WebAssembly.instantiate(module, {
          host: { suspend: new WebAssembly.Suspending(() => Promise.resolve()), load: () => 0 },
        })
      ).exports;
      result.suspend_and_resume = await time(WebAssembly.promising(suspending.suspend_often), count >> 6);
    }
    return result;
  },

  async hold({ mebibytes, module: url }) {
    kept = { memory: new WebAssembly.Memory({ initial: (mebibytes << 20) / PAGE, maximum: 65536 }) };
    if (url) {
      const { module } = await compiled(url);
      kept.instance = await WebAssembly.instantiate(module, { host: { suspend() {}, load: () => 0 } });
    }
    return {};
  },

  async answer({ words, count, how }) {
    for (let i = 0; i < count; i++) {
      const turn = asleep(how, words, 0, i);
      if (turn) await turn;
      Atomics.store(words, 1, i + 1);
      Atomics.notify(words, 1);
    }
    return {};
  },

  async ask({ words, count, how }) {
    const start = performance.now();
    for (let i = 0; i < count; i++) {
      Atomics.store(words, 0, i + 1);
      Atomics.notify(words, 0);
      const turn = asleep(how, words, 1, i);
      if (turn) await turn;
    }
    return { took: performance.now() - start };
  },

  fill({ mebibytes, shared }) {
    const pages = (mebibytes << 20) / PAGE;
    const memory = new WebAssembly.Memory({ initial: pages, maximum: 65536, shared });
    // Every page of 4 KiB holds something, as an app's memory in use does.
    const words = new Uint32Array(memory.buffer);
    for (let i = 0; i < words.length; i += 1024) words[i] = i + 1;
    kept = { memory, shared };
    return {};
  },

  /** Keeps every so many pages of the old memory in a new one as small as they need. */
  move({ keep }) {
    const start = performance.now();
    const from = new Uint8Array(kept.memory.buffer);
    const total = from.length / 4096;
    const used = Math.floor(total / keep);
    const memory = new WebAssembly.Memory({
      initial: Math.ceil((used * 4096) / PAGE),
      maximum: 65536,
      shared: kept.shared,
    });
    const to = new Uint8Array(memory.buffer);
    for (let i = 0; i < used; i++) to.set(from.subarray(i * keep * 4096, (i * keep + 1) * 4096), i * 4096);
    kept = { memory, shared: kept.shared };
    return { took: performance.now() - start, bytes: used * 4096 };
  },
};

async function sleep({ how, words }) {
  await asleep(how, words, 0, 0);
}

onmessage = async ({ data: { step, options } }) => {
  if (step === "sleep") return sleep(options);
  try {
    postMessage(await steps[step](options));
  } catch (error) {
    postMessage({ error: String(error.stack ?? error) });
  }
};
