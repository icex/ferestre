// The work of the test program, as the processor does it: to know what must come out,
// and for the kernel of card-fake.c.
#pragma once
#include <stdint.h>
#include <stddef.h>
#define WINDOW (4u << 20)   // of the sparse ranges, that is read
#define BOUND_AT (1u << 20) // where memory begins in the first of them
#define BOUND (2u << 20)

static inline uint32_t mix_word(uint32_t x, uint32_t at, uint32_t key, uint32_t loops)
{
    do {
        x = x * 0x9e3779b1u + at;
        x ^= key;
        x = x << 13 | x >> 19;
    } while (--loops);
    return x;
}
static inline uint32_t first_word(uint32_t at, uint32_t seed) { return (at ^ seed) * 0x01000193u; }
static inline uint32_t bound_word(uint32_t at, uint32_t seed) { return (at + seed) * 0x9e3779b1u ^ 0x5a5a5a5au; }
static inline uint32_t key_of(uint32_t seed, uint32_t round) { return (seed + round) * 0x85ebca6bu ^ round; }
static inline uint64_t fnv(uint64_t hash, const void *data, size_t size)
{
    const uint32_t *word = data;
    for (size_t i = 0; i < size / 4; i++) hash = (hash ^ word[i]) * 0x100000001b3ull;
    return hash;
}
