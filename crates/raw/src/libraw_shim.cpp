// Unpack-only LibRaw C shim for mirume-raw.
//
// Calls ONLY LibRaw::open_buffer() + LibRaw::unpack() + metadata extraction.
// NEVER calls dcraw_process() or open_file(): source bytes are read strictly
// through mirume-fsio's read-only SourceFs in the parent process and piped
// into the sandboxed worker, and all demosaicing/WB/colour/highlights run on
// our own GPU (wgpu) + CPU reference pipeline.

#include <libraw/libraw.h>
#include <cmath>
#include <cstdint>
#include <cstring>

extern "C" {

struct LrUnpackResult {
    const uint16_t *raw_image; // raw_width * raw_height sensor mosaic, owned by processor
    void *processor;           // LibRaw* to free with lr_unpack_free
    uint32_t raw_width;
    uint32_t raw_height;
    uint32_t raw_stride;       // row stride in u16 elements (>= raw_width)
    uint32_t left_margin;
    uint32_t top_margin;
    uint32_t width;
    uint32_t height;
    uint32_t cfa_kind;         // 0 = Bayer, 1 = X-Trans, 2 = Monochrome
    uint8_t bayer[4];          // sensor (0,0), (1,0), (0,1), (1,1) -> 0=R, 1=G, 2=B
    uint8_t xtrans[36];        // 6x6 sensor-aligned X-Trans -> 0=R, 1=G, 2=B
    float black_level[4];      // per 2x2 sensor quad
    float white_level[4];      // per 2x2 sensor quad
    float cam_mul[4];          // as-shot WB multipliers (R, G, B, G2)
    float rgb_cam[3][4];       // LibRaw camera -> sRGB matrix
    float cam_xyz[3][3];       // LibRaw XYZ (D65) -> camera matrix fallback
    float dng_cm1[3][3];       // DNG ColorMatrix1 (XYZ -> cam) if present
    float dng_cm2[3][3];       // DNG ColorMatrix2 (XYZ -> cam) if present
    float dng_fm1[3][3];       // DNG ForwardMatrix1 (cam_wb -> XYZ_D50) if present
    float dng_fm2[3][3];       // DNG ForwardMatrix2 (cam_wb -> XYZ_D50) if present
    uint32_t dng_illum1;       // EXIF LightSource illuminant 1 (0 if absent)
    uint32_t dng_illum2;       // EXIF LightSource illuminant 2 (0 if absent)
    float baseline_exposure;   // EV stops
    uint16_t orientation;      // EXIF 1..=8
    char make[64];
    char model[64];
    int error;
};

static inline uint8_t map_ch(int c) {
    if (c == 0) return 0; // R
    if (c == 2) return 2; // B
    return 1;             // G or G2 (3)
}

static inline uint16_t flip_to_exif(int flip) {
    switch (flip) {
        case 3: return 3;
        case 5: return 8;
        case 6: return 6;
        default: return 1;
    }
}

static bool mat3_nonzero(const float m[4][3]) {
    for (int r = 0; r < 3; ++r) {
        for (int c = 0; c < 3; ++c) {
            if (m[r][c] != 0.0f) return true;
        }
    }
    return false;
}

static bool mat3x4_nonzero(const float m[3][4]) {
    for (int r = 0; r < 3; ++r) {
        for (int c = 0; c < 3; ++c) {
            if (m[r][c] != 0.0f) return true;
        }
    }
    return false;
}

struct MirumeLibRaw : LibRaw {
    void resolve_black() { adjust_bl(); }
};

LrUnpackResult lr_unpack_buffer(const uint8_t *buf, size_t len) {
    LrUnpackResult r;
    std::memset(&r, 0, sizeof r);
    if (!buf || len == 0) {
        r.error = LIBRAW_UNSPECIFIED_ERROR;
        return r;
    }

    MirumeLibRaw *p = new MirumeLibRaw();
    int e = p->open_buffer(const_cast<uint8_t *>(buf), len);
    if (e != LIBRAW_SUCCESS) {
        r.error = e;
        delete p;
        return r;
    }
    e = p->unpack();
    if (e != LIBRAW_SUCCESS) {
        r.error = e;
        delete p;
        return r;
    }

    // Resolve vendor black levels (including Panasonic RW2 makernote BlackLevel/cblack)
    // without running dcraw_process().
    p->resolve_black();

    const auto &rd = p->imgdata.rawdata;
    if (!rd.raw_image) {
        // Linear/3-channel DNGs without a Bayer/X-Trans mosaic are not raw_image.
        r.error = LIBRAW_NOT_IMPLEMENTED;
        delete p;
        return r;
    }

    const auto &sz = (rd.sizes.raw_width > 0 && rd.sizes.raw_height > 0) ? rd.sizes : p->imgdata.sizes;
    const auto &id = p->imgdata.idata;
    const auto &col = p->imgdata.color;

    r.raw_image = rd.raw_image;
    r.processor = p;
    r.raw_width = sz.raw_width;
    r.raw_height = sz.raw_height;
    uint32_t pitch_u16 = (sz.raw_pitch >= sz.raw_width * 2u && (sz.raw_pitch % 2u) == 0u)
                             ? (sz.raw_pitch / 2u)
                             : sz.raw_width;
    r.raw_stride = pitch_u16;
    r.left_margin = sz.left_margin;
    r.top_margin = sz.top_margin;
    r.width = sz.width > 0 ? sz.width : sz.raw_width;
    r.height = sz.height > 0 ? sz.height : sz.raw_height;
    r.orientation = flip_to_exif(sz.flip);
    // LibRaw initializes `dng_levels.baseline_exposure` to -999.0f for every
    // non-DNG RAW (RW2, ARW, CR2, CR3, NEF, RAF, ORF, PEF). Passing -999 EV
    // into exp2() yields 0.0 (solid black!), so treat out-of-range sentinels as 0.
    float raw_be = col.dng_levels.baseline_exposure;
    r.baseline_exposure = (std::isfinite(raw_be) && raw_be > -20.0f && raw_be < 20.0f) ? raw_be : 0.0f;

    std::strncpy(r.make, id.make, sizeof r.make - 1);
    std::strncpy(r.model, id.model, sizeof r.model - 1);

    // CFA layout aligned to raw sensor (0, 0).
    if (id.colors == 1 || id.filters == 0) {
        r.cfa_kind = 2; // Monochrome
    } else if (id.filters == 9) {
        r.cfa_kind = 1; // X-Trans
        int top_off = static_cast<int>(sz.top_margin % 6);
        int left_off = static_cast<int>(sz.left_margin % 6);
        for (int ry = 0; ry < 6; ++ry) {
            int ay = (ry + 6 - top_off) % 6;
            for (int rx = 0; rx < 6; ++rx) {
                int ax = (rx + 6 - left_off) % 6;
                r.xtrans[ry * 6 + rx] = map_ch(id.xtrans[ay][ax]);
            }
        }
    } else {
        r.cfa_kind = 0; // Bayer
        for (int ry = 0; ry < 2; ++ry) {
            for (int rx = 0; rx < 2; ++rx) {
                // LibRaw::COLOR(row, col) operates on active-area coordinates.
                int ay = (ry + static_cast<int>(sz.top_margin & 1)) & 1;
                int ax = (rx + static_cast<int>(sz.left_margin & 1)) & 1;
                r.bayer[ry * 2 + rx] = map_ch(p->COLOR(ay, ax));
            }
        }
    }

    // Per-2x2 sensor-quad black and white levels.
    // Note: `LibRaw::adjust_bl()` already folds `col.black` and 2x2 `cblack[6..]`
    // into `col.cblack[0..3]` without clearing `col.black`, so adding `col.black`
    // here would double-subtract the black level. When `cblack[4..5]` remain
    // non-zero (larger repeat blocks), `cblack[6..]` holds the residual offset
    // above `col.cblack[c4]`.
    float base_white = col.maximum > 0
                           ? static_cast<float>(col.maximum)
                           : (col.data_maximum > 0 ? static_cast<float>(col.data_maximum) : 16383.0f);
    for (int ry = 0; ry < 2; ++ry) {
        for (int rx = 0; rx < 2; ++rx) {
            int q = ry * 2 + rx;
            int ay = (ry + static_cast<int>(sz.top_margin & 1)) & 1;
            int ax = (rx + static_cast<int>(sz.left_margin & 1)) & 1;
            int c4 = (r.cfa_kind == 0) ? p->COLOR(ay, ax) : 0;
            if (c4 < 0 || c4 > 3) c4 = 0;

            float blk = static_cast<float>(col.cblack[c4]);
            if (col.cblack[4] > 0 && col.cblack[5] > 0) {
                unsigned r_idx = static_cast<unsigned>(ay) % col.cblack[4];
                unsigned c_idx = static_cast<unsigned>(ax) % col.cblack[5];
                blk += static_cast<float>(col.cblack[6 + r_idx * col.cblack[5] + c_idx]);
            }
            float wht = (col.linear_max[c4] > 0) ? static_cast<float>(col.linear_max[c4]) : base_white;
            if (wht <= blk) wht = base_white;
            if (wht <= blk) wht = blk + 16383.0f;
            r.black_level[q] = blk;
            r.white_level[q] = wht;
        }
    }

    // As-shot WB (fallback to pre_mul, then neutral).
    bool has_cam_mul = col.cam_mul[0] > 0.0f && col.cam_mul[1] > 0.0f && col.cam_mul[2] > 0.0f;
    for (int i = 0; i < 4; ++i) {
        if (has_cam_mul) {
            r.cam_mul[i] = col.cam_mul[i];
        } else if (col.pre_mul[i] > 0.0f) {
            r.cam_mul[i] = col.pre_mul[i];
        } else {
            r.cam_mul[i] = 1.0f;
        }
    }

    // LibRaw camera -> sRGB matrix + XYZ(D65) -> camera fallback.
    for (int row = 0; row < 3; ++row) {
        for (int c = 0; c < 4; ++c) {
            r.rgb_cam[row][c] = col.rgb_cam[row][c];
        }
        for (int c = 0; c < 3; ++c) {
            r.cam_xyz[row][c] = col.cam_xyz[row][c];
        }
    }

    // DNG ColorMatrix1/2 and ForwardMatrix1/2 when present.
    if (mat3_nonzero(col.dng_color[0].colormatrix)) {
        r.dng_illum1 = col.dng_color[0].illuminant;
        for (int row = 0; row < 3; ++row) {
            for (int c = 0; c < 3; ++c) {
                r.dng_cm1[row][c] = col.dng_color[0].colormatrix[row][c];
            }
        }
    }
    if (mat3_nonzero(col.dng_color[1].colormatrix)) {
        r.dng_illum2 = col.dng_color[1].illuminant;
        for (int row = 0; row < 3; ++row) {
            for (int c = 0; c < 3; ++c) {
                r.dng_cm2[row][c] = col.dng_color[1].colormatrix[row][c];
            }
        }
    }
    if (mat3x4_nonzero(col.dng_color[0].forwardmatrix)) {
        for (int row = 0; row < 3; ++row) {
            for (int c = 0; c < 3; ++c) {
                r.dng_fm1[row][c] = col.dng_color[0].forwardmatrix[row][c];
            }
        }
    }
    if (mat3x4_nonzero(col.dng_color[1].forwardmatrix)) {
        for (int row = 0; row < 3; ++row) {
            for (int c = 0; c < 3; ++c) {
                r.dng_fm2[row][c] = col.dng_color[1].forwardmatrix[row][c];
            }
        }
    }

    r.error = LIBRAW_SUCCESS;
    return r;
}

void lr_unpack_free(void *processor) {
    delete static_cast<LibRaw *>(processor);
}

const char *lr_unpack_version() {
    return LibRaw::version();
}

} // extern "C"
