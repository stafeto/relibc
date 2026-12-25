/*
 * exp10l and pow10l: 10**x in long double.
 *
 * Copyright (C) 2026 Sergey Subbotin <ssubbotin@gmail.com>
 * SPDX-License-Identifier: MIT
 */

#include "cdefs-compat.h"

#include <openlibm_math.h>

#include "math_private.h"

OLM_DLLEXPORT long double
exp10l(long double x)
{
	if (isnan(x))
		return (x);
	return (powl(10.0L, x));
}

OLM_DLLEXPORT long double
pow10l(long double x)
{
	return (exp10l(x));
}
