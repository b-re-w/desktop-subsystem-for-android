// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// The display a task's frame is posted to says whether the frame may be read.
//
// Each task has a display of its own (1 to DSX_MAX_TASK_DISPLAYS), and the guest's hwcomposer
// posts the task's frames to it. A frame that is known to hold no secure layer (a window with
// FLAG_SECURE, a secure surface) goes to that display with DSX_DISPLAY_NO_SECURE_LAYER added, any
// other frame to the plain one. The word so travels with the frame itself, in the stream that
// carries it, and no message beside it can come too early or too late. A frame nobody spoke for
// counts as secure.
//
// The host shows both alike. Only a picture of the window that is not taken from its own menu
// (the local API's TakeScreenshot) looks at the word, and is black without it.

#pragma once

#define DSX_MAX_TASK_DISPLAYS 63u
#define DSX_DISPLAY_NO_SECURE_LAYER 64u

// The task's display, whatever its frame holds.
#define DSX_TASK_DISPLAY(display_id) ((display_id) & DSX_MAX_TASK_DISPLAYS)
