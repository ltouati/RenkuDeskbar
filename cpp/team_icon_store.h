// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

#ifndef RENKU_DESKBAR_TEAM_ICON_STORE_H
#define RENKU_DESKBAR_TEAM_ICON_STORE_H

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <unordered_map>
#include <unordered_set>

namespace renku_deskbar {

static constexpr uint32_t kMsgSetTeamIcon = 'stti';
static constexpr int32_t kMaxCustomIconDim = 128;
static constexpr int32_t kStoredIconDim = 32;
static constexpr size_t kStoredIconBytes = kStoredIconDim * kStoredIconDim * 4;
static constexpr size_t kMaxCustomTeams = 64;
static constexpr size_t kMaxCustomNameBytes = 127;

struct TeamCustomOverride {
    std::string name;
    bool has_icon = false;
    uint32_t icon_gen = 0;
    std::array<uint8_t, kStoredIconBytes> icon_bgra{};
};

class TeamIconStore {
public:
    static std::string sanitize_name(const char* raw)
    {
        std::string out;
        if (raw == nullptr)
            return out;
        for (const unsigned char* p = reinterpret_cast<const unsigned char*>(raw);
             *p != '\0' && out.size() < kMaxCustomNameBytes; ++p) {
            unsigned char ch = *p;
            // Strip ASCII C0/DEL control bytes (preserve UTF-8 multibyte sequences)
            if (ch < 0x20 || ch == 0x7F)
                continue;
            // Strip UTF-8 BiDi override controls (U+202A..U+202E: E2 80 AA..AE,
            // U+2066..U+2069: E2 81 A6..A9)
            if (ch == 0xE2 && p[1] == 0x80 && p[2] >= 0xAA && p[2] <= 0xAE) {
                p += 2;
                continue;
            }
            if (ch == 0xE2 && p[1] == 0x81 && p[2] >= 0xA6 && p[2] <= 0xA9) {
                p += 2;
                continue;
            }
            out.push_back(static_cast<char>(ch));
        }
        while (!out.empty() && out.back() == ' ')
            out.pop_back();
        size_t lead = 0;
        while (lead < out.size() && out[lead] == ' ')
            ++lead;
        if (lead > 0)
            out.erase(0, lead);
        return out;
    }

    static void scale_letterbox_bgra32(const uint8_t* src, int32_t src_w, int32_t src_h,
        uint8_t* dst32)
    {
        std::memset(dst32, 0, kStoredIconBytes);
        if (src == nullptr || src_w <= 0 || src_h <= 0)
            return;

        // Aspect-preserving fit inside 32x32 centered on transparent background
        int32_t draw_w = kStoredIconDim;
        int32_t draw_h = kStoredIconDim;
        if (src_w > src_h) {
            draw_h = std::max<int32_t>(1,
                static_cast<int32_t>((static_cast<int64_t>(src_h) * kStoredIconDim
                    + src_w / 2) / src_w));
        } else if (src_h > src_w) {
            draw_w = std::max<int32_t>(1,
                static_cast<int32_t>((static_cast<int64_t>(src_w) * kStoredIconDim
                    + src_h / 2) / src_h));
        }
        int32_t off_x = (kStoredIconDim - draw_w) / 2;
        int32_t off_y = (kStoredIconDim - draw_h) / 2;

        for (int32_t dy = 0; dy < draw_h; ++dy) {
            int64_t sy_fp = ((static_cast<int64_t>(dy) * 2 + 1) * src_h * 32768LL) / draw_h
                - 32768LL;
            int64_t max_y = static_cast<int64_t>(src_h - 1) * 65536LL;
            if (sy_fp < 0)
                sy_fp = 0;
            else if (sy_fp > max_y)
                sy_fp = max_y;
            int32_t y0 = static_cast<int32_t>(sy_fp >> 16);
            int32_t y1 = (y0 + 1 < src_h) ? (y0 + 1) : y0;
            uint32_t fy = static_cast<uint32_t>((sy_fp >> 8) & 0xFF);
            uint32_t inv_fy = 256u - fy;

            for (int32_t dx = 0; dx < draw_w; ++dx) {
                int64_t sx_fp = ((static_cast<int64_t>(dx) * 2 + 1) * src_w * 32768LL) / draw_w
                    - 32768LL;
                int64_t max_x = static_cast<int64_t>(src_w - 1) * 65536LL;
                if (sx_fp < 0)
                    sx_fp = 0;
                else if (sx_fp > max_x)
                    sx_fp = max_x;
                int32_t x0 = static_cast<int32_t>(sx_fp >> 16);
                int32_t x1 = (x0 + 1 < src_w) ? (x0 + 1) : x0;
                uint32_t fx = static_cast<uint32_t>((sx_fp >> 8) & 0xFF);
                uint32_t inv_fx = 256u - fx;

                const uint8_t* p00 = src + (static_cast<size_t>(y0) * src_w + x0) * 4;
                const uint8_t* p10 = src + (static_cast<size_t>(y0) * src_w + x1) * 4;
                const uint8_t* p01 = src + (static_cast<size_t>(y1) * src_w + x0) * 4;
                const uint8_t* p11 = src + (static_cast<size_t>(y1) * src_w + x1) * 4;

                uint8_t* out = dst32
                    + (static_cast<size_t>(dy + off_y) * kStoredIconDim + (dx + off_x)) * 4;
                for (int c = 0; c < 4; ++c) {
                    uint32_t top = (p00[c] * inv_fx + p10[c] * fx + 128u) >> 8;
                    uint32_t bot = (p01[c] * inv_fx + p11[c] * fx + 128u) >> 8;
                    out[c] = static_cast<uint8_t>((top * inv_fy + bot * fy + 128u) >> 8);
                }
            }
        }
    }

    bool set_icon(int32_t team_id, int32_t width, int32_t height,
        const uint8_t* bgra, size_t len)
    {
        if (team_id <= 0 || bgra == nullptr
            || width <= 0 || width > kMaxCustomIconDim
            || height <= 0 || height > kMaxCustomIconDim) {
            return false;
        }
        size_t expected = static_cast<size_t>(width) * static_cast<size_t>(height) * 4u;
        if (len != expected)
            return false;

        TeamCustomOverride* slot = find_or_allocate(team_id);
        if (slot == nullptr)
            return false;

        scale_letterbox_bgra32(bgra, width, height, slot->icon_bgra.data());
        slot->has_icon = true;
        slot->icon_gen = next_gen();
        return true;
    }

    bool set_name(int32_t team_id, const char* raw_name)
    {
        if (team_id <= 0 || raw_name == nullptr)
            return false;
        std::string clean = sanitize_name(raw_name);
        if (clean.empty()) {
            auto it = entries_.find(team_id);
            if (it != entries_.end()) {
                it->second.name.clear();
                if (!it->second.has_icon)
                    entries_.erase(it);
            }
            return true;
        }
        TeamCustomOverride* slot = find_or_allocate(team_id);
        if (slot == nullptr)
            return false;
        slot->name = clean;
        return true;
    }

    void clear(int32_t team_id)
    {
        entries_.erase(team_id);
    }

    void prune_except(const int32_t* live_teams, size_t count)
    {
        if (entries_.empty())
            return;
        std::unordered_set<int32_t> alive;
        if (live_teams != nullptr) {
            for (size_t i = 0; i < count; ++i)
                alive.insert(live_teams[i]);
        }
        for (auto it = entries_.begin(); it != entries_.end();) {
            if (alive.find(it->first) == alive.end())
                it = entries_.erase(it);
            else
                ++it;
        }
    }

    uint32_t icon_generation(int32_t team_id) const
    {
        auto it = entries_.find(team_id);
        if (it == entries_.end() || !it->second.has_icon)
            return 0;
        return it->second.icon_gen;
    }

    bool copy_name(int32_t team_id, char* out, size_t out_size) const
    {
        if (out == nullptr || out_size == 0)
            return false;
        auto it = entries_.find(team_id);
        if (it == entries_.end() || it->second.name.empty())
            return false;
        size_t n = std::min(out_size - 1, it->second.name.size());
        std::memcpy(out, it->second.name.data(), n);
        out[n] = '\0';
        return true;
    }

    bool copy_icon_32(int32_t team_id, uint8_t* out, size_t out_len) const
    {
        if (out == nullptr || out_len < kStoredIconBytes)
            return false;
        auto it = entries_.find(team_id);
        if (it == entries_.end() || !it->second.has_icon)
            return false;
        std::memcpy(out, it->second.icon_bgra.data(), kStoredIconBytes);
        return true;
    }

    size_t size() const { return entries_.size(); }

private:
    uint32_t next_gen()
    {
        ++gen_counter_;
        if (gen_counter_ == 0)
            gen_counter_ = 1;
        return gen_counter_;
    }

    TeamCustomOverride* find_or_allocate(int32_t team_id)
    {
        auto it = entries_.find(team_id);
        if (it != entries_.end())
            return &it->second;
        if (entries_.size() >= kMaxCustomTeams)
            return nullptr;
        return &entries_[team_id];
    }

    std::unordered_map<int32_t, TeamCustomOverride> entries_;
    uint32_t gen_counter_ = 0;
};

} // namespace renku_deskbar

#endif // RENKU_DESKBAR_TEAM_ICON_STORE_H
