#include <regex.h>
#include <stdio.h>

int main(void)
{
    regex_t re;
    regmatch_t m[1];

    // BusyBox awk: gsub(/\<b*/, "", "abc") searches on from offset 1.
    if (regcomp(&re, "\\<b*", 0)) {
        return 1;
    }
    m[0].rm_so = 0;
    m[0].rm_eo = 3;
    printf("from 0: %d", regexec(&re, "abc", 1, m, REG_STARTEND));
    printf(" %d-%d\n", (int)m[0].rm_so, (int)m[0].rm_eo);
    m[0].rm_so = 1;
    m[0].rm_eo = 3;
    printf("from 1: %d\n", regexec(&re, "abc", 1, m, REG_STARTEND | REG_NOTBOL));
    regfree(&re);

    // The search stops at rm_eo.
    if (regcomp(&re, "c*$", 0)) {
        return 1;
    }
    m[0].rm_so = 0;
    m[0].rm_eo = 2;
    printf("to 2: %d", regexec(&re, "abcc", 1, m, REG_STARTEND));
    printf(" %d-%d\n", (int)m[0].rm_so, (int)m[0].rm_eo);
    regfree(&re);
    return 0;
}
