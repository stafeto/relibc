#include <stdio.h>

int main(void)
{
    // od -f prints 6.3077975e-33 with %15.7e.
    printf("[%15.7e]\n", 6.3077975e-33);
    printf("[%.3e] [%e] [%.2e]\n", 1e-20, 2.5e-300, 4.9e-324);
    printf("[%e] [%e]\n", 0.0, -1.5e-10);
    printf("[%g] [%g]\n", 1e-20, 3e-310);
    return 0;
}
