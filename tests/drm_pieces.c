/* What a real kernel says to pieces of a graphics buffer, for crates/ferestre-vram (`Caller::map_pieces`): that they
 * can be put back by mapping the buffer from its start elsewhere and moving the piece. It gives the card no work, so any
 * card will do that has a driver.
 *
 *     gcc -O2 -Wall -Wextra -o drm_pieces tests/drm_pieces.c && ./drm_pieces /dev/dri/renderD128 [PIECES]
 *
 * With Intel's driver use the render node, and with others (virtual machines: vgem, qxl, bochs, virtio) the first one, card0, for they
 * give a buffer without rights there. Not card0 of a desktop that somebody uses.
 *
 * Whether a piece from the middle is refused depends on the driver. AMD's uses the kernel's drm_gem_mmap, which refuses it, as do
 * qxl, xe and most others; Intel's i915 has one of its own, which takes it. qxl is nearest to AMD's: both have their memory from
 * the kernel's TTM. Those that have it from drm_gem_shmem_helper.c (vgem, vkms, bochs, virtio) show the wrong part of a buffer in
 * any piece, also in one of a program that has taken a mapping apart: that is so without a suspend too. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define PAGE 4096ul
#define UNIT (4 * PAGE)
#define RW (PROT_READ | PROT_WRITE)
#define DIE(...) do { printf("BAD " __VA_ARGS__); printf(" (%s)\n", strerror(errno)); exit(1); } while (0)
#define EMPTY (MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE)
static int card;
static char name[64];

struct buffer { uint32_t handle; uint64_t size, at; uint64_t *map; };
static struct buffer make(uint64_t size) {
    struct buffer it = {.size = size};
    struct { uint64_t size; uint32_t handle, pad; } intel = {size, 0, 0};
    if (!ioctl(card, _IOWR('d', 0x5b, intel), &intel)) {
        struct { uint32_t handle, pad; uint64_t offset, flags, more; } place = {intel.handle, 0, 0, 2, 0};
        if (ioctl(card, _IOWR('d', 0x64, place), &place)) DIE("no place for a buffer");
        it.handle = intel.handle, it.at = place.offset;
    } else {
        struct { uint32_t height, width, bpp, flags, handle, pitch; uint64_t size; } plain = {size / PAGE, 1024, 32, 0, 0, 0, 0};
        if (ioctl(card, _IOWR('d', 0xb2, plain), &plain) || plain.size != size) DIE("no buffer");
        struct { uint32_t handle, pad; uint64_t offset; } place = {plain.handle, 0, 0};
        if (ioctl(card, _IOWR('d', 0xb3, place), &place)) DIE("no place for a buffer");
        it.handle = plain.handle, it.at = place.offset;
    }
    it.map = mmap(0, size, RW, MAP_SHARED, card, it.at);
    if (it.map == MAP_FAILED) DIE("a buffer cannot be mapped");
    for (uint64_t i = 0; i < size / 8; i++) it.map[i] = it.handle * 1000003ull + i;
    return it;
}
static const char *says(void *got) {
    if (got != MAP_FAILED) return munmap(got, UNIT), "taken";
    return errno == EINVAL ? "EINVAL" : strerror(errno);
}
static double now(void) {
    struct timespec it;
    clock_gettime(CLOCK_MONOTONIC, &it);
    return it.tv_sec + it.tv_nsec / 1e9;
}
/* All mappings of buffers: where, what may be done, and from where. */
static char *lines(int *count) {
    static char line[512];
    FILE *maps = fopen("/proc/self/maps", "r");
    char *all = NULL;
    size_t size = 0;
    FILE *to = open_memstream(&all, &size);
    *count = 0;
    while (fgets(line, sizeof line, maps)) if (strstr(line, "s ") && (strstr(line, "/dev/dri/") || strstr(line, "i915") || strstr(line, "gem"))) {
        fputs(line, to);
        ++*count;
    }
    fclose(maps);
    fclose(to);
    return all;
}
/* What the kernel says of the mapping at `at`. */
static void flags_of(void *at, char *to) {
    char line[512], start[32];
    snprintf(start, sizeof start, "%lx-", (uintptr_t)at);
    FILE *all = fopen("/proc/self/smaps", "r");
    int is_it = 0;
    *to = 0;
    while (fgets(line, sizeof line, all)) {
        if (!strncmp(line, start, strlen(start))) is_it = 1;
        else if (is_it && !strncmp(line, "VmFlags:", 8)) { strcpy(to, line + 9); to[strcspn(to, "\n")] = 0; break; }
    }
    fclose(all);
}

struct piece { char *at; struct buffer *of; uint64_t offset, size; int access; };
/* Whether each shows its part of its buffer. */
static int are_right(struct piece *all, int count) {
    for (int i = 0; i < count; i++) {
        uint64_t *at = (void *)all[i].at, *there = all[i].of->map + all[i].offset / 8;
        for (uint64_t word = 0; word < all[i].size / 8; word += 511) if (at[word] != there[word]) return 0;
    }
    return 1;
}

int main(int count, char **args) {
    if (count < 2) return 2;
    int many = count > 2 ? atoi(args[2]) : 74000;
    setvbuf(stdout, NULL, _IOLBF, 0);
    if ((card = open(args[1], O_RDWR | O_CLOEXEC)) < 0) DIE("cannot open %s", args[1]);
    struct { int major, minor, patch; uint64_t len; char *name; uint64_t date_len; char *date; uint64_t about_len; char *about; } version =
        {.len = sizeof name - 1, .name = name};
    ioctl(card, _IOWR('d', 0, version), &version);
    printf("driver %s\n", name);

    enum { BUFFERS = 64, UNITS = 16 };
    struct buffer *b = calloc(BUFFERS, sizeof *b);
    for (int i = 0; i < BUFFERS; i++) b[i] = make(UNITS * UNIT);

    printf("from the middle: %s\n", says(mmap(0, UNIT, RW, MAP_SHARED, card, b[1].at + UNIT)));
    printf("the first part: %s\n", says(mmap(0, UNIT, RW, MAP_SHARED, card, b[1].at)));
    printf("longer than it is: %s\n", says(mmap(0, b[1].size + UNIT, RW, MAP_SHARED, card, b[1].at)));

    /* As programs come to have pieces: they take a mapping apart. */
    struct piece *all = calloc(many + UNITS, sizeof *all);
    int made = 0;
    for (int tries = 0; made < many; tries++) {
        struct buffer *it = &b[tries % BUFFERS];
        char *at = mmap(0, it->size, RW, MAP_SHARED, card, it->at);
        if (at == MAP_FAILED) DIE("mapping number %d", tries);
        for (int unit = 0; unit < UNITS; unit++) {
            struct piece one = {at + unit * UNIT, it, unit * UNIT, UNIT, RW};
            int kind = (tries + unit) % 4;
            if (kind == 1 && mprotect(one.at, UNIT, one.access = PROT_READ)) DIE("mprotect");
            if (kind == 2) {
                one.of = &b[(tries + 1) % BUFFERS], one.offset = 0;
                if (mmap(one.at, UNIT, RW, MAP_SHARED | MAP_FIXED, card, one.of->at) == MAP_FAILED) DIE("in the place of another");
            }
            if (kind == 3) {
                if (munmap(one.at, UNIT)) DIE("munmap");
                continue;
            }
            all[made++] = one;
        }
    }
    int before, after;
    char *had = lines(&before), flags[2][256];
    int one = 0;
    while (!all[one].offset) one++;
    flags_of(all[one].at, flags[0]);
    printf("%d pieces, %d mappings, flags: %s\n", made, before, flags[0]);

    int was_right = are_right(all, made);
    if (!was_right) printf("the driver shows the wrong part of a buffer once a mapping is taken apart, without anything of ours\n");

    double began = now();
    for (int i = 0; i < made; i++) if (mmap(all[i].at, all[i].size, PROT_NONE, EMPTY | MAP_FIXED, -1, 0) == MAP_FAILED) DIE("taking away");
    printf("taken away in %.3f s\n", now() - began);

    /* And back, as `Caller::map_pieces` does. */
    began = now();
    char *room = mmap(0, UNITS * UNIT, PROT_NONE, EMPTY, -1, 0);
    for (int i = 0; i < made; i++) {
        struct piece *it = &all[i];
        char *to = it->offset ? room : it->at;
        if (mmap(to, it->offset + it->size, it->access, MAP_SHARED | MAP_FIXED, card, it->of->at) != to) DIE("piece %d from its start", i);
        if (it->offset && mremap(room + it->offset, it->size, it->size, MREMAP_MAYMOVE | MREMAP_FIXED, it->at) != it->at) DIE("moving piece %d", i);
    }
    munmap(room, UNITS * UNIT);
    printf("back in %.3f s\n", now() - began);
    char *has = lines(&after);
    flags_of(all[one].at, flags[1]);
    if (strcmp(had, has) || before != after) DIE("%d mappings are not as the %d were", after, before);
    /* When it was last written to says nothing. */
    if (strcmp(flags[0], flags[1])) DIE("other flags: %s", flags[1]);
    if (was_right && !are_right(all, made)) DIE("a piece shows something else");
    for (int i = 0; i < made && was_right; i++) {
        uint64_t *at = (void *)all[i].at, *there = all[i].of->map + all[i].offset / 8, is = *there;
        *(all[i].access == RW ? at : there) = i;
        __sync_synchronize();
        if (*at != (uint64_t)i || *there != (uint64_t)i) DIE("piece %d is of another buffer", i);
        *there = is;
    }
    printf("each is where, how and of what it was%s\n", was_right ? "" : ", but for what the driver shows");

    /* A refused one in the place of something else leaves a hole there, which the kernel gives to the next who asks. */
    char *place = mmap(0, UNIT, PROT_NONE, EMPTY, -1, 0);
    if (mmap(place, UNIT, RW, MAP_SHARED | MAP_FIXED, card, b[1].at + (1ull << 40)) != MAP_FAILED) DIE("nothing was mapped");
    printf("where one was refused: %s\n", msync(place, UNIT, MS_ASYNC) ? "a hole" : "what was there");
    char *of = mmap(0, UNITS * UNIT, RW, MAP_SHARED, card, b[1].at);
    printf("growing: %s\n", mremap(of, UNIT, 2 * UNIT, MREMAP_MAYMOVE) == MAP_FAILED ? strerror(errno) : "taken");
    if (syscall(462, of, UNITS * UNIT, 0ul)) printf("sealing: %s\n", strerror(errno));
    else printf("moving a sealed one: %s\n", mremap(of + UNIT, UNIT, UNIT, MREMAP_MAYMOVE | MREMAP_FIXED, place) == MAP_FAILED ? strerror(errno) : "taken");

    /* A buffer lives for as long as a piece of it is mapped, but a device that has closed it maps no more of it. */
    struct { uint32_t handle, pad; } close_it = {b[2].handle, 0};
    uint64_t was = b[2].map[5];
    if (ioctl(card, _IOW('d', 9, close_it), &close_it)) DIE("closing");
    if (b[2].map[5] != was) DIE("its memory has gone");
    printf("closed, and mapped once more: %s\n", says(mmap(0, UNIT, RW, MAP_SHARED, card, b[2].at)));
    printf("all as it should be\n");
    return 0;
}
