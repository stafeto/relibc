#include <regex.h>
#include <stdio.h>

static void show(const char *pat, int cflags, const char *in, int eflags)
{
    regex_t re;
    regmatch_t m[2];
    if (regcomp(&re, pat, cflags)) {
        printf("%s: compile error\n", pat);
        return;
    }
    if (regexec(&re, in, 2, m, eflags)) {
        printf("%s on %s: no match\n", pat, in);
    } else {
        printf("%s on %s: %d-%d\n", pat, in, (int)m[0].rm_so, (int)m[0].rm_eo);
    }
    regfree(&re);
}

int main(void)
{
    // The match is the leftmost one and the longest of those.
    show("[^/]*$", 0, "/var/test", 0);
    show("e*$", 0, "tee", 0);
    show("[a-z]*$", REG_EXTENDED, "ab cd", 0);
    // An empty pattern and an empty alternative match the empty string.
    show("", 0, "test", 0);
    show("a|", REG_EXTENDED, "test", 0);
    show("()", REG_EXTENDED, "test", 0);
    show("(x|)l", REG_EXTENDED, "lib", 0);
    show("x(a|)", REG_EXTENDED, "xb", 0);
    show("(a|)*b", REG_EXTENDED, "aab", 0);
    // BusyBox sed: the second pass of s,\(^/\|\),>&<,g sees "/lib" with NOTBOL.
    show("\\(^/\\|\\)[^/][^/]*", 0, "/usr/lib", 0);
    show("\\(^/\\|\\)[^/][^/]*", 0, "/lib", REG_NOTBOL);
    return 0;
}
