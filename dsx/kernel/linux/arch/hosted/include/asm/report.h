/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_REPORT_H
#define _ASM_HOSTED_REPORT_H

#include <linux/types.h>

/*
 * For the test of mm/report.c, in a kernel with CONFIG_HOSTED_TEST_MEMORY: the first report of
 * 64 MiB or more keeps its blocks until an allocation waits for them, or until the test lets it
 * go.
 */
bool hosted_report_test_holding(unsigned long timeout);
long hosted_report_test_held(void);
bool hosted_report_test_waited(void);
void hosted_report_test_release(void);

#endif
