/*
 * A program as large as Android's largest process where its crash is written down: many threads,
 * each some calls deep, and many mappings, of files and of memory. It then crashes by itself, and
 * Android's crash_dump has 10 seconds to write its tombstone (tombstone.sh). A test program only:
 * nothing ships it.
 */
#include <dirent.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#define THREADS 160
#define DEPTH 20
#define PIECES 2000
#define LIBRARIES "/system/lib64"

static pthread_barrier_t all_there;
/* Never set: the threads stay until the crash ends them, and the compiler must not know it. */
static volatile int leave;

static void failed(const char *what)
{
	perror(what);
	exit(2);
}

/* Each call has a frame of its own: what it returns is used after the call inside it. */
static __attribute__((noinline)) int wait_below(volatile int depth)
{
	volatile int below;

	if (depth == 0) {
		pthread_barrier_wait(&all_there);
		while (!leave)
			pause();
		return 0;
	}
	below = wait_below(depth - 1);
	return below + 1;
}

static void *wait_there(void *nothing)
{
	(void)nothing;
	wait_below(DEPTH);
	return NULL;
}

/* Pages with bytes in them, every other one only to be read, so that no two are one mapping. */
static void map_memory(void)
{
	size_t page = (size_t)getpagesize();
	char *at = mmap(NULL, PIECES * page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);

	if (at == MAP_FAILED)
		failed("mapping memory");
	memset(at, 1, PIECES * page);
	for (size_t piece = 0; piece < PIECES; piece += 2)
		if (mprotect(at + piece * page, page, PROT_READ))
			failed("splitting memory into pieces");
}

/* The start of each of the system's libraries. How many. */
static int map_libraries(void)
{
	DIR *folder = opendir(LIBRARIES);
	struct dirent *entry;
	int mapped = 0;

	if (!folder)
		failed(LIBRARIES);
	while ((entry = readdir(folder))) {
		int file;

		if (!strstr(entry->d_name, ".so"))
			continue;
		file = openat(dirfd(folder), entry->d_name, O_RDONLY | O_CLOEXEC);
		if (file < 0)
			continue;
		if (mmap(NULL, (size_t)getpagesize(), PROT_READ, MAP_PRIVATE, file, 0) != MAP_FAILED)
			mapped++;
		close(file);
	}
	closedir(folder);
	return mapped;
}

int main(void)
{
	pthread_t thread;
	int libraries;

	if (pthread_barrier_init(&all_there, NULL, THREADS + 1))
		failed("a barrier");
	map_memory();
	libraries = map_libraries();
	for (int at = 0; at < THREADS; at++)
		if (pthread_create(&thread, NULL, wait_there, NULL))
			failed("starting a thread");
	pthread_barrier_wait(&all_there);
	printf("%d threads and this one, %d pieces of memory and %d libraries: it crashes now\n",
	       THREADS, PIECES, libraries);
	fflush(stdout);
	*(volatile int *)NULL = 0;
	return 2;
}
