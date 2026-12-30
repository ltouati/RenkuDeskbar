// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

#include "team_icon_store.h"

#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <vector>

#define CHECK(expr)                                                            \
    do {                                                                       \
        if (!(expr)) {                                                         \
            fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #expr);    \
            return 1;                                                          \
        }                                                                      \
    } while (0)

int
main()
{
    using namespace renku_deskbar;
    TeamIconStore store;

    // 1. Reject malformed icon dimensions and truncated buffers
    std::vector<uint8_t> small(4 * 4 * 4, 0xFF);
    CHECK(!store.set_icon(100, 0, 4, small.data(), small.size()));
    CHECK(!store.set_icon(100, 4, 129, small.data(), small.size()));
    CHECK(!store.set_icon(100, 4, 4, small.data(), small.size() - 4));
    CHECK(!store.set_icon(100, 4, 4, nullptr, small.size()));
    CHECK(!store.set_icon(0, 4, 4, small.data(), small.size()));

    // 2. Set custom non-square 64x32 red BGRA32 icon -> letterboxed into 32x32
    std::vector<uint8_t> wide(64 * 32 * 4, 0);
    for (size_t i = 0; i < 64 * 32; ++i) {
        wide[i * 4 + 0] = 10;  // B
        wide[i * 4 + 1] = 20;  // G
        wide[i * 4 + 2] = 240; // R
        wide[i * 4 + 3] = 255; // A
    }
    CHECK(store.set_icon(42, 64, 32, wide.data(), wide.size()));
    uint32_t gen1 = store.icon_generation(42);
    CHECK(gen1 > 0);

    uint8_t out32[32 * 32 * 4];
    memset(out32, 0xAA, sizeof(out32));
    CHECK(store.copy_icon_32(42, out32, sizeof(out32)));
    // Top letterbox row (y=0) must be transparent; center (y=16, x=16) must be red
    CHECK(out32[3] == 0);
    size_t mid = (16 * 32 + 16) * 4;
    CHECK(out32[mid + 2] >= 235 && out32[mid + 3] == 255);

    // 3. Set custom title -> sanitizes control chars, preserves existing icon
    CHECK(store.set_name(42, "Firefox\x07\n Browser"));
    char nameBuf[128];
    CHECK(store.copy_name(42, nameBuf, sizeof(nameBuf)));
    CHECK(strcmp(nameBuf, "Firefox Browser") == 0);
    CHECK(store.icon_generation(42) == gen1);

    // 4. Updating icon increments generation monotonically while preserving name
    CHECK(store.set_icon(42, 4, 4, small.data(), small.size()));
    CHECK(store.icon_generation(42) > gen1);
    CHECK(store.copy_name(42, nameBuf, sizeof(nameBuf)));
    CHECK(strcmp(nameBuf, "Firefox Browser") == 0);

    // 5. Clearing removes both title and icon cleanly
    store.clear(42);
    CHECK(store.icon_generation(42) == 0);
    CHECK(!store.copy_name(42, nameBuf, sizeof(nameBuf)));
    CHECK(!store.copy_icon_32(42, out32, sizeof(out32)));

    // 6. Prune removes dead teams and global cap (64) is enforced
    for (int32_t t = 1; t <= 80; ++t) {
        store.set_name(t, "App");
    }
    CHECK(store.size() <= kMaxCustomTeams);
    std::vector<int32_t> alive = { 5, 10 };
    store.prune_except(alive.data(), alive.size());
    CHECK(store.size() <= 2);

    printf("OK: all TeamIconStore tests passed\n");
    return 0;
}
