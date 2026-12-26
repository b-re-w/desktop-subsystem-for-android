// SPDX-License-Identifier: Apache-2.0
// Boots the kernel in a headless browser, and checks that it gets as far as a kernel without its
// guest's processes can: through its own start and tests to running /init, whose code is ARM64's.
//
//   node boot.mjs --kernel <vmlinux.wasm> [--browsers chrome,firefox]
import { appendFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { open, serve } from "../../../process/tests/wasm/browser.mjs";

const option = (name, otherwise) => {
  const at = process.argv.indexOf(`--${name}`);
  return at < 0 ? otherwise : process.argv[at + 1];
};
const kernel = option("kernel");
const here = path.dirname(fileURLToPath(import.meta.url));
const server = await serve({ "/out/": path.dirname(kernel), "/kernel/": path.join(here, "../.."), "/": here });
const MIB = 1 << 20;

// What a kernel says that starts as it should not.
const WRONG = /WARNING:|BUG:|Kernel panic|Oops|INFO: .* blocked|atomic64_test: failed/;

const cases = {
  "the kernel starts and runs /init": {
    options: { memory: 512 * MIB, commandLine: "loglevel=8", until: "Run /init as init process" },
    check({ seen, said }) {
      if (!seen) return "it did not get to /init";
      const wrong = said.match(WRONG);
      if (wrong) return `it said ${wrong[0]}`;
      for (const line of ["the kernel is in the host process", "atomic64_test: passed", "Freeing unused kernel"])
        if (!said.includes(line)) return `it did not say "${line}"`;
      return undefined;
    },
  },
  "a kernel without a first program halts": {
    options: { memory: 512 * MIB, commandLine: "loglevel=8 rdinit=/nothing" },
    check({ code, said }) {
      if (code === undefined) return "it did not halt";
      if (!said.includes("Kernel panic")) return "it halted without saying why";
      return undefined;
    },
  },
};

const failures = [];
const lines = ["## The kernel in a browser", "", `vmlinux.wasm: ${(statSync(kernel).size / MIB).toFixed(1)} MiB`, "", "| Browser | Case | Result | Time | Private MiB |", "| --- | --- | --- | --- | --- |"];
for (const name of option("browsers", "chrome").split(","))
  for (const [what, { options, check }] of Object.entries(cases)) {
    let browser, answer, memory;
    try {
      browser = await open(name);
      await browser.go(`${server.url}/page.html`);
      await browser.script("const done = arguments[arguments.length - 1]; const look = () => (window.ready ? done() : setTimeout(look, 50)); look();");
      const before = browser.memory();
      const start = performance.now();
      answer = await browser.script("window.boot(arguments[0]).then(arguments[1]);", { module: `/out/${path.basename(kernel)}`, ...options });
      answer.took = performance.now() - start;
      memory = browser.memory().own - before.own;
    } catch (error) {
      // What the kernel said until then is still in the page, if the page is there.
      const said = await browser?.script("arguments[0](window.said ?? '');").catch(() => undefined);
      answer = { error: error.message, said: said ?? "(the page does not answer, so what the kernel said is lost)" };
    }
    console.log(`\n--- ${browser?.version ?? name}: ${what}\n${answer.said}`);
    const wrong = answer.error && !answer.seen ? answer.error : check(answer);
    if (wrong) failures.push(`${name}, ${what}: ${wrong}`);
    lines.push(`| ${browser?.version ?? name} | ${what} | ${wrong ? `failed: ${wrong.split("\n")[0].replaceAll("|", "/")}` : "ok"} | ${answer.took ? `${(answer.took / 1000).toFixed(2)} s` : "-"} | ${memory === undefined ? "-" : (memory / MIB).toFixed(1)} |`);
    await browser?.close();
  }
server.close();
console.log(lines.join("\n"));
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, lines.join("\n") + "\n");
if (failures.length) {
  console.error(`\n${failures.join("\n")}`);
  process.exit(1);
}
