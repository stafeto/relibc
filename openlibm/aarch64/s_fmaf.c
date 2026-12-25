/*
 * fmaf on AArch64: the fused multiply-add instruction rounds once under the
 * current rounding mode and raises the exceptions of the exact result.
 *
 * Copyright (C) 2026 Sergey Subbotin <ssubbotin@gmail.com>
 * SPDX-License-Identifier: MIT
 */

#include "cdefs-compat.h"

#include <openlibm_math.h>

#include "math_private.h"

OLM_DLLEXPORT float
fmaf(float x, float y, float z)
{
	float result;

	__asm__ ("fmadd %s0, %s1, %s2, %s3"
	    : "=w" (result)
	    : "w" (x), "w" (y), "w" (z));
	return (result);
}
