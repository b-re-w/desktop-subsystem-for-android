/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_RECORDS_H
#define _ASM_HOSTED_RECORDS_H

struct page;

int hosted_records_start(unsigned long pages);
int hosted_records_later(unsigned long start, unsigned long end);
void hosted_records_commit(unsigned long pfn, unsigned long count);
void hosted_records_unused_told(void);
void hosted_records_put_back(struct page *page);
long hosted_records_give_back(struct page *page, unsigned int order);
unsigned long hosted_records_there(void);
void hosted_records_ready(struct page *page, unsigned int order);
void hosted_records_isolate(struct page *page, unsigned int order);
unsigned long hosted_records_test_missing(void);

/* The bytes of the tables the kernel made at its start for all its memory. Gone after it. */
extern unsigned long hosted_tables_size;

#endif
