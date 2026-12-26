// SPDX-License-Identifier: Apache-2.0
// The Worker the kernel runs in. Once the kernel has started, this never returns to the browser, so
// everything reaches the kernel through the memory it shares.
import { describe } from "./error.wasmJs.js";
import { runKernel } from "./host.wasmJs.js";

onmessage = async ({ data }) => {
  try {
    postMessage({ code: await runKernel({ ...data, say: postMessage.bind(globalThis) }) });
  } catch (error) {
    postMessage({ error: describe(error) });
  }
};
