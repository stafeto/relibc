#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    char *s = NULL;
    size_t l = 0;
    FILE *f = open_memstream(&s, &l);
    assert(f != NULL);
    assert(fseek(f, 1, SEEK_CUR) >= 0);
    assert(putc('q', f) == 'q');
    assert(fflush(f) == 0);
    assert(l == 2 && memcmp(s, "\0q", 3) == 0);
    errno = 0;
    assert(fseek(f, -3, SEEK_CUR) == -1 && errno == EINVAL);
    assert(ftell(f) == 2);
    assert(fseek(f, -2, SEEK_CUR) >= 0);
    assert(putc('e', f) == 'e');
    assert(fflush(f) == 0);
    /* The data after the position stays, and the size is the position. */
    assert(strcmp(s, "eq") == 0 && l == 1);
    fclose(f);
    free(s);
    return 0;
}
