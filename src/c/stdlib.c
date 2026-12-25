typedef void *locale_t;

double relibc_ldtod(const long double* val) {
    return (double)(*val);
}

void relibc_dtold(double val, long double* out) {
    *out = (long double)val;
}
