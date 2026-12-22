/*
 * fma on AArch64: the fused multiply-add instruction rounds once under the
 * current rounding mode and raises the exceptions of the exact result.
 *
 * Copyright (C) 2026 Sergey Subbotin <ssubbotin@gmail.com>
 * SPDX-License-Identifier: MIT
 */

#include "cdefs-compat.h"

#include <openlibm_math.h>

#include "math_private.h"

OLM_DLLEXPORT double
fma(double x, double y, double z)
{
	double result;

	__asm__ ("fmadd %d0, %d1, %d2, %d3"
	    : "=w" (result)
	    : "w" (x), "w" (y), "w" (z));
	return (result);
}
