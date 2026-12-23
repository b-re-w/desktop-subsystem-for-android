# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
obj-y := init.o fault.o host.o own.o pressure.o records.o space.o uaccess.o
ifdef CONFIG_HOSTED_WASM
# The kernel's memory is one run of bytes: nothing is mapped in it, and nothing in it faults.
obj-y += maccess_wasm.o vmalloc_wasm.o
else
obj-y += vmap.o
obj-$(CONFIG_HOSTED_X86_64) += maccess_x86_64.o
obj-$(CONFIG_HOSTED_ARM64) += maccess_arm64.o
endif
obj-$(CONFIG_HOSTED_ARM64) += code_arm64.o
obj-$(CONFIG_HOSTED_TEST_MEMORY) += records_test.o report_test.o
obj-$(CONFIG_PAGE_REPORTING) += report.o
