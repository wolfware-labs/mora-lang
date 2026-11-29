/* `cargo xtask runtime --test` links this against each runtime variant: the
   program recurses until its stack runs out, which the runtime reports as a
   panic (§13.10). */

#include <stdint.h>

/* Each call waits for the next one, and the frame is volatile, so no
   compiler turns the recursion into a loop or drops the frame. */
static int32_t deeper(int32_t depth) {
    volatile char frame[256];
    frame[0] = (char)depth;
    return deeper(depth + 1) + frame[0];
}

int32_t __mora_main(void) {
    return deeper(0);
}
