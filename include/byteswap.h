/* <byteswap.h>: the byte order of 16, 32 and 64 bit words turned around, as the C libraries
 * of Linux and the BSDs name it. */

#ifndef _RELIBC_BYTESWAP_H
#define _RELIBC_BYTESWAP_H

#include <stdint.h>

#define bswap_16(x) __builtin_bswap16(x)
#define bswap_32(x) __builtin_bswap32(x)
#define bswap_64(x) __builtin_bswap64(x)

#endif /* _RELIBC_BYTESWAP_H */
