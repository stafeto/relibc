#include <assert.h>
#include <crypt.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

int main()
{
    // RFC 7914 section 12, in the form of libxcrypt
    char *expected_output = "$7$C6..../....SodiumChloride$kBGj9fHznVYFQMEn/qDCfrDevf9YDtcDdKvEqHJLV8D";
    char *result = crypt("pleaseletmein", "$7$C6..../....SodiumChloride");
    assert(strcmp(result, expected_output) == 0);

    // A stored hash gives itself again
    result = crypt("pleaseletmein", expected_output);
    assert(strcmp(result, expected_output) == 0);
    result = crypt("another password", expected_output);
    assert(strcmp(result, expected_output) != 0);

    // No salt
    result = crypt("pleaseletmein", "$7$C6..../....");
    assert(result != NULL);

    // Invalid encoded number for r
    result = crypt("pleaseletmein", "$7$C6.../....SodiumChloride");
    assert(result == NULL);

    // Invalid encoded number for p
    result = crypt("pleaseletmein", "$7$C6..../...SodiumChloride");
    assert(result == NULL);

    // Non-UTF-8 key should succeed (treated as raw bytes)
    char key[] = {(char)0xC0, (char)0x01, '\0'};
    result = crypt(key, "$5$saltsalt$");
    assert(result != NULL);

    // Non-UTF-8 setting should return NULL with errno=EINVAL
    char setting[] = {'$', '5', '$', (char)0xFE, (char)0xFF, '$', '\0'};
    errno = 0;
    result = crypt("password", setting);
    assert(result == NULL);
    assert(errno == EINVAL);

    return 0;
}
