#include <assert.h>
#include <stdio.h>
#include <string.h>

static void check(const char *format, int value, const char *expected) {
    char buf[40];
    int n = snprintf(buf, sizeof buf, format, value);
    assert(n == (int)strlen(expected));
    assert(strcmp(buf, expected) == 0);
}

int main(void) {
    /* The plus sign wins over the space; a minus wins over the zero. */
    check("%+- 5d", 12, "+12  ");
    check("%+ d", 12, "+12");
    check("%- 5d", 12, " 12  ");
    check("%0-5d", 12, "12   ");
    check("%-05d", 12, "12   ");
    check("%04d", 12, "0012");
    check("%+.0d", 0, "+");
    check("% .0d", 0, " ");
    /* An integer with a precision takes no zero padding. */
    check("%2.0u", 0, "  ");
    check("%02.0u", 0, "  ");
    check("%02.0d", 0, "  ");
    check("%#04.0o", 1, "  01");
    check("%#04o", 1, "0001");
    check("%04.1o", 1, "   1");
    return 0;
}
