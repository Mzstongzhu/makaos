/*
 * A minimal MAKAOS program.
 *
 * Built with `-nostdlib -static -no-pie` so it is an ET_EXEC linked at a fixed
 * address; the loader copies it there and calls the entry point.
 *
 * Build:
 *   gcc -nostdlib -static -no-pie -fno-stack-protector \
 *       -Wl,-Ttext=0x400000 -o hello.elf hello.c
 *
 * If gcc is unavailable the same file can be assembled by hand; see README.
 */

typedef unsigned long u64;

typedef struct {
    void (*print)(const char *s);
    void (*write)(const char *s);
    u64 (*ticks)(void);
    void (*sleep_ms)(u64 ms);
    u64 (*memory_bytes)(void);
    void (*clear)(void);
    void (*putc)(char c);
    u64 (*getc)(void);
} makaos_api;

static void print_num(const makaos_api *api, u64 v) {
    char buf[24];
    int i = 23;
    buf[i] = 0;
    if (v == 0) {
        api->print("0");
        return;
    }
    while (v > 0 && i > 0) {
        buf[--i] = '0' + (char)(v % 10);
        v /= 10;
    }
    api->print(&buf[i]);
}

int program_main(const makaos_api *api) {
    api->print("hello from a program running on MAKAOS");
    api->print("");

    api->print("usable memory: ");
    print_num(api, api->memory_bytes() / (1024 * 1024));
    api->print(" MB");

    api->print("timer ticks: ");
    print_num(api, api->ticks());

    api->sleep_ms(120);
    api->print("slept 120 ms");

    return 42;
}
