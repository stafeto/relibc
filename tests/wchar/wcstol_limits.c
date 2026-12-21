#include <assert.h>
#include <errno.h>
#include <limits.h>
#include <wchar.h>

int main(void) {
    wchar_t *s, *c;
    errno = 0;
    assert(wcstol(s = L"9223372036854775808", &c, 0) == LONG_MAX);
    assert(c - s == 19 && errno == ERANGE);
    errno = 0;
    assert(wcstol(s = L"-9223372036854775809", &c, 0) == LONG_MIN);
    assert(c - s == 20 && errno == ERANGE);
    errno = 0;
    assert(wcstol(s = L"-9223372036854775808", &c, 0) == LONG_MIN);
    assert(c - s == 20 && errno == 0);
    errno = 0;
    assert(wcstoul(s = L"18446744073709551616", &c, 0) == ULONG_MAX);
    assert(c - s == 20 && errno == ERANGE);
    errno = 0;
    assert(wcstoul(s = L"-2", &c, 0) == -2UL);
    assert(c - s == 2 && errno == 0);
    assert(wcstoul(s = L"-9223372036854775809", &c, 0) == -9223372036854775809UL);
    assert(wcstol(L"z", 0, 36) == 35);
    assert(wcstol(s = L"0xz", &c, 16) == 0);
    assert(c - s == 1);
    assert(wcstol(s = L"0x1234", &c, 16) == 0x1234);
    assert(c - s == 6);
    c = NULL;
    errno = 0;
    assert(wcstol(s = L"123", &c, 37) == 0);
    assert(c - s == 0 && errno == EINVAL);
    assert(wcstod(L"0x1.8p1", &c) == 3.0);
    return 0;
}
