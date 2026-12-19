/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_RECORDS_H
#define _ASM_HOSTED_RECORDS_H

struct page;

unsigned long hosted_records_give_back(struct page *page, unsigned int order);
void hosted_records_ready(struct page *page, unsigned int order);

#endif
