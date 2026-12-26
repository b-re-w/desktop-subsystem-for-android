// SPDX-License-Identifier: Apache-2.0

/** What an error says and where it happened. Chrome's `stack` begins with what it says, and Firefox's has only the places. */
export function describe(error) {
  const says = String(error);
  const stack = error?.stack;
  if (!stack) return says;
  return stack.includes(says) ? stack : `${says}\n${stack}`;
}
