/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The kernel's processors, in place of i386/lapic_native.c and i386/mp_native.c. Each is a thread
 * of the host's, and what it is told comes as bits in its word of the host table.
 *
 * The rest of the kernel names a processor by the number of its local APIC and an interrupt by its
 * vector. Here the first is the processor's own number, and the vectors are the ones a machine's
 * kernel uses, for hosted_interrupts.c to give out.
 */
#include <mach/mach_types.h>
#include <mach/machine.h>
#include <kern/assert.h>
#include <kern/cpu_number.h>
#include <kern/debug.h>
#include <kern/misc_protos.h>
#include <kern/processor.h>
#include <kern/sched.h>
#include <kern/sched_prim.h>
#include <kern/startup.h>
#include <kern/thread.h>
#include <kperf/kptimer.h>
#include <i386/bit_routines.h>
#include <i386/cpu_data.h>
#include <i386/cpu_threads.h>
#include <i386/fpu.h>
#include <i386/lapic.h>
#include <i386/machine_routines.h>
#include <i386/misc_protos.h>
#include <i386/mp.h>
#include <i386/pmap.h>
#include <vm/cpm_internal.h>
#include <vm/vm_page_internal.h>
#include <vm/vm_pageout_xnu.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_door.h>
#include <hosted/hosted_copy.h>
#include <hosted/hosted_owners.h>
#include <hosted/hosted_pages.h>
#include <hosted/hosted_pmap.h>
#include <hosted/hosted_space.h>

/* mp.c and others have these prototypes in their own text. */
extern boolean_t i386_smp_init(int nmi_vector, i386_intr_func_t nmi_handler, int ipi_vector,
    i386_intr_func_t ipi_handler);
extern void i386_send_NMI(int cpu);
extern void NMIPI_enable(boolean_t enable);
extern void handle_pending_TLB_flushes(void);
extern void i386_cpu_IPI(int cpu);
extern bool ml_cpu_can_exit(int cpu_id);
extern boolean_t is_x2apic;

/* Where a processor after the first enters, 16 bytes for each (hosted_entry.s). */
extern const char hosted_processor_entries[];
extern void hosted_processor_main(void) __attribute__((noreturn));

/* How many processors run or are about to, and which one ends the kernel. */
static uint32_t running = 1;
static int ending = -1;

/* What takes each vector above the base, and what takes the one that says to look at once. */
static i386_intr_func_t functions[LAPIC_FUNC_TABLE_SIZE];
static i386_intr_func_t at_once;

/* Every processor takes interrupts, so the kernel may take any but the first from use. */
int lapic_max_interrupt_cpunum = 0;
boolean_t is_x2apic = FALSE;

unsigned int
hosted_processors(void)
{
	return (unsigned int)MIN(MAX(hosted_table->processors, 1), MAX_CPUS);
}

boolean_t
i386_smp_init(int nmi_vector, i386_intr_func_t nmi_handler, int ipi_vector,
    i386_intr_func_t ipi_handler)
{
	lapic_cpu_map_init();
	lapic_cpu_map(0, 0);
	lapic_set_intr_func(nmi_vector, nmi_handler);
	lapic_set_intr_func(ipi_vector, ipi_handler);
	return TRUE;
}

void
hosted_processors_start(void)
{
	unsigned int count = hosted_processors();
	processor_t processor;

	ml_set_max_cpus(count);
	/* The kernel wants to know all of them before it starts one. */
	for (unsigned int cpu = 0; cpu < count; cpu++) {
		ml_processor_register(NULL, cpu, &processor, cpu == 0, FALSE);
	}
	for (unsigned int cpu = 0; cpu < count; cpu++) {
		/* It says no to those over the `cpus` boot argument, and they stay as they are. */
		(void)ml_processor_register(NULL, cpu, &processor, cpu == 0, TRUE);
	}
}

kern_return_t
hosted_processor_start(int cpu)
{
	unsigned long entry = (unsigned long)&hosted_processor_entries[cpu * 16];

	__atomic_fetch_add(&running, 1, __ATOMIC_ACQ_REL);
	if (hosted_table->processor_start((unsigned long)cpu, entry) == 0) {
		__atomic_fetch_sub(&running, 1, __ATOMIC_ACQ_REL);
		return KERN_FAILURE;
	}
	return KERN_SUCCESS;
}

/* The first C code of a processor after the first, on its interrupt stack, with interrupts off. */
void
hosted_processor_main(void)
{
	pmap_cpu_init();
	init_fpu();
	cpu_thread_init();
	cpu_init();
#if KPERF
	/* A processor that never ran a thread has none for this to look at. */
	if (current_processor()->active_thread != THREAD_NULL) {
		kptimer_curcpu_up();
	}
#endif
	secondary_cpu_main(FULL_SLAVE_INIT);
	__builtin_unreachable();
}

void
hosted_stop(void)
{
	__atomic_fetch_sub(&running, 1, __ATOMIC_ACQ_REL);
	hosted_table->processor_stop();
	__builtin_unreachable();
}

void
hosted_ending(void)
{
	int self = cpu_number();
	int nobody = -1;

	if (!__atomic_compare_exchange_n(&ending, &nobody, self, false, __ATOMIC_ACQ_REL,
	    __ATOMIC_ACQUIRE) && nobody != self) {
		/* Another one is at it, and waits for this one to be gone. */
		hosted_stop();
	}
}

void
hosted_end(int code)
{
	int self = cpu_number();
	unsigned long since = hosted_table->clock();

	/*
	 * The host ends the kernel when each processor's thread has left it. One stops when it next
	 * takes interrupts. The host's own end waits for those that take none for a second.
	 */
	for (int cpu = 0; cpu < (int)real_ncpus; cpu++) {
		if (cpu != self) {
			hosted_table->interrupt_send((unsigned long)cpu, HOSTED_IRQ_STOP);
		}
	}
	while (__atomic_load_n(&running, __ATOMIC_ACQUIRE) > 1 &&
	    hosted_table->clock() - since < NSEC_PER_SEC) {
		__builtin_ia32_pause();
	}
	hosted_table->halt(code);
	__builtin_unreachable();
}

void
hosted_power(int code)
{
	/* This processor is the one that stops the others, so the thread stays on it. */
	(void)ml_set_interrupts_enabled(FALSE);
	hosted_ending();
	hosted_programs_report();
	hosted_end(code);
}

static void
answer(void *answers)
{
	__atomic_fetch_add((uint32_t *)answers, 1, __ATOMIC_ACQ_REL);
}

/* Takes every page there is while the host has none to give, and waits until it says that it has. */
static void
report_refusal(void)
{
	vm_page_t taken = VM_PAGE_NULL, page;
	uint32_t count = 0, left;

	hosted_pages_refuse(true);
	while ((page = vm_page_grab_options(VM_PAGE_GRAB_NOPAGEWAIT)) != VM_PAGE_NULL) {
		NEXT_PAGE(page) = taken;
		taken = page;
		count++;
	}
	left = vm_page_free_count;
	hosted_pages_refuse(false);
	hosted_table->interrupt_send((unsigned long)cpu_number(), HOSTED_IRQ_ROOM);
	vm_page_wait(THREAD_UNINT);
	page = vm_page_grab_options(VM_PAGE_GRAB_NOPAGEWAIT);
	if (page != VM_PAGE_NULL) {
		NEXT_PAGE(page) = taken;
		taken = page;
	}
	printf("dsx: refused memory, the kernel had %u pages more and %u kept back, and %s\n", count,
	    left, page != VM_PAGE_NULL ? "pages came again" : "no page came again");
	vm_page_free_list(taken, FALSE);
}

/* How many pages of the list have none of the host's memory behind their place in the kernel's. */
static uint32_t
without_memory(vm_page_t list)
{
	uint32_t count = 0;

	for (vm_page_t page = list; page != VM_PAGE_NULL; page = NEXT_PAGE(page)) {
		count += !hosted_piece_ready(VM_PAGE_GET_PHYS_PAGE(page));
	}
	return count;
}

/*
 * What programs' pages take of the kernel's memory: pages that are a program's from the start, and pages
 * the kernel had and has no bytes of any more, whose pieces are closed.
 */
static void
report_closed(void)
{
	const uint32_t count = 4 * HOSTED_PIECE_PAGES;
	uint32_t new_ones, before, after;
	vm_page_t programs = VM_PAGE_NULL, kernels = VM_PAGE_NULL, page;

	if (!hosted_pieces_can_close()) {
		printf("dsx: this host sets no memory aside for a program's page\n");
		return;
	}
	for (uint32_t i = 0; i < count; i++) {
		page = vm_page_grab_options(VM_PAGE_GRAB_PROGRAM | VM_PAGE_GRAB_ZERO_FILL);
		if (page == VM_PAGE_NULL) {
			panic("the kernel has no page for its test");
		}
		NEXT_PAGE(page) = programs;
		programs = page;
	}
	/* Whole pieces, so that no other page of theirs is the kernel's. */
	if (cpm_allocate(ptoa((vm_size_t)count), &kernels, 0, HOSTED_PIECE_PAGES - 1, FALSE, 0) !=
	    KERN_SUCCESS) {
		panic("the kernel has no pieces for its test");
	}
	new_ones = without_memory(programs);
	before = without_memory(kernels);
	for (page = kernels; page != VM_PAGE_NULL; page = NEXT_PAGE(page)) {
		hosted_page_new(VM_PAGE_GET_PHYS_PAGE(page));
	}
	vm_page_close_pieces();
	after = without_memory(kernels);
	printf("dsx: of %u new pages of programs' %u take none of the kernel's memory, and of %u the kernel "
	    "had %u before and %u after they were programs'\n", count, new_ones, count, before, after);
	vm_page_free_list(programs, FALSE);
	vm_page_free_list(kernels, FALSE);
}

/* What another thread wrote while a loop ran in which nothing calls anything. */
static uint32_t came;

static void
come_to_the_loop(__unused void *parameter, __unused wait_result_t result)
{
	/* On the loop's processor, which has to leave the loop for this thread twice. */
	thread_bind(cpu_to_processor(0));
	thread_block(THREAD_CONTINUE_NULL);
	assert_wait_timeout(&came, THREAD_UNINT, 10, NSEC_PER_MSEC);
	thread_block(THREAD_CONTINUE_NULL);
	__atomic_store_n(&came, 1, __ATOMIC_RELEASE);
	thread_bind(PROCESSOR_NULL);
	(void)thread_terminate(current_thread());
}

/* Whether the kernel's own code is interrupted, and left for another thread, where it is. */
static void
report_loop(void)
{
	const uint64_t enough = 1ull << 34;     /* turns, some seconds */
	uint64_t since = mach_absolute_time(), took, turns = 0;
	thread_t thread;

	if (kernel_thread_start_priority(come_to_the_loop, NULL, MAXPRI_KERNEL, &thread) != KERN_SUCCESS) {
		printf("dsx: no thread for the loop\n");
		return;
	}
	thread_deallocate(thread);
	while (__atomic_load_n(&came, __ATOMIC_ACQUIRE) == 0 && turns < enough) {
		turns++;
	}
	took = mach_absolute_time() - since;
	printf("dsx: a loop that calls nothing was %s after %llu us\n",
	    turns < enough ? "left for another thread" : "never left, and ended", took / NSEC_PER_USEC);
}

void
hosted_report(void)
{
	static int nobody_wakes;
	const uint32_t wait = 10;       /* ms */
	uint32_t count = (uint32_t)machine_info.max_cpus, ran_on = 0, answers = 0;
	uint64_t since, took;

	(void)vm_page_give_back();
	hosted_report_memory();
	hosted_report_inside();

	/* Each processor in turn, and the first one last. */
	for (uint32_t i = 1; i <= count; i++) {
		int cpu = (int)(i % count);

		thread_bind(cpu_to_processor(cpu));
		thread_block(THREAD_CONTINUE_NULL);
		if (cpu_number() == cpu) {
			ran_on++;
		}
	}
	(void)mp_cpus_call(CPUMASK_ALL, SYNC, answer, &answers);
	printf("dsx: processors %u, the first thread ran on %u and %u answered a call\n", count, ran_on,
	    answers);

	since = mach_absolute_time();
	assert_wait_timeout(&nobody_wakes, THREAD_UNINT, wait, NSEC_PER_MSEC);
	thread_block(THREAD_CONTINUE_NULL);
	took = mach_absolute_time() - since;
	printf("dsx: a wait of %u ms took %llu us\n", wait, took / NSEC_PER_USEC);

	report_loop();
	report_closed();
	report_refusal();
	hosted_copy_report();
	hosted_space_report();
	hosted_owners_report();
}

/*
 * One processor tells another
 */

void
lapic_send_ipi(int cpu, int vector)
{
	unsigned long bit;

	if (vector == LAPIC_VECTOR(INTERPROCESSOR)) {
		bit = HOSTED_IRQ_CALL;
	} else if (vector == LAPIC_VECTOR(KICK)) {
		bit = HOSTED_IRQ_RESCHEDULE;
	} else {
		panic("interrupt %#x for processor %d is none that one sends another", vector, cpu);
	}
	hosted_send(cpu, bit);
}

void
i386_cpu_IPI(int cpu)
{
	lapic_send_ipi(cpu, LAPIC_VECTOR(INTERPROCESSOR));
}

/* Nothing gets through to a processor that takes no interrupts, so this is one like the others. */
void
lapic_send_nmi(int cpu)
{
	i386_cpu_IPI(cpu);
}

void
i386_send_NMI(int cpu)
{
	i386_cpu_IPI(cpu);
}

void
NMIPI_enable(__unused boolean_t enable)
{
}

void
handle_pending_TLB_flushes(void)
{
	volatile int *signals = &current_cpu_datap()->cpu_signals;

	if (i_bit(MP_TLB_FLUSH, signals) && !pmap_tlb_flush_timeout) {
		i_bit_clear(MP_TLB_FLUSH, signals);
		pmap_update_interrupt();
	}
}

/*
 * What takes which vector
 */

void
lapic_set_intr_func(int vector, i386_intr_func_t function)
{
	if (vector == LAPIC_NMI_INTERRUPT) {
		at_once = function;
		return;
	}
	if (vector >= lapic_interrupt_base) {
		vector -= lapic_interrupt_base;
	}
	if (vector < 0 || vector >= LAPIC_FUNC_TABLE_SIZE) {
		panic("no function can take the interrupt %d", vector);
	}
	functions[vector] = function;
}

void
lapic_set_pmi_func(i386_intr_func_t function)
{
	lapic_set_intr_func(LAPIC_VECTOR(PERFCNT), function);
}

int
lapic_interrupt(int vector, x86_saved_state_t *state)
{
	int which = vector - lapic_interrupt_base;

	if (vector == LAPIC_NMI_INTERRUPT) {
		return at_once != NULL ? at_once(state) : 0;
	}
	if (which < 0 || which >= LAPIC_FUNC_TABLE_SIZE) {
		return 0;
	}
	if (functions[which] != NULL) {
		(void)functions[which](state);
	}
	/* A kick has done its work when the processor takes it. */
	return 1;
}

/*
 * What a local APIC has and the host's processors do not show
 */

boolean_t
lapic_probe(void)
{
	return TRUE;
}

void
lapic_init(void)
{
}

void
lapic_init_slave(void)
{
}

void
lapic_configure(__unused bool for_wake)
{
}

void
lapic_shutdown(__unused bool for_sleep)
{
}

void
lapic_smm_restore(void)
{
}

void
lapic_dump(void)
{
}

void
lapic_cpu_map_dump(void)
{
}

uint32_t
lapic_safe_apicid(void)
{
	return (uint32_t)cpu_number();
}

void
lapic_end_of_interrupt(void)
{
}

void
lapic_unmask_perfcnt_interrupt(void)
{
}

void
lapic_set_perfcnt_interrupt_mask(__unused boolean_t mask)
{
}

uint8_t
lapic_get_cmci_vector(void)
{
	return 0;
}

void
lapic_disable_timer(void)
{
	hosted_timer_off();
}

/* None is between the host and the kernel: the kernel takes the bit and the interrupt at once. */
boolean_t
lapic_is_interrupting(__unused uint8_t vector)
{
	return FALSE;
}

boolean_t
lapic_is_interrupt_pending(void)
{
	return __atomic_load_n(current_cpu_datap()->cpu_hosted_pending, __ATOMIC_ACQUIRE) != 0;
}

void
lapic_interrupt_counts(uint64_t counts[256])
{
	for (int i = 0; i < 256; i++) {
		counts[i] = 0;
	}
}

bool
ml_cpu_can_exit(int cpu_id)
{
	return cpu_id > lapic_max_interrupt_cpunum;
}
