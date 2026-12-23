/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef HOSTED_SECURITY_SU_GUARD_H
#define HOSTED_SECURITY_SU_GUARD_H

/*
 * Carries out the commands in text, one in each line, as one change (su_guard.c names them). The
 * text is taken apart. When it returns, every program that looks for a su gets the new answer.
 */
int su_guard_obey(char *text);

#endif
