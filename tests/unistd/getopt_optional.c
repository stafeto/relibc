#include <stdio.h>
#include <unistd.h>

static void run(int argc, char **argv, const char *opts)
{
    int c;
    optind = 1;
    while ((c = getopt(argc, argv, opts)) != -1) {
        printf("%c %s\n", c, optarg ? optarg : "(null)");
    }
    printf("optind %d\n", optind);
}

int main(void)
{
    // "i::" takes only an argument written in the same word.
    char *a[] = {"p", "-e", "x", "-i", "input", NULL};
    run(5, a, "i::e:");
    char *b[] = {"p", "-ifoo", "-e", NULL};
    run(3, b, "i::e::");
    char *c[] = {"p", "-nibar", "file", NULL};
    run(3, c, "ni::");
    // A leading + is the POSIX mode and a leading : silences the messages.
    char *d[] = {"p", "-i", "-e", "v", NULL};
    run(4, d, "+:i::e:");
    return 0;
}
