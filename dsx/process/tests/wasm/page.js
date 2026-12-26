// SPDX-License-Identifier: Apache-2.0
// The page of the measurements. measure.mjs calls window.measure with the name of a step; what a
// step made stays alive in `kept` until the browser closes, so that its memory can be read from
// outside.

const kept = [];

function worker() {
  const made = new Worker("worker.js", { type: "module" });
  const waiting = [];
  made.onmessage = ({ data }) => waiting.shift()(data);
  made.onerror = (event) => waiting.shift()?.({ error: event.message });
  kept.push(made);
  return {
    made,
    async ask(step, options = {}) {
      const answer = await new Promise((done) => {
        waiting.push(done);
        made.postMessage({ step, options });
      });
      if (answer.error) throw new Error(answer.error);
      return answer;
    },
  };
}

const steps = {
  /** Compiles a module and runs it as a WASI program in a Worker, as a guest process would run. */
  wasi: (options) => worker().ask("wasi", options),

  /** Runs an arm64 program in unkernel, whose kernel and processes are one module. */
  async unkernel({ program, args, jit }) {
    const { createKernel } = await import("/unkernel/dist/web.mjs");
    const bytes = new Uint8Array(await (await fetch(program)).arrayBuffer());
    const vm = await createKernel({
      worker: true,
      jit,
      memoryMiB: 512,
      mounts: { "/mnt/measure": { program: bytes } },
    });
    kept.push(vm);
    const command = `cp /mnt/measure/program /tmp/program && chmod 755 /tmp/program && exec /tmp/program ${args.join(" ")}`;
    const { stdout, stderr, exitCode } = await vm.exec("sh", ["-c", command]);
    return { output: stdout, code: exitCode, errors: stderr };
  },

  compile: (options) => worker().ask("compile", options),
  chain: (options) => worker().ask("chain", options),
  probe: (options) => worker().ask("probe", options),

  /** How many memories can exist at once, one in each Worker as processes would have them. */
  async memories({ limit }) {
    const first = performance.now();
    for (let count = 0; count < limit; count++) {
      try {
        await worker().ask("hold", { mebibytes: 1 });
      } catch (error) {
        return { count, stopped: String(error.message), took: performance.now() - first };
      }
    }
    return { count: limit, stopped: "", took: performance.now() - first };
  },

  /** Workers that hold an instance and nothing else. */
  async workers({ count }) {
    for (let i = 0; i < count; i++) await worker().ask("hold", { mebibytes: 1, module: "/out/probe.wasm" });
    return { count };
  },

  /** Waking a Worker that sleeps, and being woken back. */
  async wake({ count, how }) {
    const words = new Int32Array(new SharedArrayBuffer(8));
    const [asks, answers] = [worker(), worker()];
    for (const each of [asks, answers]) await each.ask("hold", { mebibytes: 1 }); // both have started
    const answered = answers.ask("answer", { words, count, how });
    const { took } = await asks.ask("ask", { words, count, how });
    await answered;
    return { nanoseconds: (took * 1e6) / count };
  },

  /** A process whose memory grows, and what is left of it after it moved to a smaller one. */
  async fill(options) {
    window.process = worker();
    return window.process.ask("fill", options);
  },
  move: (options) => window.process.ask("move", options),
  /** The Worker sleeps in this way after the move; the memory is read from outside. */
  async sleep({ how }) {
    window.words = new Int32Array(new SharedArrayBuffer(8));
    if (how === "terminate") window.process.made.terminate();
    else window.process.made.postMessage({ step: "sleep", options: { how, words: window.words } });
    if (how === "terminate") kept.length = 0;
    return {};
  },
};

window.measure = async (step, options) => {
  try {
    return { value: await steps[step](options) };
  } catch (error) {
    return { error: `${error}\n${error.stack ?? ""}` };
  }
};
window.ready = true;
