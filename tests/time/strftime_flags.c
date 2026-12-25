#include <assert.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static void check(const char *format, const struct tm *tm, const char *expected) {
    char buf[100];
    size_t n = strftime(buf, sizeof buf, format, tm);
    assert(n == strlen(expected));
    assert(strcmp(buf, expected) == 0);
}

int main(void) {
    setenv("TZ", "UTC0", 1);
    struct tm a = {.tm_sec = 45, .tm_min = 23, .tm_hour = 13, .tm_mday = 3,
                   .tm_year = 2016 - 1900, .tm_yday = 2};
    struct tm b = {.tm_sec = 53, .tm_min = 17, .tm_hour = 5, .tm_mday = 5,
                   .tm_year = 10009 - 1900, .tm_wday = 1, .tm_yday = 4};
    struct tm c = {.tm_hour = 12, .tm_mday = 23, .tm_mon = 1, .tm_year = -1900,
                   .tm_wday = 3, .tm_yday = 53};
    struct tm d = {.tm_mday = 1, .tm_year = -123 - 1900, .tm_wday = 1};
    struct tm e = {.tm_mday = 1, .tm_year = INT_MAX, .tm_wday = 3};
    check("%c", &a, "Sun Jan  3 13:23:45 2016");
    check("%c", &b, "Mon Jan  5 05:17:53 +10009");
    check("%c", &c, "Wed Feb 23 12:00:00 0000");
    check("%03C", &a, "020");
    check("%+3C", &a, "+20");
    check("%C", &b, "100");
    check("%01C", &c, "0");
    check("%012F", &a, "002016-01-03");
    check("%+10F", &a, "2016-01-03");
    check("%+11F", &a, "+2016-01-03");
    check("%F", &b, "+10009-01-05");
    check("%011F", &b, "10009-01-05");
    check("%06F", &c, "0-02-23");
    check("%010F", &c, "0000-02-23");
    check("%F", &d, "-123-01-01");
    check("%011F", &d, "-0123-01-01");
    check("%g", &b, "09");
    check("%+5G", &a, "+2015");
    check("%04G", &b, "10009");
    check("%s", &a, "1451827425");
    check("%s", &b, "253686748673");
    check("%y", &e, "47");
    check("%Y", &e, "+2147485547");
    check("%011Y", &e, "02147485547");
    check("%s", &e, "67768036160140800");
    check("%-d|%_d|%e|%0e", &a, "3| 3| 3|03");
    check("%Z|", &a, "|");
    check("%a %b", &(struct tm){.tm_wday = 9, .tm_mon = 12}, "? ?");
    return 0;
}
