/* SPDX-License-Identifier: Apache-2.0 */
/*
 * The kernel's serial line is the host process's output. This is what the rest of the kernel
 * asks of pexpert/i386/pe_serial.c, which drives the serial ports of a PC.
 */
#include <mach/mach_types.h>
#include <kern/misc_protos.h>
#include <pexpert/pexpert.h>
#include <pexpert/protos.h>
#include <string.h>

#include <hosted/host_table.h>
#include <hosted/hosted.h>
#include <hosted/hosted_door.h>

extern int serial_init(void);
extern void serial_putc(char c);
extern void serial_putc_options(char c, bool poll);
extern int serial_getc(void);

const struct hosted_host *hosted_table;

int
serial_init(void)
{
	return hosted_table != NULL;
}

void
serial_putc(char c)
{
	/* The callers put one after each newline, for a terminal. The host's output is text. */
	if (c != '\r') {
		hosted_table->print(&c, 1);
	}
}

void
serial_putc_options(char c, __unused bool poll)
{
	serial_putc(c);
}

int
serial_getc(void)
{
	char c;

	return hosted_table->input(&c, 1) == 1 ? (unsigned char)c : -1;
}

void
lpss_uart_enable(__unused boolean_t on_off)
{
}

void
hosted_print(const char *text)
{
	hosted_table->print(text, strlen(text));
}

void
hosted_not_yet(const char *what)
{
	hosted_ending();
	hosted_print("dsx: not written yet: ");
	hosted_print(what);
	hosted_print("\n");
	hosted_end(HOSTED_EXIT_NOT_YET);
}

void
hosted_panic(const char *format, va_list *arguments)
{
	hosted_ending();
	hosted_print("panic: ");
	_doprnt(format, arguments, serial_putc, 16);
	hosted_print("\n");
	hosted_programs_report();
	hosted_end(HOSTED_EXIT_PANIC);
}
