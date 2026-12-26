// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * What an ARM64 program asks the kernel of its processor through prctl(), answered as ARM64's
 * Linux answers it on a processor with what the host's has and the compartments give:
 *
 * - Pointer authentication. Each program gets keys of its own, chosen at random, with the four
 *   address keys on; a new thread has its maker's, whose code signed the stack it starts on. The
 *   host thread that runs the code has them before it runs (guest_keys). Without the processor's
 *   address keys, or its generic key, the calls fail for them as they do on such a processor.
 * - SVE. Every thread has the one vector length the compartments give (guest_vector_length), so
 *   a program that asks for another gets that one, as on a processor that has no other.
 * - The tagged address ABI. The processor ignores the top byte of a program's addresses (TBI),
 *   and a program that says so may pass such addresses to system calls too
 *   (asm/uaccess.h), and to those a host's kernel carries out itself (pass_tagged).
 *   abi.tagged_addr_disabled turns that off for programs that ask afterwards.
 *   Memory tagging (MTE) is not given, so no tag check mode is taken.
 *
 * And personality(), which refuses to make a program one of 32 bits: none runs here.
 */

#include <linux/bits.h>
#include <linux/errno.h>
#include <linux/init.h>
#include <linux/personality.h>
#include <linux/prctl.h>
#include <linux/printk.h>
#include <linux/random.h>
#include <linux/sched.h>
#include <linux/string.h>
#include <linux/syscalls.h>
#include <linux/sysctl.h>
#include <linux/uaccess.h>

#include <asm/elf.h>
#include <asm/host.h>
#include <asm/hwcap.h>
#include <asm/processor.h>
#include <asm/sigcontext.h>

#include "cpu_arm64.h"

#define ADDRESS_KEYS	(PR_PAC_APIAKEY | PR_PAC_APIBKEY | PR_PAC_APDAKEY | PR_PAC_APDBKEY)
#define ALL_KEYS	(ADDRESS_KEYS | PR_PAC_APGAKEY)

static bool address_auth(void)
{
	return hosted_elf_hwcap & HWCAP_PACA;
}

static bool generic_auth(void)
{
	return hosted_elf_hwcap & HWCAP_PACG;
}

/* New random values for the keys `which` names (PR_PAC_*KEY), two words each. */
static void choose_keys(struct thread_struct *thread, unsigned long which)
{
	unsigned int key;

	for (key = 0; key < HOSTED_KEY_WORDS / 2; key++)
		if (which & BIT(key))
			get_random_bytes(&thread->keys[key * 2], 2 * sizeof(thread->keys[0]));
	thread->keys_given = false;
}

void hosted_keys_new(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;

	memset(thread->keys, 0, sizeof(thread->keys));
	thread->keys_enabled = 0;
	if (address_auth()) {
		choose_keys(thread, ADDRESS_KEYS);
		thread->keys_enabled = ADDRESS_KEYS;
	}
	if (generic_auth())
		choose_keys(thread, PR_PAC_APGAKEY);
	thread->keys_given = false;
}

void hosted_keys_prepare(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;

	if (thread->keys_given || !thread->guest)
		return;
	thread->keys_given = true;
	if (!address_auth() && !generic_auth())
		return;
	/*
	 * A host that cannot give a thread keys runs it with none on: its code signs and
	 * authenticates nothing, which it does not notice.
	 */
	if (!hosted_host->guest_keys(thread->guest, thread->keys, thread->keys_enabled))
		pr_warn_once("hosted: the host gives a guest thread no pointer authentication keys\n");
}

long hosted_pac_reset_keys(struct task_struct *task, unsigned long keys)
{
	if (!address_auth() && !generic_auth())
		return -EINVAL;
	if (!keys) {
		choose_keys(&task->thread, (address_auth() ? ADDRESS_KEYS : 0) |
					   (generic_auth() ? PR_PAC_APGAKEY : 0));
		return 0;
	}
	if (keys & ~ALL_KEYS)
		return -EINVAL;
	if ((keys & ADDRESS_KEYS) && !address_auth())
		return -EINVAL;
	if ((keys & PR_PAC_APGAKEY) && !generic_auth())
		return -EINVAL;
	choose_keys(&task->thread, keys);
	return 0;
}

long hosted_pac_set_enabled_keys(struct task_struct *task, unsigned long keys,
				 unsigned long enabled)
{
	struct thread_struct *thread = &task->thread;

	if (!address_auth())
		return -EINVAL;
	if ((keys & ~ADDRESS_KEYS) || (enabled & ~keys))
		return -EINVAL;
	thread->keys_enabled = (thread->keys_enabled & ~keys) | enabled;
	thread->keys_given = false;
	return 0;
}

long hosted_pac_get_enabled_keys(struct task_struct *task)
{
	if (!address_auth())
		return -EINVAL;
	return task->thread.keys_enabled;
}

/*
 * The status PR_SVE_SET_VL and PR_SVE_GET_VL return: the vector length, which a new program
 * has too, and whether a new program keeps that.
 */
static int sve_status(void)
{
	return hosted_sve_vl() | (current->thread.sve_inherit ? PR_SVE_VL_INHERIT : 0);
}

int hosted_sve_set_vl(unsigned long arg)
{
	unsigned long length = arg & PR_SVE_VL_LEN_MASK, flags = arg & ~length;

	if (!hosted_sve_vl())
		return -EINVAL;
	if (flags & ~(PR_SVE_VL_INHERIT | PR_SVE_SET_VL_ONEXEC))
		return -EINVAL;
	/* A length SVE can have: a multiple of 16 bytes, from SVE_VL_MIN to SVE_VL_MAX. */
	if (length % SVE_VQ_BYTES || length < SVE_VL_MIN || length > SVE_VL_MAX)
		return -EINVAL;
	/* Every length asked for is the one length the processor gives, now or on exec. */
	current->thread.sve_inherit = flags & PR_SVE_VL_INHERIT;
	return sve_status();
}

int hosted_sve_get_vl(void)
{
	if (!hosted_sve_vl())
		return -EINVAL;
	return sve_status();
}

static int tagged_addr_disabled;

long hosted_set_tagged_addr_ctrl(struct task_struct *task, unsigned long arg)
{
	if (arg & ~PR_TAGGED_ADDR_ENABLE)
		return -EINVAL;
	if ((arg & PR_TAGGED_ADDR_ENABLE) && tagged_addr_disabled)
		return -EINVAL;
	if (arg & PR_TAGGED_ADDR_ENABLE)
		set_tsk_thread_flag(task, TIF_TAGGED_ADDR);
	else
		clear_tsk_thread_flag(task, TIF_TAGGED_ADDR);
	return 0;
}

bool hosted_tagged_ok(void)
{
	return (current->flags & PF_KTHREAD) || test_thread_flag(TIF_TAGGED_ADDR);
}

void hosted_tagged_prepare(struct task_struct *task)
{
	struct thread_struct *thread = &task->thread;
	bool wanted = test_tsk_thread_flag(task, TIF_TAGGED_ADDR);

	if (!hosted_host->passes || !thread->guest || thread->tagged_given == wanted)
		return;
	thread->tagged_given = wanted;
	/*
	 * An administrator of the host may refuse programs this (its own abi.tagged_addr_disabled).
	 * This kernel still takes such addresses, and the host's kernel refuses those of the calls
	 * it carries out.
	 */
	if (!hosted_host->pass_tagged(thread->guest, wanted))
		pr_warn_once("hosted: the host's kernel takes no tagged addresses from programs\n");
}

long hosted_get_tagged_addr_ctrl(struct task_struct *task)
{
	return test_tsk_thread_flag(task, TIF_TAGGED_ADDR) ? PR_TAGGED_ADDR_ENABLE : 0;
}

long hosted_sys_personality(unsigned long wanted, unsigned long unused1, unsigned long unused2,
			    unsigned long unused3, unsigned long unused4, unsigned long unused5);

/* personality, the table's entry in place of sys_personality. */
long hosted_sys_personality(unsigned long wanted, unsigned long unused1, unsigned long unused2,
			    unsigned long unused3, unsigned long unused4, unsigned long unused5)
{
	if (personality((unsigned int)wanted) == PER_LINUX32)
		return -EINVAL;
	return ksys_personality((unsigned int)wanted);
}

#ifdef CONFIG_SYSCTL
/* /proc/sys/abi/tagged_addr_disabled, which an administrator writes 0 or 1 to. */
static const struct ctl_table tagged_addr_table[] = {
	{
		.procname	= "tagged_addr_disabled",
		.mode		= 0644,
		.data		= &tagged_addr_disabled,
		.maxlen		= sizeof(int),
		.proc_handler	= proc_dointvec_minmax,
		.extra1		= SYSCTL_ZERO,
		.extra2		= SYSCTL_ONE,
	},
};

static int __init hosted_tagged_addr_sysctl(void)
{
	if (!register_sysctl("abi", tagged_addr_table))
		return -EINVAL;
	return 0;
}
core_initcall(hosted_tagged_addr_sysctl);
#endif
