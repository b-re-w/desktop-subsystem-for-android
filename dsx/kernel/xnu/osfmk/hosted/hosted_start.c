/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The kernel's start as a host program, in place of vstart() and i386_init(): there is no
 * boot loader, no page table to make for the image and no descriptor table to load.
 */
#include <mach/mach_types.h>
#include <mach/i386/vm_param.h>
#include <kern/debug.h>
#include <kern/misc_protos.h>
#include <kern/processor.h>
#include <kern/startup.h>
#include <kern/thread.h>
#include <kern/timer_call.h>
#include <console/serial_protos.h>
#include <i386/cpu_data.h>
#include <i386/cpuid.h>
#include <i386/misc_protos.h>
#include <i386/mp.h>
#include <i386/mp_desc.h>
#include <i386/pmCPU.h>
#include <i386/tsc.h>
#include <machine/pal_routines.h>
#include <pexpert/pexpert.h>
#include <pexpert/protos.h>
#include <pexpert/boot.h>
#include <libkern/kernel_mach_header.h>
#include <string.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_pmap.h>

extern unsigned long __stack_chk_guard;
extern int disableConsoleOutput;
extern int insn_copyin_count;
extern int nx_enabled;
extern bool serial_console_enabled;
extern void serial_putc(char c);
extern void dsx_threads_register(void);
extern void hosted_main(const struct hosted_host *table) __attribute__((noreturn));

/* How much of a program's text is kept when it faults, as i386_init.c says it. */
#if DEVELOPMENT || DEBUG
#define DEFAULT_INSN_COPYIN_COUNT x86_INSTRUCTION_STATE_MAX_INSN_BYTES
#else
#define DEFAULT_INSN_COPYIN_COUNT 192
#endif

static boot_args hosted_boot_args;

/*
 * The host's table is in the memory of its own program, and the kernel's code also runs where that
 * is not: in the compartments of programs, which have the kernel's memory alone. So the kernel
 * reads a copy.
 */
static SECURITY_READ_ONLY_LATE(struct hosted_host) hosted_table_copy;
/* The host's own, which only the host's program can read. */
static SECURITY_READ_ONLY_LATE(const volatile unsigned long *) outside;

/*
 * The device tree a boot loader hands over, with nothing in it but what is no device: a hosted
 * kernel has none of a machine. An entry is how many properties and children it has, and then
 * they are; a property is a name of 32 bytes, its length and its value. The kernel takes its first
 * random numbers from `random-seed`, and leaves zeros there. `RAMDisk` is the physical address and
 * the size of the guest's first files, of which the kernel makes the memory device md0. Without any
 * nothing asks for it.
 */
extern uint32_t hosted_device_tree[];
extern const uint32_t hosted_device_tree_size;

#define FOUR(a, b, c, d) \
	((uint32_t)(a) | (uint32_t)(b) << 8 | (uint32_t)(c) << 16 | (uint32_t)(d) << 24)

#define SEED_WORDS      16      /* 64 bytes, what the kernel asks for */
/* Where in the tree the values are that are filled in at the start. */
#define SEED_AT         36
#define RAM_DISK_AT     75

uint32_t hosted_device_tree[] __attribute__((aligned(8))) = {
	1, 1,
	FOUR('n', 'a', 'm', 'e'), 0, 0, 0, 0, 0, 0, 0,
	12,
	FOUR('d', 'e', 'v', 'i'), FOUR('c', 'e', '-', 't'), FOUR('r', 'e', 'e', 0),
	2, 1,
	FOUR('n', 'a', 'm', 'e'), 0, 0, 0, 0, 0, 0, 0,
	8,
	FOUR('c', 'h', 'o', 's'), FOUR('e', 'n', 0, 0),
	FOUR('r', 'a', 'n', 'd'), FOUR('o', 'm', '-', 's'), FOUR('e', 'e', 'd', 0), 0, 0, 0, 0, 0,
	SEED_WORDS * sizeof(uint32_t),
	0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
	2, 0,
	FOUR('n', 'a', 'm', 'e'), 0, 0, 0, 0, 0, 0, 0,
	12,
	FOUR('m', 'e', 'm', 'o'), FOUR('r', 'y', '-', 'm'), FOUR('a', 'p', 0, 0),
	FOUR('R', 'A', 'M', 'D'), FOUR('i', 's', 'k', 0), 0, 0, 0, 0, 0, 0,
	2 * sizeof(uintptr_t),
	0, 0, 0, 0,
};
_Static_assert(sizeof(hosted_device_tree) ==
    RAM_DISK_AT * sizeof(uint32_t) + 2 * sizeof(uintptr_t), "the RAM disk is the tree's end");
const uint32_t hosted_device_tree_size = sizeof(hosted_device_tree);

void
hosted_go_outside(void)
{
	unsigned int ring;

	/* A host program's code runs in ring 3, and the kernel's code in a compartment in ring 0. */
	__asm__ volatile ("movl %%cs, %0" : "=r" (ring));
	if ((ring & 3) == 0) {
		/* It is not there. Back in the host's program the same instruction reads it. */
		(void)*outside;
	}
}

/* How many processors the kernel makes room for, and how many of them it is to start. */
static void
hosted_processors_count(void)
{
	unsigned int cpus;

	max_cpus_from_firmware = hosted_processors();
	if (PE_parse_boot_argn("cpus", &cpus, sizeof(cpus)) && 0 < cpus && cpus < max_ncpus) {
		max_ncpus = cpus;
	}
}

/* It changes the stack protector's word, so its own frame must not have one. */
__attribute__((no_stack_protector))
void
hosted_main(const struct hosted_host *table)
{
	unsigned long guard;
	unsigned long seed[SEED_WORDS * sizeof(uint32_t) / sizeof(unsigned long)];
	uintptr_t files[2];
	thread_t thread;

	hosted_table_copy = *table;
	if (hosted_table_copy.inside) {
		/*
		 * The compartments of programs share the tables of whole GiB, so the window is those
		 * that are whole. The host made it as much longer as this takes away, of addresses alone.
		 */
		hosted_table_copy.vmalloc_start = (hosted_table_copy.vmalloc_start + PDPTMASK) & ~PDPTMASK;
		hosted_table_copy.vmalloc_end &= ~PDPTMASK;
	}
	hosted_table = &hosted_table_copy;
	outside = (const volatile unsigned long *)table;
	current_cpu_datap()->cpu_hosted_pending = &hosted_table_copy.pending[0];
	hosted_interrupts_start();
	if (table->random(&guard, 1) == 0 ||
	    table->random(seed, sizeof(seed) / sizeof(seed[0])) == 0) {
		hosted_print("dsx: the host has no random numbers\n");
		table->halt(HOSTED_EXIT_PANIC);
	}
	/* A zero byte in it stops a string that runs over, as on a real machine. */
	__stack_chk_guard = guard & ~0xff00UL;
	memcpy(&hosted_device_tree[SEED_AT], seed, sizeof(seed));
	memset_s(seed, sizeof(seed), 0, sizeof(seed));

	hosted_boot_args.Version = 2;
	hosted_boot_args.Revision = 0;
	strlcpy(hosted_boot_args.CommandLine, table->command_line,
	    sizeof(hosted_boot_args.CommandLine));
	if (table->first_files_size != 0) {
		/* The first files are the root. */
		strlcat(hosted_boot_args.CommandLine, " rd=md0", sizeof(hosted_boot_args.CommandLine));
	}

	PE_init_platform(FALSE, &hosted_boot_args);
	/* Where the image is. Its header was moved with it, so nothing is to be added. */
	PE_set_kc_header(KCKindPrimary, &_mh_execute_header, 0);
	/* A panic before the console is there spins without a word when this is not set. */
	PE_kputc = serial_putc;

	cpu_data_alloc(TRUE);
	pal_i386_init();
	/* The time runs from here. The kernel turns its times into the counter's in what follows. */
	tsc_init();

	kernel_startup_bootstrap();
	timer_call_init();
	cpu_init();
	kernel_startup_initialize_upto(STARTUP_SUB_KPRINTF);

	serial_console_enabled = true;
	switch_to_serial_console();
	disableConsoleOutput = FALSE;
	PE_init_printf(FALSE);

	if (kernel_stack_size != KERNEL_STACK_SIZE) {
		panic("kernel_stack_pages is not %ld: the processor is found from the size of a stack",
		    (long)(KERNEL_STACK_SIZE / PAGE_SIZE));
	}

#if DSX_XNU_TYPES_NOT_KEPT_APART
	printf("dsx: this kernel was built by a compiler that does not know its types, so its heap does "
	    "not keep them apart. It is for bringing the kernel up, and not for running anything.\n");
#endif

	/*
	 * The first random number takes in the seed. On a processor the place of the direct map is
	 * chosen with it, in Idle_PTs_init(), and what follows reads random bytes with read_frandom(),
	 * which counts on that. Here the host chose the places, so the number itself is not used.
	 */
	(void)early_random();

	insn_copyin_count = DEFAULT_INSN_COPYIN_COUNT;
	/* The branch records are registers of the processor, which are the host's. */
	last_branch_enabled_modes = LBR_ENABLED_NONE;
	if (!(cpuid_extfeatures() & CPUID_EXTFEATURE_XD)) {
		nx_enabled = 0;
	}

	/* The memory of each processor's data is taken as the memory manager starts. */
	hosted_processors_count();
	hosted_vm_init(&hosted_boot_args);
	files[0] = hosted_first_files(&files[1]);
	memcpy(&hosted_device_tree[RAM_DISK_AT], files, sizeof(files));
	PE_init_platform(TRUE, &hosted_boot_args);
	PE_create_console();

	thread = thread_bootstrap();
	machine_set_current_thread(thread);
	power_management_init();
	processor_bootstrap();

	hosted_signatures_register();
	/* The boot loader's extension for the threads of programs is part of this kernel. */
	dsx_threads_register();
	machine_startup();
	hosted_not_yet("what comes after machine_startup()");
}
