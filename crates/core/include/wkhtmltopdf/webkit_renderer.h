#pragma once

// webkit_renderer.h – C++ interface of the Qt WebEngine rendering backend.
//
// Consumed by the cxx bridge in `qt_webkit.rs`, which owns the definitions of
// `QtPageRequest`, `QtImageGeometry` and `QtPdfGeometry`.

#include "rust/cxx.h"

#include <cstdint>

namespace wkhtmltopdf {

struct QtPageRequest;
struct QtImageGeometry;
struct QtPdfGeometry;

/// Load a page and return a picture of it as PNG bytes.
///
/// @throws std::runtime_error  when Qt WebEngine cannot be started, the page
///                             fails to load or the picture cannot be taken.
rust::Vec<uint8_t> render_png(const QtPageRequest &request,
                              const QtImageGeometry &geometry);

/// Load a page and return it as a PDF document.
///
/// @throws std::runtime_error  when Qt WebEngine cannot be started, the page
///                             fails to load or cannot be printed.
rust::Vec<uint8_t> render_pdf(const QtPageRequest &request,
                              const QtPdfGeometry &geometry);

} // namespace wkhtmltopdf
