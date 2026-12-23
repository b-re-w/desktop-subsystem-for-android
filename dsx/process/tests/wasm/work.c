/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The program whose speed is compared between the ways of running Android's code in a browser.
 * It has three kinds of work, because one number hides what each way costs: arithmetic and
 * branches (compute), loads and stores at addresses nobody can predict (memory), and calls
 * through a pointer (calls). Each round prints its kind, its time and a checksum, so a wrong
 * translation shows as a wrong checksum rather than as a fast one.
 *
 *   work <rounds>
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

#define SLOTS (4u << 20) /* 4 Mi slots of 4 bytes: 16 MiB, larger than a second-level cache */
#define SIDE 96
#define FUNCTIONS 64

static uint32_t next_random(uint32_t *state)
{
	uint32_t x = *state;

	x ^= x << 13;
	x ^= x >> 17;
	x ^= x << 5;
	return *state = x;
}

static uint32_t left[SIDE][SIDE], right[SIDE][SIDE], product[SIDE][SIDE];

static uint32_t compute(void)
{
	uint32_t seed = 0x1234567, crc = ~0u, state = 0;

	for (int i = 0; i < SIDE; i++)
		for (int j = 0; j < SIDE; j++) {
			left[i][j] = next_random(&seed);
			right[i][j] = next_random(&seed);
		}
	for (int pass = 0; pass < 12; pass++) {
		for (int i = 0; i < SIDE; i++)
			for (int j = 0; j < SIDE; j++) {
				uint32_t sum = 0;

				for (int k = 0; k < SIDE; k++)
					sum += left[i][k] * right[k][j];
				product[i][j] = sum;
			}
		for (int i = 0; i < SIDE; i++)
			for (int j = 0; j < SIDE; j++) {
				uint32_t value = product[i][j];

				left[i][j] ^= value >> 7;
				crc ^= value;
				for (int bit = 0; bit < 8; bit++)
					crc = (crc >> 1) ^ (0xedb88320u & (0u - (crc & 1)));
				/* A small state machine: branches that depend on the data. */
				switch (state) {
				case 0: state = value & 1 ? 1 : 2; break;
				case 1: state = value & 2 ? 3 : 0; crc += 3; break;
				case 2: state = value & 4 ? 0 : 3; crc ^= value << 3; break;
				default: state = value & 8 ? 1 : 0; crc -= 7; break;
				}
			}
	}
	return crc;
}

static uint32_t *slots;

/* One cycle through every slot, so that a walk along it never settles in a cache. */
static void make_cycle(void)
{
	uint32_t seed = 0x2545f491;

	for (uint32_t i = 0; i < SLOTS; i++)
		slots[i] = i;
	for (uint32_t i = SLOTS - 1; i > 0; i--) {
		uint32_t j = next_random(&seed) % i, held = slots[i];

		slots[i] = slots[j];
		slots[j] = held;
	}
}

static uint32_t memory(void)
{
	uint32_t at = 0, sum = 0;

	for (int i = 0; i < 1 << 19; i++) {
		at = slots[at];
		sum += at;
	}
	for (uint32_t i = 0; i < SLOTS; i++)
		sum = (sum << 1 | sum >> 31) ^ slots[i];
	/* Stores that leave every value as it was. */
	for (uint32_t i = 0; i < SLOTS; i += 3) {
		uint32_t value = slots[i];

		*(volatile uint32_t *)&slots[i] = value;
	}
	return sum;
}

#define FUNCTION(n)                                                                                \
	static __attribute__((noinline)) uint32_t function_##n(uint32_t x)                         \
	{                                                                                          \
		return (x ^ (n * 0x9e3779b9u)) + (x >> (n % 13 + 1));                              \
	}
#define FOUR(m, a, b, c, d) m(a) m(b) m(c) m(d)
#define ALL(m)                                                                                     \
	FOUR(m, 0, 1, 2, 3) FOUR(m, 4, 5, 6, 7) FOUR(m, 8, 9, 10, 11) FOUR(m, 12, 13, 14, 15)      \
	FOUR(m, 16, 17, 18, 19) FOUR(m, 20, 21, 22, 23) FOUR(m, 24, 25, 26, 27)                    \
	FOUR(m, 28, 29, 30, 31) FOUR(m, 32, 33, 34, 35) FOUR(m, 36, 37, 38, 39)                    \
	FOUR(m, 40, 41, 42, 43) FOUR(m, 44, 45, 46, 47) FOUR(m, 48, 49, 50, 51)                    \
	FOUR(m, 52, 53, 54, 55) FOUR(m, 56, 57, 58, 59) FOUR(m, 60, 61, 62, 63)
ALL(FUNCTION)
#define NAME(n) function_##n,
static uint32_t (*volatile functions[FUNCTIONS])(uint32_t) = { ALL(NAME) };

static uint32_t calls(void)
{
	uint32_t x = 0x7f4a7c15;

	for (int i = 0; i < 4000000; i++)
		x = functions[(x ^ i) % FUNCTIONS](x);
	return x;
}

static int64_t now(void)
{
	struct timespec t;

	clock_gettime(CLOCK_MONOTONIC, &t);
	return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

int main(int argc, char **argv)
{
	static const struct {
		const char *name;
		uint32_t (*run)(void);
	} kinds[] = { { "compute", compute }, { "memory", memory }, { "calls", calls } };
	int rounds = argc > 1 ? atoi(argv[1]) : 5;

	slots = malloc(SLOTS * sizeof(*slots));
	if (!slots)
		return 1;
	make_cycle();
	for (int kind = 0; kind < 3; kind++)
		for (int round = 0; round < rounds; round++) {
			int64_t start = now();
			uint32_t sum = kinds[kind].run();
			long long took = now() - start;

			printf("work %s %lld %08x\n", kinds[kind].name, took, (unsigned)sum);
			fflush(stdout);
		}
	return 0;
}
