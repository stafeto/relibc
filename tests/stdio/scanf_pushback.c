#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <wchar.h>

static FILE *temp(const char *data) {
    FILE *f = tmpfile();
    assert(f != NULL);
    assert(fwrite(data, strlen(data), 1, f) == 1);
    rewind(f);
    return f;
}

int main(void) {
    char a[100], b[100];
    int x, y, p[2];
    double u;
    FILE *f;

    /* A pipe cannot seek: the characters a conversion does not use stay. */
    assert(pipe(p) == 0);
    f = fdopen(p[0], "rb");
    assert(f != NULL);
    assert(write(p[1], "hello, world\n", 13) == 13);
    assert(fscanf(f, "%s %[own]", a, b) == 2);
    assert(strcmp(a, "hello,") == 0 && strcmp(b, "wo") == 0);
    assert(fgetc(f) == 'r');
    assert(write(p[1], " 0x12 0x34", 10) == 10);
    assert(fscanf(f, "ld %5i%2i", &x, &y) == 1);
    assert(x == 0x12);
    assert(fgetc(f) == '3');
    fclose(f);
    close(p[1]);

    f = temp("      42");
    x = y = -1;
    assert(fscanf(f, " %n%*d%n", &x, &y) == 0);
    assert(x == 6 && y == 8 && ftell(f) == 8 && feof(f));
    fclose(f);

    f = temp("[abc123]....x");
    assert(fscanf(f, "%10[^]]%n%10[].]%n", a, &x, b, &y) == 2);
    assert(strcmp(a, "[abc123") == 0 && strcmp(b, "]....") == 0);
    assert(x == 7 && y == 12 && ftell(f) == 12 && !feof(f));
    assert(fgetc(f) == 'x');
    fclose(f);

    f = temp("0x1p 12");
    x = y = -1;
    u = -1;
    assert(fscanf(f, "%lf%n %d", &u, &x, &y) == 0);
    assert(u == -1.0 && x == -1 && y == -1 && ftell(f) == 4 && !feof(f));
    assert(fgetc(f) == ' ');
    rewind(f);
    assert(fgetc(f) == '0' && fgetc(f) == 'x');
    assert(fscanf(f, "%lf%n%c %d", &u, &x, a, &y) == 3);
    assert(u == 1.0 && x == 1 && a[0] == 'p' && y == 12 && ftell(f) == 7 && feof(f));
    fclose(f);

    f = temp("0x.1p4    012");
    assert(fscanf(f, "%lf%n %i", &u, &x, &y) == 2);
    assert(u == 1.0 && x == 6 && y == 10 && ftell(f) == 13 && feof(f));
    fclose(f);

    f = temp("0xx");
    x = y = -1;
    assert(fscanf(f, "%x%n", &x, &y) == 0);
    assert(x == -1 && y == -1 && ftell(f) == 2 && !feof(f));
    fclose(f);

    /* A character put back with ungetc is read again, and stays put by a
       conversion that matches nothing. */
    f = tmpfile();
    assert(fprintf(f, "hello, world\n") == 13);
    assert(fseek(f, 0, SEEK_SET) == 0);
    assert(fgetc(f) == 'h' && ftell(f) == 1);
    assert(ungetc('x', f) == 'x' && ftell(f) == 0);
    assert(fscanf(f, "%[h]", a) == 0 && ftell(f) == 0);
    assert(fgetc(f) == 'x' && ftell(f) == 1);
    assert(fseek(f, 0, SEEK_SET) == 0);
    assert(fscanf(f, "%[x]", a) == 0);
    assert(ungetc('x', f) == 'x');
    assert(fgetc(f) == 'x' && fgetc(f) == 'h');
    fclose(f);

    /* Counts, wide characters and the number conversions of sscanf. */
    assert(sscanf("12 ab", "%d %n%s", &x, &y, a) == 2 && x == 12 && y == 3);
    assert(sscanf("-0x1A", "%i", &x) == 1 && x == -26);
    assert(sscanf("1e3", "%lf", &u) == 1 && u == 1000.0);
    assert(sscanf("abc", "%d", &x) == 0);
    assert(sscanf("", "%d", &x) == -1);
    assert(sscanf("5 %", "%d %%", &x) == 1);
    wchar_t w[10];
    assert(sscanf("h\xc3\xa9llo", "%ls", w) == 1 && w[1] == 0xe9 && w[5] == 0);
    assert(swscanf(L"7 caf\u00e9", L"%d %s", &x, a) == 2 && x == 7 && strcmp(a, "caf\xc3\xa9") == 0);
    return 0;
}
