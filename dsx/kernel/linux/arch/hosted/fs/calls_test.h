/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _HOSTED_CALLS_TEST_H
#define _HOSTED_CALLS_TEST_H

/*
 * Whether a file of /data that was cut and grows again waits for ext4's journal first, as it once did: a
 * program has it so to compare the two on one computer (calls_test.c). Never in a kernel for users.
 */
bool data_test_waits(void);

#endif
