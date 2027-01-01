#pragma once

// webkit_renderer.h – C++ interface of the Qt WebEngine rendering backend.
//
// Consumed by the cxx bridge in `qt_webkit.rs`, which owns the definitions of
// `QtPageRequest` and the other structures.

#include "rust/cxx.h"

#include <cstdint>

namespace wkhtmltopdf {

struct QtPageRequest;
struct QtImageGeometry;
struct QtPrintOptions;
struct QtPrintedPage;
struct FileGuard;
struct Requests;

/// Load a page and return a picture of it as PNG bytes.
///
/// @param files  says which local files the page may load.
/// @param requests  says who may get the cookies, the password and the headers.
/// @throws std::runtime_error  when Qt WebEngine cannot be started, the page
///                             fails to load or the picture cannot be taken.
rust::Vec<uint8_t> render_png(const QtPageRequest &request,
                              const QtImageGeometry &geometry,
                              const FileGuard &files,
                              const Requests &requests);

/// Load a page and return it as a PDF document.
///
/// @param screen_styles  the script screen_styles.js, or empty to use the
///                       page's print styles.
/// @param page_facts     a script to evaluate before the page prints.
/// @param files          says which local files the page may load.
/// @param requests       says who may get the cookies, the password and the
///                       headers.
/// @throws std::runtime_error  when Qt WebEngine cannot be started, the page
///                             fails to load or cannot be printed.
QtPrintedPage render_pdf(const QtPageRequest &request,
                         const QtPrintOptions &options,
                         rust::Str screen_styles, rust::Str page_facts,
                         const FileGuard &files, const Requests &requests);

} // namespace wkhtmltopdf
