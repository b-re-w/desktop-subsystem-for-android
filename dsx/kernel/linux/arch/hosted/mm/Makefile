# SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
obj-y := census.o init.o fault.o host.o own.o pressure.o records.o refused.o space.o uaccess.o vmap.o
obj-$(CONFIG_HOSTED_X86_64) += maccess_x86_64.o places_x86_64.o
obj-$(CONFIG_HOSTED_ARM64) += maccess_arm64.o code_arm64.o
obj-$(CONFIG_HOSTED_TEST_MEMORY) += away_test.o folio_test.o lists_test.o records_test.o report_test.o
obj-$(CONFIG_HOSTED_TEST_MEMORY) += refused_test.o small_test.o stacks_test.o shortage_test.o table_test.o
obj-$(CONFIG_HOSTED_TEST_MEMORY) += end_test.o move_test.o
obj-$(CONFIG_CROSS_MEMORY_ATTACH) += process_vm.o
obj-$(CONFIG_PAGE_REPORTING) += away.o let_go.o lists.o report.o shortage.o small.o stacks.o
obj-$(CONFIG_HOSTED_PROCESS_STATES) += state.o
