// Thin C shim over LibRaw's C++ API: one call renders a RAW file to
// scene-linear Rec.2020, 16 bit, as-shot white balance, no auto-brightening,
// no gamma. LibRaw opens the file read-only (its file datastream uses "rb").
#include <libraw/libraw.h>
#include <chrono>
#include <cstdint>
#include <cstdlib>
#include <cstring>

extern "C" {

struct LrResult {
    uint16_t *rgb; // width * height * 3, owned by LibRaw; free with lr_free
    void *image;   // libraw_processed_image_t
    void *processor; // the LibRaw instance: its memory manager owns the image
    int width;
    int height;
    int colors;
    int bits;
    unsigned int data_size;
    double open_ms;
    double unpack_ms;
    double process_ms;
    double image_ms;
    float cam_mul[4];
    char make[64];
    char model[64];
    int error;
};

static double ms_since(std::chrono::steady_clock::time_point t) {
    return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t).count();
}

LrResult lr_render(const char *path, int quality) {
    LrResult r;
    std::memset(&r, 0, sizeof r);
    LibRaw *p = new LibRaw();
    auto &o = p->imgdata.params;
    o.output_color = 8;      // Rec.2020
    o.output_bps = 16;
    o.gamm[0] = 1.0;         // linear
    o.gamm[1] = 1.0;
    o.no_auto_bright = 1;
    o.use_camera_wb = 1;     // as shot
    o.use_camera_matrix = 1; // embedded matrix where the file has one (DNG)
    o.highlight = 0;         // clip
    o.user_qual = quality;   // 0 linear, 1 VNG, 2 PPG, 3 AHD, 4 DCB, 11 DHT, 12 AAHD

    auto t = std::chrono::steady_clock::now();
    int e = p->open_file(path);
    r.open_ms = ms_since(t);
    if (e != LIBRAW_SUCCESS) { r.error = e; delete p; return r; }
    t = std::chrono::steady_clock::now();
    e = p->unpack();
    r.unpack_ms = ms_since(t);
    if (e != LIBRAW_SUCCESS) { r.error = e; delete p; return r; }
    t = std::chrono::steady_clock::now();
    e = p->dcraw_process();
    r.process_ms = ms_since(t);
    if (e != LIBRAW_SUCCESS) { r.error = e; delete p; return r; }
    t = std::chrono::steady_clock::now();
    libraw_processed_image_t *img = p->dcraw_make_mem_image(&e);
    r.image_ms = ms_since(t);
    if (!img) { r.error = e; delete p; return r; }
    r.image = img;
    r.rgb = reinterpret_cast<uint16_t *>(img->data);
    r.width = img->width;
    r.height = img->height;
    r.colors = img->colors;
    r.bits = img->bits;
    r.data_size = img->data_size;
    for (int i = 0; i < 4; i++) r.cam_mul[i] = p->imgdata.color.cam_mul[i];
    std::strncpy(r.make, p->imgdata.idata.make, sizeof r.make - 1);
    std::strncpy(r.model, p->imgdata.idata.model, sizeof r.model - 1);
    r.processor = p; // LibRaw's memory manager frees the image with it
    return r;
}

void lr_free(void *image, void *processor) {
    LibRaw::dcraw_clear_mem(static_cast<libraw_processed_image_t *>(image));
    delete static_cast<LibRaw *>(processor);
}

const char *lr_version() { return LibRaw::version(); }
}
