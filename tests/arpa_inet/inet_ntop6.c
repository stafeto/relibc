#include <arpa/inet.h>
#include <assert.h>
#include <errno.h>
#include <string.h>

static void check(const char *text, const char *expected) {
    unsigned char addr[16];
    char buf[INET6_ADDRSTRLEN];
    assert(inet_pton(AF_INET6, text, addr) == 1);
    assert(inet_ntop(AF_INET6, addr, buf, sizeof buf) == buf);
    assert(strcmp(buf, expected) == 0);
    assert(inet_pton(AF_INET6, buf, addr) == 1);
}

int main(void) {
    check("::", "::");
    check("::1", "::1");
    check("1::", "1::");
    check("1:0:0:2:0:0:0:3", "1:0:0:2::3");
    check("a:b:0:0:c:d:e:f", "a:b::c:d:e:f");
    check("0:1:2:3:4:5:6:7", "0:1:2:3:4:5:6:7");
    check("::ffff:192.168.1.1", "::ffff:192.168.1.1");
    check("1:0:2:0:3:0:4:5", "1:0:2:0:3:0:4:5");
    /* Of two runs of the same length the first is the one left out. */
    check("0:0:89ab:cdef:cafe:0:0:beef", "::89ab:cdef:cafe:0:0:beef");
    unsigned char addr[16] = {0};
    char small[3];
    errno = 0;
    assert(inet_ntop(AF_INET6, addr, small, sizeof small) == NULL && errno == ENOSPC);
    assert(inet_ntop(AF_INET, "xxxx", small, 0) == NULL && errno == ENOSPC);
    return 0;
}
