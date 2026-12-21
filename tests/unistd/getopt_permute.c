#include <getopt.h>
#include <stdio.h>

static void run(int argc, char **argv, const char *opts)
{
    static const struct option longs[] = {{"verbose", 0, 0, 'v'}, {"file", 1, 0, 'f'}, {0, 0, 0, 0}};
    int c;
    optind = 0;
    while ((c = getopt_long(argc, argv, opts, longs, NULL)) != -1) {
        printf("%c %s\n", c, optarg ? optarg : "(null)");
    }
    printf("optind %d:", optind);
    for (int i = 0; i < argc; i++) {
        printf(" %s", argv[i]);
    }
    printf("\n");
}

int main(void)
{
    // Options after operands are found, and the operands end up behind them.
    char *a[] = {"p", "1,2d", "-i", "input", NULL};
    run(4, a, "i::");
    char *b[] = {"p", "x", "-e", "script", "y", "-n", "z", NULL};
    run(7, b, "e:n");
    char *c[] = {"p", "x", "-ne", "script", "y", NULL};
    run(5, c, "e:n");
    char *d[] = {"p", "x", "--file", "f", "y", "--verbose", NULL};
    run(6, d, "vf:");
    char *e[] = {"p", "x", "--", "-n", NULL};
    run(4, e, "n");
    // A leading + stops at the first operand.
    char *f[] = {"p", "x", "-n", NULL};
    run(3, f, "+n");
    return 0;
}
