// SPDX-License-Identifier: Apache-2.0
// The kernel's clock: nanoseconds since 1970 as this tab's clock counts them, which never goes back.
// Every Worker of the tab reads the same.

const began = BigInt(Math.round(performance.timeOrigin * 1000)) * 1000n;

export function clock() {
  return began + BigInt(Math.round(performance.now() * 1e6));
}
