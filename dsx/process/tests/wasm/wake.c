/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Waking a thread that sleeps, and being woken back, without a browser: what the same exchange
 * between two Workers is compared with. Prints the nanoseconds of one exchange, there and back.
 *
 *   wake <exchanges>
 */
#define _GNU_SOURCE
#include <linux/futex.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static _Atomic int words[2];
static int count;

static void say(int word, int value)
{
	atomic_store(&words[word], value);
	syscall(SYS_futex, &words[word], FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0);
}

static void await(int word, int old)
{
	while (atomic_load(&words[word]) == old)
		syscall(SYS_futex, &words[word], FUTEX_WAIT_PRIVATE, old, NULL, NULL, 0);
}

static void *answer(void *unused)
{
	for (int i = 0; i < count; i++) {
		await(0, i);
		say(1, i + 1);
	}
	return unused;
}

int main(int argc, char **argv)
{
	struct timespec start, end;
	pthread_t thread;

	count = argc > 1 ? atoi(argv[1]) : 100000;
	if (pthread_create(&thread, NULL, answer, NULL))
		return 1;
	clock_gettime(CLOCK_MONOTONIC, &start);
	for (int i = 0; i < count; i++) {
		say(0, i + 1);
		await(1, i);
	}
	clock_gettime(CLOCK_MONOTONIC, &end);
	pthread_join(thread, NULL);
	printf("%.0f\n", ((end.tv_sec - start.tv_sec) * 1e9 + (end.tv_nsec - start.tv_nsec)) / count);
	return 0;
}
