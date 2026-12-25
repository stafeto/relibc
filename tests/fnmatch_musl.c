#include <assert.h>
#include <fnmatch.h>

int main(void) {
    /* With FNM_NOESCAPE a backslash matches itself. */
    assert(fnmatch("a\\*.c", "a*.c", FNM_NOESCAPE) == FNM_NOMATCH);
    assert(fnmatch("a\\*.c", "a\\x.c", FNM_NOESCAPE) == 0);
    assert(fnmatch("a\\*.c", "ax.c", 0) == FNM_NOMATCH);
    assert(fnmatch("a\\*.c", "a*.c", 0) == 0);
    assert(fnmatch("\\", "\\", 0) == 0);
    assert(fnmatch("\\/", "/", FNM_PATHNAME) == 0);
    /* A backslash is an ordinary character in a bracket expression. */
    assert(fnmatch("[[?*\\]", "\\", 0) == 0);
    assert(fnmatch("[]?*\\]", "]", 0) == 0);
    assert(fnmatch("[!]a-]", "b", 0) == 0);
    assert(fnmatch("[]-_]", "^", 0) == 0);
    assert(fnmatch("*[[:alpha:]]/*[[:alnum:]]", "a/b", FNM_PATHNAME) == 0);
    assert(fnmatch("[[a]/b", "[/b", 0) == 0);
    assert(fnmatch("*LIB*", "lib", FNM_PERIOD) == FNM_NOMATCH);
    assert(fnmatch("a[!A-C]", "ab", FNM_CASEFOLD) == 0);
    assert(fnmatch("[!A-C]", "b", FNM_CASEFOLD) == FNM_NOMATCH);
    return 0;
}
