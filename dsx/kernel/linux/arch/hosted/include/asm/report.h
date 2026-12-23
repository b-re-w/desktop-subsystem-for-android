/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_REPORT_H
#define _ASM_HOSTED_REPORT_H

#include <linux/types.h>

/* Has the free pages that the processors keep for themselves join the rest (mm/lists.c). */
void hosted_lists_give_back(void);

/*
 * Has the free blocks that wait to be given back go to the host now (mm/report.c). False when none
 * does. hosted_room_came() says when some went.
 */
#ifdef CONFIG_PAGE_REPORTING
bool hosted_report_now(void);
#else
static inline bool hosted_report_now(void)
{
	return false;
}
#endif

/*
 * For the test of mm/report.c, in a kernel with CONFIG_HOSTED_TEST_MEMORY: the first report of
 * 64 MiB or more keeps its blocks until an allocation waits for them, or until the test lets it
 * go.
 */
bool hosted_report_test_holding(unsigned long timeout);
long hosted_report_test_held(void);
bool hosted_report_test_waited(void);
void hosted_report_test_release(void);
/* How many free pages the processors keep, and how many one refill for each brings. */
unsigned long hosted_lists_test_hold(unsigned long *refill);

#endif
