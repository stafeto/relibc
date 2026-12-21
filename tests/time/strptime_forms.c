#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static struct tm parse(const char *s, const char *f) {
    struct tm tm;
    memset(&tm, 0, sizeof tm);
    const char *r = strptime(s, f, &tm);
    assert(r != NULL && *r == '\0');
    return tm;
}

int main(void) {
    setenv("TZ", "UTC0", 1);
    struct tm tm = parse("20:57:8", "%R:%S");
    assert(tm.tm_hour == 20 && tm.tm_min == 57 && tm.tm_sec == 8);
    tm = parse("20:57:08", "%H : %M  :  %S");
    assert(tm.tm_hour == 20 && tm.tm_min == 57 && tm.tm_sec == 8);
    tm = parse("foo20bar57qux08      ", "foo %Hbar %M qux%S ");
    assert(tm.tm_hour == 20 && tm.tm_sec == 8);
    tm = parse("10.7.56 in 18th", "%d.%m.%y in %C th");
    assert(tm.tm_year == 1856 - 1900 && tm.tm_mon == 6 && tm.tm_mday == 10);
    tm = parse("08/25/91", "%D");
    assert(tm.tm_year == 91 && tm.tm_mon == 7 && tm.tm_mday == 25);
    tm = parse("21.10.15", "%d.%m.%y");
    assert(tm.tm_year == 115);
    tm = parse("1856-07-10", "%F");
    assert(tm.tm_year == 1856 - 1900);
    tm = parse("683078400", "%s");
    assert(tm.tm_year == 91 && tm.tm_mon == 7 && tm.tm_mday == 25 && tm.tm_hour == 0);
    tm = parse("01:23:45 PM", "%r");
    assert(tm.tm_hour == 13 && tm.tm_min == 23 && tm.tm_sec == 45);
    tm = parse("+0200", "%z");
    assert(tm.tm_gmtoff == 7200);
    tm = parse("-0530", "%z");
    assert(tm.tm_gmtoff == -19800);
    tm = parse("-06", "%z");
    assert(tm.tm_gmtoff == -21600);
    tm = parse("Mon Oct 31 11:19:57 2016", "%c");
    assert(tm.tm_year == 116 && tm.tm_mon == 9 && tm.tm_mday == 31 && tm.tm_wday == 1);
    struct tm bad = {0};
    assert(strptime("25:00", "%H:%M", &bad) == NULL);
    assert(strptime("12", "%H:%M", &bad) == NULL);
    return 0;
}
