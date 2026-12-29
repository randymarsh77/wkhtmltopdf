// webkit_renderer.cpp – Qt WebEngine rendering backend.
//
// Implements the functions declared in `webkit_renderer.h`: load a page with
// QWebEnginePage, wait for it the way the original wkhtmltopdf does, and
// either print it to PDF or take a picture of it.

#include "wkhtmltopdf/webkit_renderer.h"
#include "wkhtmltopdf-core/src/qt_webkit.cxx.h"

#include <QApplication>
#include <QBuffer>
#include <QByteArray>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QImage>
#include <QMarginsF>
#include <QPageLayout>
#include <QPageSize>
#include <QPixmap>
#include <QString>
#include <QThread>
#include <QTimer>
#include <QUrl>
#include <QVariant>
#include <QWebEnginePage>
#include <QWebEngineProfile>
#include <QWebEngineScript>
#include <QWebEngineSettings>
#include <QWebEngineView>

#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <exception>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

#if defined(Q_OS_MACOS)
#include <pthread.h>
#elif defined(Q_OS_UNIX)
#include <unistd.h>
#endif

namespace wkhtmltopdf {
namespace {

QString to_qstring(const rust::String &s) {
    return QString::fromUtf8(s.data(), static_cast<int>(s.size()));
}

// ---------------------------------------------------------------------------
// The Qt application
//
// Chromium can be started only once in a process, and everything it does has
// to happen on the thread that started it.  Callers of the library may use any
// thread, so Qt gets one of its own, which lives until the process exits.
// macOS allows a user interface on the main thread only; there the caller has
// to be on it.
// ---------------------------------------------------------------------------

/// Create the QApplication on the calling thread.  It never shows a window.
QApplication *create_application(bool sandbox) {
    if (!sandbox) {
        qputenv("QTWEBENGINE_DISABLE_SANDBOX", "1");
    }
#if defined(Q_OS_UNIX) && !defined(Q_OS_MACOS)
    // Chromium ends the whole process in this case, so say it first.
    if (geteuid() == 0 && qgetenv("QTWEBENGINE_DISABLE_SANDBOX") != "1" &&
        !qgetenv("QTWEBENGINE_CHROMIUM_FLAGS").contains("--no-sandbox")) {
        throw std::runtime_error(
            "Qt WebEngine does not run as root with its sandbox. Run as "
            "another user, or set QTWEBENGINE_DISABLE_SANDBOX=1 if you trust "
            "the pages you convert");
    }
#endif
    // QApplication keeps references to both for as long as it lives.
    static std::vector<char *> argv;
    static int argc;
    const auto arg = [](const char *text) {
        argv.push_back(const_cast<char *>(text));
    };
    arg("wkhtmltopdf");
#if defined(Q_OS_UNIX) && !defined(Q_OS_MACOS)
    // No display server is needed, whether or not there is one.
    if (!qEnvironmentVariableIsSet("QT_QPA_PLATFORM")) {
        arg("-platform");
        arg("offscreen");
    }
#endif
    arg("--webEngineArgs");
    arg("--disable-gpu");
    argc = static_cast<int>(argv.size());
    argv.push_back(nullptr);

    if (!qEnvironmentVariableIsSet("QT_QUICK_BACKEND")) {
        qputenv("QT_QUICK_BACKEND", "software");
    }
    return new QApplication(argc, argv.data());
}

#if defined(Q_OS_MACOS)

void on_qt_thread(bool sandbox, const std::function<void()> &work) {
    if (pthread_main_np() == 0) {
        throw std::runtime_error(
            "on macOS, Qt WebEngine has to be called from the main thread");
    }
    if (QCoreApplication::instance() == nullptr) {
        create_application(sandbox);
    }
    work();
}

#else

class QtThread {
  public:
    /// The thread, started by the first call.
    static QtThread &instance(bool sandbox) {
        static QtThread qt(sandbox);
        return qt;
    }

    /// Run `work` on the Qt thread and wait for it.  One at a time.
    void run(const std::function<void()> &work) {
        const std::lock_guard<std::mutex> one_at_a_time(run_mutex_);
        QMetaObject::invokeMethod(app_, work, Qt::BlockingQueuedConnection);
    }

    QtThread(const QtThread &) = delete;
    QtThread &operator=(const QtThread &) = delete;

  private:
    explicit QtThread(bool sandbox) {
        std::mutex mutex;
        std::condition_variable started;
        bool done = false;
        std::exception_ptr error;
        thread_ = std::thread([&, sandbox] {
            QApplication *app = nullptr;
            try {
                app = create_application(sandbox);
            } catch (...) {
                error = std::current_exception();
            }
            {
                const std::lock_guard<std::mutex> lock(mutex);
                app_ = app;
                done = true;
                // Under the lock: `started` is gone once the constructor
                // sees `done`.
                started.notify_one();
            }
            if (app != nullptr) {
                app->exec();
                delete app;
            }
        });
        {
            std::unique_lock<std::mutex> lock(mutex);
            started.wait(lock, [&] { return done; });
        }
        if (error) {
            thread_.join();
            std::rethrow_exception(error);
        }
    }

    // Chromium has to be shut down before the process unloads it.
    ~QtThread() {
        QMetaObject::invokeMethod(app_, &QCoreApplication::quit,
                                  Qt::QueuedConnection);
        thread_.join();
    }

    std::thread thread_;
    std::mutex run_mutex_;
    QApplication *app_ = nullptr;
};

void on_qt_thread(bool sandbox, const std::function<void()> &work) {
    // A host program with a Qt application of its own keeps it.
    static const bool host_has_app = QCoreApplication::instance() != nullptr;
    if (!host_has_app) {
        QtThread::instance(sandbox).run(work);
    } else if (QCoreApplication::instance()->thread() ==
               QThread::currentThread()) {
        work();
    } else {
        throw std::runtime_error("this program has its own QApplication; call "
                                 "Qt WebEngine from the thread it lives on");
    }
}

#endif

/// Run `render` on the Qt thread and hand its result or exception back.
rust::Vec<uint8_t> render_on_qt_thread(bool sandbox,
                                       const std::function<QByteArray()> &render) {
    QByteArray bytes;
    std::exception_ptr error;
    on_qt_thread(sandbox, [&] {
        // An exception must not travel through Qt's event loop.
        try {
            bytes = render();
        } catch (...) {
            error = std::current_exception();
        }
    });
    if (error) {
        std::rethrow_exception(error);
    }
    rust::Vec<uint8_t> result;
    result.reserve(static_cast<std::size_t>(bytes.size()));
    for (const char byte : bytes) {
        result.push_back(static_cast<uint8_t>(byte));
    }
    return result;
}

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

/// A page that answers dialogs itself, as the original does: there is nobody
/// to click them away.
class Page : public QWebEnginePage {
  public:
    Page(QWebEngineProfile *profile, bool debug_javascript)
        : QWebEnginePage(profile), debug_javascript_(debug_javascript) {
        connect(this, &QWebEnginePage::renderProcessTerminated, this,
                [this] { crashed_ = true; });
    }

    void load_and_wait(const QtPageRequest &request) {
        bool loaded = false;
        bool ok = false;
        const auto connection =
            connect(this, &QWebEnginePage::loadFinished, this, [&](bool result) {
                loaded = true;
                ok = result;
            });
        load(QUrl(to_qstring(request.url)));
        wait_until([&] { return loaded; });
        disconnect(connection);
        if (!ok) {
            throw std::runtime_error("page load failed: " +
                                     std::string(request.url));
        }

        // The original's order: scripts, window.status, delay.
        if (request.enable_javascript) {
            for (const rust::String &script : request.run_scripts) {
                evaluate(to_qstring(script), QWebEngineScript::MainWorld);
            }
            const QString status = to_qstring(request.window_status);
            while (!status.isEmpty() &&
                   evaluate(QStringLiteral("window.status"),
                            QWebEngineScript::MainWorld)
                           .toString() != status) {
                pause(50);
            }
        }
        pause(static_cast<int>(request.js_delay_ms));
    }

    /// Evaluate a script and wait for its value.
    QVariant evaluate(const QString &script, quint32 world) {
        // Shared, because the engine also answers when the page is destroyed,
        // which is after this function if it throws.
        const auto answer = std::make_shared<std::optional<QVariant>>();
        runJavaScript(script, world,
                      [answer](const QVariant &value) { *answer = value; });
        wait_until([&] { return answer->has_value(); });
        return **answer;
    }

    /// Process events until `done`.  Throws when the page's process ends,
    /// because nothing would ever happen again.
    void wait_until(const std::function<bool()> &done) {
        while (!done()) {
            if (crashed_) {
                throw std::runtime_error(
                    "Qt WebEngine: the process that renders the page ended");
            }
            QCoreApplication::processEvents(QEventLoop::WaitForMoreEvents, 50);
        }
    }

    void pause(int milliseconds) {
        QElapsedTimer timer;
        timer.start();
        wait_until([&] { return timer.elapsed() >= milliseconds; });
    }

  protected:
    void javaScriptAlert(const QUrl &, const QString &) override {}

    bool javaScriptConfirm(const QUrl &, const QString &) override {
        return true;
    }

    bool javaScriptPrompt(const QUrl &, const QString &,
                          const QString &default_value,
                          QString *result) override {
        *result = default_value;
        return true;
    }

    void javaScriptConsoleMessage(JavaScriptConsoleMessageLevel,
                                  const QString &message, int line,
                                  const QString &source) override {
        if (debug_javascript_) {
            std::fprintf(stderr, "%s:%d %s\n", qUtf8Printable(source), line,
                         qUtf8Printable(message));
        }
    }

  private:
    bool debug_javascript_;
    bool crashed_ = false;
};

void apply_settings(QWebEngineSettings &settings, const QtPageRequest &request) {
    settings.setAttribute(QWebEngineSettings::JavascriptEnabled,
                          request.enable_javascript);
    settings.setAttribute(QWebEngineSettings::JavascriptCanOpenWindows, false);
    settings.setAttribute(QWebEngineSettings::AutoLoadImages,
                          request.load_images);
    settings.setAttribute(QWebEngineSettings::PrintElementBackgrounds,
                          request.print_backgrounds);
    settings.setAttribute(QWebEngineSettings::PluginsEnabled,
                          request.enable_plugins);
    settings.setAttribute(QWebEngineSettings::ShowScrollBars, false);
    // A page that does not load is an error, not a picture of an error page.
    settings.setAttribute(QWebEngineSettings::ErrorPageEnabled, false);
    if (request.minimum_font_size > 0) {
        settings.setFontSize(QWebEngineSettings::MinimumFontSize,
                             request.minimum_font_size);
    }
    if (!request.default_encoding.empty()) {
        settings.setDefaultTextEncoding(to_qstring(request.default_encoding));
    }
}

/// Resize the view and wait until the page has been laid out and painted.
void resize_and_paint(QWebEngineView &view, Page &page, const QSize &size) {
    view.resize(size);
    // Two animation frames after the resize the new layout is on screen.  The
    // script runs in a world of its own, where the page cannot see it.
    page.evaluate(QStringLiteral("window.painted = false;"
                                 "requestAnimationFrame(() =>"
                                 "  requestAnimationFrame(() => {"
                                 "    window.painted = true;"
                                 "  }));"),
                  QWebEngineScript::ApplicationWorld);
    while (!page.evaluate(QStringLiteral("window.painted"),
                          QWebEngineScript::ApplicationWorld)
                .toBool()) {
        page.pause(10);
    }
}

} // namespace

rust::Vec<uint8_t> render_png(const QtPageRequest &request,
                              const QtImageGeometry &geometry) {
    return render_on_qt_thread(request.sandbox, [&] {
        QWebEngineProfile profile; // off the record
        Page page(&profile, request.debug_javascript);
        apply_settings(*page.settings(), request);

        QWebEngineView view;
        view.setPage(&page);
        view.setAttribute(Qt::WA_DontShowOnScreen);
        view.resize(geometry.width, geometry.height > 0 ? geometry.height : 10);
        view.show();
        page.load_and_wait(request);

        QSize size = view.size();
        const auto content = [&page] {
            const QSizeF contents = page.contentsSize();
            return QSize(static_cast<int>(std::ceil(contents.width())),
                         static_cast<int>(std::ceil(contents.height())));
        };
        resize_and_paint(view, page, size);
        if (geometry.smart_width && content().width() > size.width()) {
            size.setWidth(content().width());
            resize_and_paint(view, page, size);
        }
        if (geometry.height <= 0) {
            size.setHeight(content().height());
            resize_and_paint(view, page, size);
        }

        const QImage image = view.grab().toImage();
        QByteArray png;
        QBuffer buffer(&png);
        buffer.open(QIODevice::WriteOnly);
        if (image.isNull() || !image.save(&buffer, "PNG")) {
            throw std::runtime_error(
                "Qt WebEngine: could not take a picture of the page");
        }
        return png;
    });
}

rust::Vec<uint8_t> render_pdf(const QtPageRequest &request,
                              const QtPdfGeometry &geometry) {
    return render_on_qt_thread(request.sandbox, [&] {
        const QPageSize size(
            QSizeF(geometry.page_width_mm, geometry.page_height_mm),
            QPageSize::Millimeter, QString(), QPageSize::ExactMatch);
        const QMarginsF margins(geometry.margin_left_mm, geometry.margin_top_mm,
                                geometry.margin_right_mm,
                                geometry.margin_bottom_mm);
        QPageLayout layout(size, QPageLayout::Portrait, QMarginsF(),
                           QPageLayout::Millimeter);
        if (!layout.isValid() || !layout.setMargins(margins) ||
            layout.paintRect().isEmpty()) {
            throw std::runtime_error("the margins leave no room on the page");
        }

        QWebEngineProfile profile; // off the record
        Page page(&profile, request.debug_javascript);
        apply_settings(*page.settings(), request);
        page.load_and_wait(request);

        // Shared for the same reason as in `evaluate`.
        const auto pdf = std::make_shared<std::optional<QByteArray>>();
        page.printToPdf([pdf](const QByteArray &bytes) { *pdf = bytes; },
                        layout);
        page.wait_until([&] { return pdf->has_value(); });
        if ((*pdf)->isEmpty()) {
            throw std::runtime_error("Qt WebEngine: could not print the page");
        }
        return **pdf;
    });
}

} // namespace wkhtmltopdf
