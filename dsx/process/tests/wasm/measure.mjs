// SPDX-License-Identifier: Apache-2.0
// Measures, in headless browsers, the ways of running an arm64 program and what the browser's
// own steps cost. It prints a table and writes every number to a file.
//
//   node measure.mjs --out <built files> --unkernel <package folder> --results <file.json>
//                    [--browsers chrome,firefox] [--rounds 5]
//
// The files the build leaves in --out: work.x64 and work.arm64 (native), work.wasm (from
// source), work.translated.wasm, work.direct.wasm, work.checked.wasm and work.checked-direct.wasm
// (translated from work.arm64), the same for coremark, wake.x64, chain.wasm, probe.wasm, and
// native.arm64.txt, the output of work.arm64 on an arm64 machine. A file that could not be built is
// named with the reason in missing.*.txt: its way is shown as missing, the others are measured,
// and the program fails in the end.
import { execFileSync } from "node:child_process";
import { appendFileSync, existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { cpus } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { open, serve } from "./browser.mjs";

const option = (name, otherwise) => {
  const at = process.argv.indexOf(`--${name}`);
  return at < 0 ? otherwise : process.argv[at + 1];
};
const out = option("out");
const unkernel = option("unkernel");
const rounds = option("rounds", "5");
const browsers = option("browsers", "chrome,firefox").split(",");
const COREMARK = ["0x0", "0x0", "0x66", "0", "7", "1", "2000"];
const MIB = 1 << 20;

const server = await serve({
  "/out/": out,
  "/unkernel/": unkernel,
  "/": path.dirname(fileURLToPath(import.meta.url)),
});

const results = { machine: cpus()[0].model, native: {}, browsers: {} };
const failures = [];

/** The rounds of the program's output: the first and the best time of each kind of work. */
function read(output) {
  const found = {};
  for (const [, kind, took, sum] of output.matchAll(/^work (\w+) (\d+) ([0-9a-f]{8})$/gm)) {
    const each = (found[kind] ??= { first: Number(took), best: Infinity, sums: new Set() });
    each.best = Math.min(each.best, Number(took));
    each.sums.add(sum);
  }
  const result = {};
  for (const [kind, { first, best, sums }] of Object.entries(found)) result[kind] = { first, best, sum: [...sums].join() };
  const score = output.match(/^Iterations\/Sec\s*:\s*([\d.]+)/m);
  if (score) result.coremark = { score: Number(score[1]), valid: /Correct operation validated/.test(output) };
  return result;
}

const sums = {};
function check(where, found, expected) {
  for (const kind of expected) {
    if (!found[kind]) failures.push(`${where}: no result for ${kind}`);
    else if (kind === "coremark") {
      if (!found.coremark.valid) failures.push(`${where}: coremark did not validate its result`);
    } else if ((sums[kind] ??= found[kind].sum) !== found[kind].sum)
      failures.push(`${where}: ${kind} gave ${found[kind].sum}, expected ${sums[kind]}`);
  }
}
const KINDS = ["compute", "memory", "calls"];

const reasons = {};
for (const file of readdirSync(out).filter((each) => /^missing\..*\.txt$/.test(each)))
  for (const line of readFileSync(path.join(out, file), "utf8").split("\n").filter(Boolean)) {
    const [program, ...why] = line.split("\t");
    reasons[program] = why.join(" ") || "its build failed";
  }
/** Why `where` cannot run, when a file it needs is not there: recorded, and undefined otherwise. */
function missing(where, folder, ...files) {
  const absent = files.filter((file) => !existsSync(path.join(folder, file)));
  if (!absent.length) return undefined;
  const why = absent.map((file) => `${file} is missing: ${reasons[file] ?? "it was not handed over"}`).join("; ");
  failures.push(`${where}: ${why}`);
  return why;
}

const run = (program, args) => execFileSync(program, args, { encoding: "utf8", maxBuffer: 1 << 24 });
if (!missing("native x86-64", out, "work.x64", "coremark.x64")) {
  results.native.x64 = { ...read(run(path.join(out, "work.x64"), [rounds])), ...read(run(path.join(out, "coremark.x64"), COREMARK)) };
  check("native x86-64", results.native.x64, [...KINDS, "coremark"]);
}
if (!missing("native arm64", out, "native.arm64.txt")) {
  results.native.arm64 = read(readFileSync(path.join(out, "native.arm64.txt"), "utf8"));
  check("native arm64", results.native.arm64, [...KINDS, "coremark"]);
}

if (!missing("waking a thread", out, "wake.x64")) results.native.wake = Number(run(path.join(out, "wake.x64"), ["100000"]));

const page = `${server.url}/page.html`;
/** Opens a browser, runs `use` with it, and closes it. A failure is recorded and passed over. */
async function within(name, what, use, flags) {
  let browser;
  try {
    browser = await open(name, flags);
    results.browsers[name].version = browser.version;
    await browser.go(page);
    await browser.script("const done = arguments[arguments.length - 1]; const look = () => (window.ready ? done() : setTimeout(look, 50)); look();");
    const step = async (step, options = {}) => {
      const { value, error } = await browser.script("window.measure(arguments[0], arguments[1]).then(arguments[2]);", step, options);
      if (error) throw new Error(error);
      return value;
    };
    return await use(step, browser);
  } catch (error) {
    failures.push(`${name}, ${what}: ${error.message}`);
    console.error(`${name}, ${what}: ${error.message}`);
    return undefined;
  } finally {
    await browser?.close();
  }
}

const grown = (before, after) => ({ own: after.own - before.own, shared: after.shared - before.shared });
const pause = (time) => new Promise((done) => setTimeout(done, time));

/**
 * The browser's memory once it stands still. A browser goes on starting and tidying up after its page
 * is there, and tells nobody when it is done, so this looks until three readings in a row agree.
 */
async function settled(browser) {
  const readings = [];
  for (const start = performance.now(); performance.now() - start < 60_000; await pause(1000)) {
    readings.push(browser.memory());
    const last = readings.slice(-3).map(({ own }) => own);
    if (last.length === 3 && Math.max(...last) - Math.min(...last) < MIB) return { ...readings.at(-1), still: true };
  }
  return { ...readings.at(-1), still: false };
}

const REPEATS = 3;
/**
 * What a program adds to the browser's memory: the middle of several browsers, and how far apart
 * they are. It is no figure when they are further apart than a fifth of it, or never stood still.
 */
async function memoryOf(name, way, start) {
  const found = [];
  for (let i = 0; i < REPEATS; i++) {
    const each = await within(name, `${way}, memory`, async (step, browser) => {
      const before = await settled(browser);
      const linear = await start(step);
      const after = await settled(browser);
      return { ...grown(before, after), linear, still: before.still && after.still };
    });
    if (each) found.push(each);
  }
  if (!found.length) return undefined;
  found.sort((a, b) => a.own - b.own);
  const middle = found[Math.floor(found.length / 2)];
  const spread = found.at(-1).own - found[0].own;
  const usable = found.length === REPEATS && found.every(({ still }) => still) && spread < Math.max(middle.own / 5, 2 * MIB);
  return { own: middle.own, shared: middle.shared, linear: middle.linear, spread, usable };
}

const WAYS = {
  "from source": { module: (name) => `${name}.wasm` },
  "interpreted (unkernel, no JIT)": { jit: false },
  "translated ahead (elfconv)": { module: (name) => `${name}.translated.wasm` },
  "translated ahead, calls found at once": { module: (name) => `${name}.direct.wasm` },
  "translated ahead, page table checked": { module: (name) => `${name}.checked.wasm` },
  "translated ahead, page table checked, calls found at once": { module: (name) => `${name}.checked-direct.wasm` },
  "translated while it runs (unkernel, JIT)": { jit: true },
};

for (const name of browsers) {
  const found = (results.browsers[name] = { ways: {}, steps: {} });
  // The same without a program: what the browser itself gains in that time.
  found.steps.nothing = await memoryOf(name, "no program", async () => undefined);
  for (const [way, { module, jit }] of Object.entries(WAYS)) {
    const at = (found.ways[way] = {});
    if (!module) {
      at.missing = missing(`${name}, ${way}`, unkernel, "dist/unkernel.wasm");
      if (at.missing) continue;
    }
    for (const [program, args] of [["work", [rounds]], ["coremark", COREMARK]]) {
      const absent = missing(`${name}, ${way}, ${program}`, out, module ? module(program) : `${program}.arm64`);
      if (absent) {
        at.missing = [at.missing, absent].filter(Boolean).join("; ");
        continue;
      }
      await within(name, `${way}, ${program}`, async (step) => {
        const answer = module
          ? await step("wasi", { url: `/out/${module(program)}`, args: [program, ...args] })
          : await step("unkernel", { program: `/out/${program}.arm64`, args, jit });
        if (answer.code !== 0) throw new Error(`ended with ${answer.code}: ${answer.output}${answer.errors ?? ""}`);
        const numbers = read(answer.output);
        check(`${name}, ${way}`, numbers, program === "work" ? KINDS : ["coremark"]);
        Object.assign(at, numbers);
        if (program === "work") at.process = { compile: answer.compile, size: answer.size };
      });
      console.log(name, way, program, JSON.stringify(at));
    }
    if (module ? !existsSync(path.join(out, module("work"))) : at.missing) continue;
    const memory = await memoryOf(name, way, async (step) => {
      const answer = module
        ? await step("wasi", { url: `/out/${module("work")}`, args: ["work", "1"] })
        : await step("unkernel", { program: "/out/work.arm64", args: ["1"], jit });
      if (answer.code !== 0) throw new Error(`ended with ${answer.code}: ${answer.output}${answer.errors ?? ""}`);
      return answer.memory;
    });
    at.process = { ...at.process, ...memory };
    console.log(name, way, "memory", JSON.stringify(memory));
    // The whole module compiled at once: by the browser's fast compiler, and by its best one.
    const url = module ? `/out/${module("work")}` : "/unkernel/dist/unkernel.wasm";
    const size = module ? statSync(path.join(out, module("work"))).size : statSync(path.join(unkernel, "dist/unkernel.wasm")).size;
    at.process = { ...at.process, size };
    if (jit === true) continue; // the same module as without the JIT
    at.compile = {};
    for (const [tier, flags] of Object.entries({
      "as it comes": "",
      ...(name === "chrome" && { "all, fast": "--no-wasm-lazy-compilation", "all, optimised": "--no-wasm-lazy-compilation --no-liftoff" }),
    })) {
      const answer = await within(name, `${way}, compile ${tier}`, (step) => step("compile", { url }), flags);
      if (answer) at.compile[tier] = answer.compile;
    }
  }

  // The browser's own steps, each in a browser of its own.
  const steps = found.steps;
  if (!missing(`${name}, calls and returns`, out, "chain.wasm"))
    steps.call = await within(name, "calls and returns", (step) => step("chain", { count: 50_000_000 }));
  if (!missing(`${name}, calls between instances and suspending`, out, "probe.wasm"))
    steps.probe = await within(name, "calls between instances and suspending", (step) => step("probe", { count: 50_000_000 }));
  // There and back: two Workers that sleep in turn, each woken by the other.
  steps.wake = {};
  for (const how of ["wait", "waitAsync"])
    steps.wake[how] = await within(name, `waking a Worker (${how})`, (step) => step("wake", { count: 100_000, how }));
  steps.memories = await within(name, "how many memories fit", (step) => step("memories", { limit: 400 }));
  steps.worker = await within(name, "an empty Worker", async (step, browser) => {
    await step("workers", { count: 1 });
    await pause(1000);
    const before = browser.memory();
    await step("workers", { count: 20 });
    await pause(1000);
    const { own, shared } = grown(before, browser.memory());
    return { own: own / 20, shared: shared / 20 };
  });

  // A process of 256 MiB moves the quarter it uses to a new memory. When does the rest return?
  steps.returned = {};
  for (const shared of [false, true])
    for (const how of ["wait", "waitAsync", "terminate"]) {
      const label = `${shared ? "shared" : "own"}, ${how}`;
      steps.returned[label] = await within(name, `memory returned (${label})`, async (step, browser) => {
        const empty = browser.memory().own;
        await step("fill", { mebibytes: 256, shared });
        const full = browser.memory().own - empty;
        const moved = await step("move", { keep: 4 });
        const both = browser.memory().own - empty;
        await step("sleep", { how });
        const expected = how === "terminate" ? 32 * MIB : 128 * MIB;
        const start = performance.now();
        let after;
        // Only this test looks again and again: the browser tells nobody when it lets go.
        do {
          await pause(250);
          after = browser.memory().own - empty;
        } while (after > expected && performance.now() - start < 60_000);
        const seconds = after > expected ? null : (performance.now() - start) / 1000;
        return { full, both, after, seconds, move: moved.took, moved: moved.bytes };
      });
      console.log(name, label, JSON.stringify(steps.returned[label]));
    }
}
server.close();

results.failures = failures;
writeFileSync(option("results"), JSON.stringify(results, null, 2) + "\n");

const mib = (bytes) => (bytes === undefined ? "-" : (bytes / MIB).toFixed(1));
const ms = (time) => (time === undefined ? "-" : time.toFixed(time < 10 ? 1 : 0));
const lines = ["## WebAssembly measurements", "", `Machine: ${results.machine}`, "", `Waking a thread and being woken back, natively: ${results.native.wake ?? "-"} ns`, ""];
const row = (...cells) => lines.push(`| ${cells.join(" | ")} |`);
const head = (...cells) => {
  row(...cells);
  row(...cells.map(() => "---"));
};
const held = (process, kind) =>
  process?.own === undefined ? "-" : process.usable ? mib(process[kind]) : `not usable (${mib(process[kind])}, apart by ${mib(process.spread)})`;
const against = (time, base) => (base ? ` (${(time / base.best).toFixed(1)}x)` : "");
const times = (found, base) =>
  KINDS.map((kind) => (found[kind] ? `${ms(found[kind].best / 1e6)}${against(found[kind].best, base?.[kind])}` : "-"));
for (const [name, found] of Object.entries(results.browsers)) {
  lines.push(`### ${found.version ?? name}`, "", "Best round in ms, and how many times the native x86-64 time on the same machine.", "");
  head("Way", ...KINDS, "CoreMark/s", "module MiB", "private MiB", "shared once MiB", "compile ms");
  for (const [arch, native] of Object.entries(results.native).filter(([, each]) => each.compute)) row(`native ${arch}`, ...times(native, results.native.x64), native.coremark?.score ?? "-", "-", "-", "-", "-");
  for (const [way, at] of Object.entries(found.ways))
    row(at.missing ? `${way} (missing: ${at.missing.replaceAll("|", "/")})` : way, ...times(at, results.native.x64), at.coremark?.score ?? "-", mib(at.process?.size), held(at.process, "own"), held(at.process, "shared"), Object.entries(at.compile ?? {}).map(([tier, took]) => `${tier}: ${ms(took)}`).join("<br>") || "-");
  lines.push("", "```json", JSON.stringify(found.steps, null, 2), "```", "");
}
if (failures.length) lines.push("### Failures", "", ...failures.map((each) => `- ${each.split("\n")[0]}`));
console.log(lines.join("\n"));
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, lines.join("\n") + "\n");
if (failures.length) {
  console.error(failures.join("\n"));
  process.exit(1);
}
