// SPDX-License-Identifier: Apache-2.0
// A headless browser driven through WebDriver, a server for its pages, and the memory of the
// browser's processes as the kernel counts it. It uses nothing outside Node and the browser's
// own driver (chromedriver, geckodriver).
import { execFileSync, spawn } from "node:child_process";
import { createReadStream, readdirSync, readFileSync, statSync } from "node:fs";
import http from "node:http";
import path from "node:path";

const TYPES = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".mjs": "text/javascript",
  ".wasm": "application/wasm",
};

/** Serves folders to the browser: { "/out": "folder" }. The pages may share memory. */
export async function serve(folders) {
  const mounts = Object.entries(folders).sort(([a], [b]) => b.length - a.length);
  const server = http.createServer((request, response) => {
    const url = decodeURIComponent(new URL(request.url, "http://localhost").pathname);
    const [prefix, folder] = mounts.find(([each]) => url.startsWith(each)) ?? [];
    const file = folder && path.join(folder, url.slice(prefix.length));
    const inside = file && path.resolve(file).startsWith(path.resolve(folder));
    if (!inside || !statSync(file, { throwIfNoEntry: false })?.isFile()) {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, {
      "Content-Type": TYPES[path.extname(file)] ?? "application/octet-stream",
      "Content-Length": statSync(file).size,
      "Cross-Origin-Opener-Policy": "same-origin",
      "Cross-Origin-Embedder-Policy": "require-corp",
      "Cache-Control": "no-store",
    });
    createReadStream(file).pipe(response);
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { url: `http://localhost:${server.address().port}`, close: () => server.close() };
}

// Node's fetch gives up after five minutes without an answer, and a slow case takes longer.
function call(port, method, where, body) {
  return new Promise((done, failed) => {
    const text = body === undefined ? undefined : JSON.stringify(body);
    const request = http.request(
      { host: "127.0.0.1", port, method, path: where, headers: text ? { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(text) } : {} },
      (response) => {
        let answer = "";
        response.setEncoding("utf8");
        response.on("data", (part) => (answer += part));
        response.on("end", () => {
          let value;
          try {
            ({ value } = JSON.parse(answer));
          } catch {
            return failed(new Error(`${method} ${where}: ${answer.slice(0, 500)}`));
          }
          // By the status: a page's own answer may have an `error` in it too, beside what else it says.
          if (response.statusCode >= 400) failed(new Error(`${method} ${where}: ${value?.error}: ${value?.message}`));
          else done(value);
        });
      },
    );
    request.on("error", failed);
    request.end(text);
  });
}

const BROWSERS = {
  chrome: {
    driver: process.env.CHROMEWEBDRIVER ? path.join(process.env.CHROMEWEBDRIVER, "chromedriver") : "chromedriver",
    listen: (port) => [`--port=${port}`],
    started: /started successfully/,
    capabilities: (flags) => ({
      browserName: "chrome",
      "goog:chromeOptions": {
        args: ["--headless=new", "--no-first-run", ...(flags ? [`--js-flags=${flags}`] : [])],
      },
    }),
  },
  firefox: {
    driver: process.env.GECKOWEBDRIVER ? path.join(process.env.GECKOWEBDRIVER, "geckodriver") : "geckodriver",
    listen: (port) => ["--port", String(port)],
    started: /Listening on/,
    capabilities: () => ({
      browserName: "firefox",
      "moz:firefoxOptions": {
        args: ["-headless"],
        prefs: {
          "javascript.options.wasm_js_promise_integration": true,
          // No process is started in advance for a page that never comes: it would count as memory.
          "dom.ipc.processPrelaunch.enabled": false,
        },
      },
    }),
  },
};

/** Starts a browser of its own for one case. `flags` are V8's, for Chrome only. */
export async function open(name, flags) {
  const kind = BROWSERS[name];
  const port = 20000 + Math.floor(Math.random() * 20000);
  const driver = spawn(kind.driver, kind.listen(port), { stdio: ["ignore", "pipe", "pipe"] });
  await new Promise((done, failed) => {
    let said = "";
    const hear = (part) => {
      said += part;
      if (kind.started.test(said)) done();
    };
    driver.stdout.on("data", hear);
    driver.stderr.on("data", hear);
    driver.on("error", failed);
    driver.on("exit", () => failed(new Error(`${kind.driver} ended: ${said}`)));
  });
  const { sessionId, capabilities } = await call(port, "POST", "/session", {
    capabilities: { alwaysMatch: kind.capabilities(flags) },
  });
  const session = `/session/${sessionId}`;
  await call(port, "POST", `${session}/timeouts`, { script: 30 * 60 * 1000, pageLoad: 120000 });
  return {
    version: `${capabilities.browserName} ${capabilities.browserVersion}`,
    go: (url) => call(port, "POST", `${session}/url`, { url }),
    /** Runs a script whose last argument is the function that takes its answer. */
    script: (script, ...args) => call(port, "POST", `${session}/execute/async`, { script, args }),
    memory: () => memoryBelow(driver.pid),
    async close() {
      await call(port, "DELETE", session).catch(() => {});
      driver.kill();
    },
  };
}

function parents() {
  const result = new Map();
  for (const entry of readdirSync("/proc")) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      const stat = readFileSync(`/proc/${entry}/stat`, "utf8");
      result.set(Number(entry), Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]));
    } catch {
      // The process ended meanwhile.
    }
  }
  return result;
}

/**
 * The memory of every process below one, in bytes: what only one of them holds, and what they
 * share with each other or with others, counted once (each has its part of it, as the kernel's
 * proportional size gives it).
 */
function memoryBelow(root) {
  const parent = parents();
  const below = [...parent.keys()].filter((pid) => {
    for (let at = parent.get(pid); at; at = parent.get(at)) if (at === root) return true;
    return false;
  });
  let [own, proportional] = [0, 0];
  for (const pid of below) {
    let text;
    try {
      // The browser's sandboxed processes let only root read this.
      text = execFileSync("sudo", ["cat", `/proc/${pid}/smaps_rollup`], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
    } catch {
      continue;
    }
    const field = (name) => Number(text.match(new RegExp(`^${name}:\\s+(\\d+) kB`, "m"))?.[1] ?? 0) * 1024;
    own += field("Private_Clean") + field("Private_Dirty");
    proportional += field("Pss");
  }
  return { own, shared: Math.max(0, proportional - own) };
}
