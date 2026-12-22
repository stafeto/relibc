/*
 * The double and float names of the BSD and GNU interfaces that musl's
 * math.h declares: drem, finite, scalb, significand, exp10 and pow10.
 *
 * Copyright (C) 2026 Sergey Subbotin <ssubbotin@gmail.com>
 * SPDX-License-Identifier: MIT
 */

#include "cdefs-compat.h"

#include <float.h>
#include <openlibm_math.h>

#include "math_private.h"

/* drem is the IEEE remainder under its old name. */
OLM_DLLEXPORT double
drem(double x, double y)
{
	return (remainder(x, y));
}

OLM_DLLEXPORT float
dremf(float x, float y)
{
	return (remainderf(x, y));
}

/* finite is true for every value that is neither infinite nor NaN. */
OLM_DLLEXPORT int
finite(double x)
{
	return (isfinite(x) != 0);
}

OLM_DLLEXPORT int
finitef(float x)
{
	return (isfinite(x) != 0);
}

/*
 * scalb(x, n) is x * 2**n for an integral n. A NaN gives a NaN, an infinite
 * n gives x * n or x / -n, and a fractional n is an invalid operation. An
 * exponent beyond what any finite value can take is clamped before it is
 * converted to int.
 */
OLM_DLLEXPORT double
scalb(double x, double n)
{
	if (isnan(x) || isnan(n))
		return (x * n);
	if (!isfinite(n))
		return (n > 0 ? x * n : x / -n);
	if (rint(n) != n)
		return ((n - n) / (n - n));
	if (n > 65000.0)
		return (scalbn(x, 65000));
	if (n < -65000.0)
		return (scalbn(x, -65000));
	return (scalbn(x, (int)n));
}

OLM_DLLEXPORT float
scalbf(float x, float n)
{
	if (isnan(x) || isnan(n))
		return (x * n);
	if (!isfinite(n))
		return (n > 0 ? x * n : x / -n);
	if (rintf(n) != n)
		return ((n - n) / (n - n));
	if (n > 65000.0f)
		return (scalbnf(x, 65000));
	if (n < -65000.0f)
		return (scalbnf(x, -65000));
	return (scalbnf(x, (int)n));
}

/*
 * significand(x) is x scaled into [1, 2), with its sign. Zero, an infinity
 * and a NaN come back as they are.
 */
OLM_DLLEXPORT double
significand(double x)
{
	if (x == 0 || !isfinite(x))
		return (x);
	return (scalbn(x, -ilogb(x)));
}

OLM_DLLEXPORT float
significandf(float x)
{
	if (x == 0 || !isfinite(x))
		return (x);
	return (scalbnf(x, -ilogbf(x)));
}

/*
 * exp10(x) is 10**x. Powers of ten up to 10**22 are exact in a double, so
 * an integral x in that range reads them from a table; the rest is pow.
 */
static const double exact_tens[] = {
	1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11,
	1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22
};

OLM_DLLEXPORT double
exp10(double x)
{
	if (isnan(x))
		return (x);
	if (x >= 0 && x <= 22 && (double)(int)x == x)
		return (exact_tens[(int)x]);
	return (pow(10.0, x));
}

/* A float result rounds the double one, which carries 29 more bits. */
OLM_DLLEXPORT float
exp10f(float x)
{
	if (isnan(x))
		return (x);
	return ((float)pow(10.0, (double)x));
}

OLM_DLLEXPORT double
pow10(double x)
{
	return (exp10(x));
}

OLM_DLLEXPORT float
pow10f(float x)
{
	return (exp10f(x));
}
