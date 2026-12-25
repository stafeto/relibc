#include <assert.h>
#include <string.h>
#include <wordexp.h>

static void expect(const char *text, int flags, int ret, const char *first) {
    wordexp_t we;
    int r = wordexp(text, &we, flags);
    assert(r == ret);
    if (r == 0) {
        assert(we.we_wordc == 1 && strcmp(we.we_wordv[0], first) == 0);
        wordfree(&we);
    }
}

int main(void) {
    expect("$((3*4))", 0, 0, "12");
    expect("$((1+2*3))", 0, 0, "7");
    expect("x$((2*8))y", 0, 0, "x16y");
    expect("$(((1+2)*3))", 0, 0, "9");
    expect("$((10%3))", 0, 0, "1");
    expect("$((-5+3))", 0, 0, "-2");
    expect("$((1+1))", WRDE_NOCMD, 0, "2");
    expect("$(($((1+2))+3))", WRDE_NOCMD, 0, "6");
    /* A subshell is a command substitution, an arithmetic expansion is not. */
    expect("$((echo foo) )", WRDE_NOCMD, WRDE_CMDSUB, "");
    expect("$(echo x)", WRDE_NOCMD, WRDE_CMDSUB, "");
    expect("`echo x`", WRDE_NOCMD, WRDE_CMDSUB, "");
    /* Stray parentheses are a syntax error for the shell, bad characters
       when the shell may not run. */
    expect("(", 0, WRDE_SYNTAX, "");
    expect(")", 0, WRDE_SYNTAX, "");
    expect("(", WRDE_NOCMD, WRDE_BADCHAR, "");
    expect("a|b", WRDE_NOCMD, WRDE_BADCHAR, "");
    
    expect("$(case x in x) echo y ;; esac)", 0, 0, "y");
    return 0;
}
