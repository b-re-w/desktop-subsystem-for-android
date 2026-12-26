/* SPDX-License-Identifier: Apache-2.0 */
/*
 * Gives the kernel the functions of libpthread's kernel side, which is linked into it. On a Mac they
 * are in an extension that registers itself when it is loaded. The table is the one the kernel
 * asks for in sys/pthread_shims.h.
 */
#include "kern/kern_internal.h"

extern void dsx_threads_register(void);

static const struct pthread_functions_s functions = {
	.pthread_init = _pthread_init,
	.pth_proc_hashinit = _pth_proc_hashinit,
	.pth_proc_hashdelete = _pth_proc_hashdelete,

	.bsdthread_create = _bsdthread_create,
	.bsdthread_register = _bsdthread_register,
	.bsdthread_terminate = _bsdthread_terminate,
	.thread_selfid = _thread_selfid,

	.psynch_mutexwait = _psynch_mutexwait,
	.psynch_mutexdrop = _psynch_mutexdrop,
	.psynch_cvbroad = _psynch_cvbroad,
	.psynch_cvsignal = _psynch_cvsignal,
	.psynch_cvwait = _psynch_cvwait,
	.psynch_cvclrprepost = _psynch_cvclrprepost,
	.psynch_rw_longrdlock = _psynch_rw_longrdlock,
	.psynch_rw_rdlock = _psynch_rw_rdlock,
	.psynch_rw_unlock = _psynch_rw_unlock,
	.psynch_rw_wrlock = _psynch_rw_wrlock,
	.psynch_rw_yieldwrlock = _psynch_rw_yieldwrlock,

	.pthread_find_owner = _pthread_find_owner,
	.pthread_get_thread_kwq = _pthread_get_thread_kwq,

	.workq_handle_stack_events = workq_handle_stack_events,
	.workq_create_threadstack = workq_create_threadstack,
	.workq_destroy_threadstack = workq_destroy_threadstack,
	.workq_setup_thread = workq_setup_thread,
	.workq_markfree_threadstack = workq_markfree_threadstack,
};

/*
 * libpthread declares this function of the kernel itself, without the options it has had since. So
 * its calls come here (build.sh names them so), and get none.
 */
extern thread_t kernels_port_name_to_thread(mach_port_name_t name, uint32_t options)
__asm__("_port_name_to_thread");

thread_t
port_name_to_thread(mach_port_name_t name)
{
	return kernels_port_name_to_thread(name, 0);
}

void
dsx_threads_register(void)
{
	/* An extension learns of the kernel's functions here. This code is linked with them. */
	pthread_callbacks_t callbacks;

	pthread_kext_register(&functions, &callbacks);
}
