/* SPDX-License-Identifier: Apache-2.0 */
/*
 * What a guest's call and return cost when translated code leaves no frame of its own on the
 * WebAssembly stack. A process whose threads all sleep in the kernel can only move to a new
 * memory, or fork, if nothing of the guest is on that stack: so a guest call becomes a jump, and
 * a guest return looks up the code of the address in the link register.
 *
 * An estimate, not translated code: the blocks below are written by hand as a translator would
 * write them. Built for WebAssembly only (-mtail-call).
 */
#include <stdint.h>

#define EXPORT(name) __attribute__((export_name(#name)))
#define ENTRIES 1024

struct guest {
	uint64_t x[31];
	uint64_t pc;
};

typedef void (*block)(struct guest *);

/* Where the code of a guest address is. A wrong address in the slot is looked up again. */
static struct {
	uint64_t pc;
	block run;
} found[ENTRIES];

static struct guest guest;

static void missing(struct guest *g)
{
	(void)g;
	__builtin_trap();
}

static __attribute__((always_inline)) block code_of(uint64_t pc)
{
	uint32_t slot = pc >> 2 & (ENTRIES - 1);

	return __builtin_expect(found[slot].pc == pc, 1) ? found[slot].run : missing;
}

#define CALLER 0x100000
#define AFTER 0x100010
#define CALLEE 0x200400

/* The work of the called function, the same in every form. */
static __attribute__((always_inline)) void body(struct guest *g)
{
	g->x[0] = (g->x[0] ^ g->x[1]) + (g->x[0] >> 3);
}

static __attribute__((noinline)) void nested_callee(struct guest *g)
{
	body(g);
}

/* A call of the guest is a call of WebAssembly: the fastest, and it leaves frames. */
EXPORT(nested) uint32_t nested(uint32_t count)
{
	struct guest *g = &guest;

	for (g->x[2] = count; g->x[2]; g->x[2]--) {
		g->x[30] = AFTER;
		nested_callee(g);
	}
	return g->x[0];
}

/* The same through a pointer the guest holds: its address is looked up. */
EXPORT(nested_pointer) uint32_t nested_pointer(uint32_t count)
{
	struct guest *g = &guest;

	found[CALLEE >> 2 & (ENTRIES - 1)].pc = CALLEE;
	found[CALLEE >> 2 & (ENTRIES - 1)].run = nested_callee;
	g->x[9] = CALLEE;
	for (g->x[2] = count; g->x[2]; g->x[2]--) {
		g->x[30] = AFTER;
		code_of(g->x[9])(g);
	}
	return g->x[0];
}

static void after(struct guest *g);

static __attribute__((noinline)) void chained_callee(struct guest *g)
{
	body(g);
	__attribute__((musttail)) return code_of(g->x[30])(g);
}

static __attribute__((noinline)) void caller(struct guest *g)
{
	g->x[30] = AFTER;
	__attribute__((musttail)) return chained_callee(g);
}

static __attribute__((noinline)) void after(struct guest *g)
{
	if (--g->x[2] == 0)
		return;
	__attribute__((musttail)) return caller(g);
}

/* A call is a jump and a return is a lookup: no frame is left. */
EXPORT(chained) uint32_t chained(uint32_t count)
{
	struct guest *g = &guest;

	found[AFTER >> 2 & (ENTRIES - 1)].pc = AFTER;
	found[AFTER >> 2 & (ENTRIES - 1)].run = after;
	g->x[2] = count;
	caller(g);
	return g->x[0];
}
