# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
obj-y := census.o init.o fault.o host.o iter.o own.o pressure.o records.o refused.o space.o uaccess.o vmap.o
obj-$(CONFIG_HOSTED_X86_64) += maccess_x86_64.o places_x86_64.o
obj-$(CONFIG_HOSTED_ARM64) += maccess_arm64.o code_arm64.o
obj-$(CONFIG_HOSTED_TEST_MEMORY) += lists_test.o records_test.o report_test.o refused_test.o
obj-$(CONFIG_HOSTED_TEST_MEMORY) += small_test.o table_test.o end_test.o own_test.o iter_test.o move_test.o
ifdef CONFIG_HOSTED_TEST_SPENT
obj-$(CONFIG_HOSTED_TEST_MEMORY) += space_test.o
endif
obj-$(CONFIG_CROSS_MEMORY_ATTACH) += process_vm.o
obj-$(CONFIG_PAGE_REPORTING) += lists.o report.o small.o
obj-$(CONFIG_HOSTED_PROCESS_STATES) += state.o
