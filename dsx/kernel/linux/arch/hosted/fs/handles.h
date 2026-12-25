/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * Files of hosted_data by their handles (handles.c).
 */
#ifndef _HOSTED_HANDLES_H
#define _HOSTED_HANDLES_H

struct export_operations;

/* A file is found by its handle as ext4 finds its own, and so is the folder that a folder is in. */
extern const struct export_operations data_handles;

#endif
