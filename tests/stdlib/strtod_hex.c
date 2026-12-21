#include <assert.h>
#include <errno.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    char *end;
    assert(strtod("0x1.111111111111281", &end) == 0x1.1111111111113p0);
    assert(*end == '\0');
    assert(strtod("0x1.11111111111111", NULL) == 0x1.1111111111111p0);
    assert(strtod("0xE2EEA4DAbcfEp-1091", NULL) == 0x0.000007177526dp-1022);
    assert(strtof("0x1.000001p0", NULL) == 1.0f);
    assert(strtof("0x1.000003p0", NULL) == 0x1.000004p0f);
    assert(strtold("0x1.111111111111111111111111111281", NULL) == 0x1.1111111111111111111111111113p0L);
    assert(strtold("0x1.11111111111111111111111111111", NULL) == 0x1.1111111111111111111111111111p0L);
    assert(strtod("0x1p", &end) == 1.0 && strcmp(end, "p") == 0);
    assert(strtod("0x", &end) == 0.0 && strcmp(end, "x") == 0);
    assert(strtod("1e+", &end) == 1.0 && strcmp(end, "e+") == 0);
    assert(signbit(strtod("-0x1p-1100", NULL)));
    errno = 0;
    assert(strtod("-abc", &end) == 0.0 && strcmp(end, "-abc") == 0 && errno == 0);
    assert(strtold("x", &end) == 0.0L && errno == 0);
    assert(isinf(strtod("1e+1000000", NULL)) && errno == ERANGE);
    assert(isinf(strtod("-INFINITY", &end)) && *end == '\0');
    assert(isnan(strtod("nan(abc_1)x", &end)) && strcmp(end, "x") == 0);
    return 0;
}
