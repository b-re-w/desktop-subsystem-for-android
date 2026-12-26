/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Finds the function a translated program calls through a pointer at once, by the address it
 * calls: one load from a table. elfconv's own runtime searches the sorted list of the program's
 * functions for every such call. Linked in place of that search (--wrap), it shows how much of
 * such a call's time is the search and how much is everything else.
 */
#include <stdint.h>

typedef void function(uint8_t *memory, uint8_t *state, uint64_t address, void *runtime);

/* The program's functions, as elfconv writes them into the translated code: both end with 0. */
extern const uint64_t _ecv_fun_vmas[];
extern function *const _ecv_fun_ptrs[];

/* The measured programs are linked at this address and have less code than this. */
#define FIRST 0x400000u
#define CODE (1u << 20)
/* Where elfconv 1.0.0 keeps the program counter in the program's registers. */
#define PROGRAM_COUNTER 1056

static function *by_address[CODE / 4];

__attribute__((constructor)) static void fill(void)
{
	for (int i = 0; _ecv_fun_vmas[i] && _ecv_fun_ptrs[i]; i++) {
		uint64_t at = _ecv_fun_vmas[i] - FIRST;

		if (at >= CODE)
			__builtin_trap();
		by_address[at / 4] = _ecv_fun_ptrs[i];
	}
}

void __wrap___remill_function_call(uint8_t *memory, uint8_t *state, uint64_t address, void *runtime)
{
	uint64_t at = address - FIRST;

	if (at >= CODE || !by_address[at / 4])
		__builtin_trap();
	*(uint64_t *)(state + PROGRAM_COUNTER) = address;
	by_address[at / 4](memory, state, address, runtime);
}
