// webkit_renderer.cpp – Qt WebEngine rendering backend.
//
// Implements the functions declared in `webkit_renderer.h`: load a page with
// QWebEnginePage, wait for it the way the original wkhtmltopdf does, and
// either print it to PDF or take a picture of it.

#include "wkhtmltopdf/webkit_renderer.h"
#include "webkit_render.h" // WK_PAGE_SIZE_SCRIPT and messages
#include "wkhtmltopdf-core/src/qt_webkit.rs.h"

#include <QApplication>
#include <QAuthenticator>
#include <QBuffer>
#include <QByteArray>
#include <QColor>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QHostAddress>
#include <QImage>
#include <QMap>
#include <QMarginsF>
#include <QNetworkAccessManager>
#include <QNetworkCookie>
#include <QNetworkProxy>
#include <QNetworkProxyFactory>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QPageLayout>
#include <QPageSize>
#include <QPixmap>
#include <QRandomGenerator>
#include <QSet>
#include <QString>
#include <QStringList>
#include <QThread>
#include <QTimer>
#include <QUrl>
#include <QUuid>
#include <QVariant>
#include <QVariantList>
#include <QWebEngineCookieStore>
#include <QWebEngineHttpRequest>
#include <QWebEngineLoadingInfo>
#include <QWebEnginePage>
#include <QWebEngineProfile>
#include <QWebEngineScript>
#include <QWebEngineScriptCollection>
#include <QWebEngineSettings>
#include <QWebEngineUrlRequestInfo>
#include <QWebEngineUrlRequestInterceptor>
#include <QWebEngineView>

#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <deque>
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
    // Nobody scrolls to what is further down.  Qt does not follow
    // --disable-lazy-loading, which Chrome has for it.
    arg("--blink-settings=lazyLoadEnabled=false");
    argc = static_cast<int>(argv.size());
    argv.push_back(nullptr);

    if (!qEnvironmentVariableIsSet("QT_QUICK_BACKEND")) {
        qputenv("QT_QUICK_BACKEND", "software");
    }
    auto *app = new QApplication(argc, argv.data());
    // It has to outlive the view of the first picture.
    app->setQuitOnLastWindowClosed(false);
    return app;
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

/// The thread runs one piece of work after another and no event loop between
/// them.  The loops of the work are then its outermost ones: started from
/// within another, Chromium now and then never sees that it has something to do.
class QtThread {
  public:
    /// Run `work` on the Qt thread and wait for it.  One at a time.
    static void run(bool sandbox, const std::function<void()> &work) {
        static std::mutex mutex;
        const std::lock_guard<std::mutex> one_at_a_time(mutex);
        if (qt == nullptr) {
            std::exception_ptr error;
            auto starting = std::make_unique<QtThread>();
            starting->hand_over([&] {
                try {
                    starting->app_.reset(create_application(sandbox));
                } catch (...) {
                    error = std::current_exception();
                }
            });
            if (error) {
                std::rethrow_exception(error);
            }
            qt = starting.release();
        }
        qt->hand_over(work);
        // Chromium has to stop before the process ends, and while everything
        // Qt keeps in static variables is still there.  Those are made as they
        // are needed and are destroyed in reverse order, so the handler that
        // stops it has to be younger than all of them.
        std::atexit([] {
            delete qt;
            qt = nullptr;
        });
    }

    QtThread() : thread_([this] { serve(); }) {}

    ~QtThread() {
        hand_over([this] {
            app_.reset();
            stop_ = true;
        });
        thread_.join();
    }

    QtThread(const QtThread &) = delete;
    QtThread &operator=(const QtThread &) = delete;

  private:
    void hand_over(const std::function<void()> &work) {
        std::unique_lock<std::mutex> lock(mutex_);
        work_ = &work;
        changed_.notify_all();
        changed_.wait(lock, [this] { return work_ == nullptr; });
    }

    void serve() {
        std::unique_lock<std::mutex> lock(mutex_);
        while (!stop_) {
            changed_.wait(lock, [this] { return work_ != nullptr; });
            (*work_)();
            work_ = nullptr;
            changed_.notify_all();
        }
    }

    static QtThread *qt;

    std::mutex mutex_;
    std::condition_variable changed_;
    const std::function<void()> *work_ = nullptr;
    bool stop_ = false;
    std::unique_ptr<QApplication> app_;
    std::thread thread_; // last, because it uses the others
};

QtThread *QtThread::qt = nullptr;

void on_qt_thread(bool sandbox, const std::function<void()> &work) {
    // A host program with a Qt application of its own keeps it.
    static const bool host_has_app = QCoreApplication::instance() != nullptr;
    if (!host_has_app) {
        QtThread::run(sandbox, work);
    } else if (QCoreApplication::instance()->thread() ==
               QThread::currentThread()) {
        work();
    } else {
        throw std::runtime_error("this program has its own QApplication; call "
                                 "Qt WebEngine from the thread it lives on");
    }
}

#endif

/// Run `render` on the Qt thread and hand its exception back.
void render_on_qt_thread(bool sandbox, const std::function<void()> &render) {
    std::exception_ptr error;
    on_qt_thread(sandbox, [&] {
        // An exception must not travel through Qt's event loop.
        try {
            render();
        } catch (...) {
            error = std::current_exception();
        }
    });
    if (error) {
        std::rethrow_exception(error);
    }
}

rust::Vec<uint8_t> to_rust(const QByteArray &bytes) {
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

/// Whether the page may load this URL.
bool allows(const FileGuard &files, const QUrl &url) {
    const QByteArray text = url.toEncoded();
    return files.allows(
        rust::Str(text.constData(), static_cast<std::size_t>(text.size())));
}

/// The page is not there.
class NotLoaded : public std::runtime_error {
  public:
    /// `status` is that of HTTP, or 0 if the server did not answer with an error.
    NotLoaded(int status, const std::string &message)
        : std::runtime_error(message), status_(status) {}

    int status() const { return status_; }

  private:
    int status_;
};

QByteArray to_bytes(const rust::String &s) {
    return QByteArray(s.data(), static_cast<int>(s.size()));
}

/// Whether the host of this URL may get the cookies, the password and the
/// headers.
bool trusts(const Requests &requests, const QUrl &url) {
    const QByteArray text = url.toEncoded();
    return requests.trusts(
        rust::Str(text.constData(), static_cast<std::size_t>(text.size())));
}

/// Keeps the page from local files that it may not use, and adds to its
/// requests what the user wants.
class Interceptor : public QWebEngineUrlRequestInterceptor {
  public:
    Interceptor(const FileGuard &files, const Requests &trusted,
                const QtRequests &requests)
        : files_(files), trusted_(trusted), requests_(requests) {}

    void interceptRequest(QWebEngineUrlRequestInfo &info) override {
        if (!allows(files_, info.requestUrl())) {
            info.block(true);
            if (info.resourceType() ==
                QWebEngineUrlRequestInfo::ResourceTypeMainFrame) {
                stopped_page_ = true;
            }
            return;
        }
        // Nothing says so later.
        if (info.requestUrl().isLocalFile() &&
            info.resourceType() !=
                QWebEngineUrlRequestInfo::ResourceTypeMainFrame) {
            local_parts_.insert(info.requestUrl());
        }
        if (info.requestUrl() == QUrl(to_qstring(requests_.proxy.login_url))) {
            return;
        }
        const bool is_trusted = trusts(trusted_, info.requestUrl());
        const bool is_page =
            !has_loaded_ && info.resourceType() ==
                                QWebEngineUrlRequestInfo::ResourceTypeMainFrame;
        if (is_page) {
            page_url_ = info.requestUrl();
        }
        if (requests_.repeat_headers || (is_page && is_trusted)) {
            for (const QtPair &header : requests_.headers) {
                info.setHttpHeader(to_bytes(header.name),
                                   to_bytes(header.value));
            }
        }
        // Chromium has one of its own for it, which says that nobody posted.
        if (is_page && info.requestMethod() == "POST") {
            for (const QtPair &header : requests_.post_headers) {
                if (to_bytes(header.name).toLower() == "origin") {
                    info.setHttpHeader("Origin", to_bytes(header.value));
                }
            }
        }
        if (requests_.sends_cookie_header && is_trusted) {
            info.setHttpHeader("Cookie", to_bytes(requests_.cookie_header));
        }
    }

    const QtRequests &requests() const { return requests_; }

    /// Where the page goes later is not what the user asked for.
    void page_has_loaded() { has_loaded_ = true; }

    /// Where the page is, or was last when it was redirected.
    const QUrl &page_url() const { return page_url_; }

    /// The local files that the page asked for, whether they are there or not.
    const QSet<QUrl> &local_parts() const { return local_parts_; }

    /// Whether the page wanted to go to such a file itself.
    bool stopped_page() const { return stopped_page_; }

  private:
    const FileGuard &files_;
    const Requests &trusted_;
    const QtRequests &requests_;
    QUrl page_url_;
    QSet<QUrl> local_parts_;
    bool has_loaded_ = false;
    bool stopped_page_ = false;
};

/// Whether Chromium asks for this URL without the proxy, because it is on this
/// machine.
bool is_local_server(const QUrl &url) {
    const QString host = url.host();
    return host == QLatin1String("localhost") ||
           host.endsWith(QLatin1String(".localhost")) ||
           QHostAddress(host).isLoopback();
}

QNetworkProxy to_qt(const QtProxy &proxy) {
    return QNetworkProxy(proxy.is_socks ? QNetworkProxy::Socks5Proxy
                                        : QNetworkProxy::HttpProxy,
                         to_qstring(proxy.host), proxy.port);
}

/// Loads everything through the proxy for as long as it lives.  Qt has one proxy for
/// the whole program, which a host program may have set.
class ProxyInUse {
  public:
    explicit ProxyInUse(const QtRequests &requests)
        : is_set_(requests.has_proxy), before_(QNetworkProxy::applicationProxy()),
          used_system_(QNetworkProxyFactory::usesSystemConfiguration()) {
        if (!is_set_) {
            return;
        }
        const QtProxy &proxy = requests.proxy;
        if (proxy.is_socks && proxy.has_login) {
            throw std::runtime_error("qt cannot give a SOCKS proxy a username and "
                                     "a password; webkit can");
        }
        // Not the username and the password: Qt would try them again and again when
        // the proxy refuses them.  See `Login::answer_proxy`.
        QNetworkProxy::setApplicationProxy(to_qt(proxy));
    }

    ~ProxyInUse() {
        if (!is_set_) {
            return;
        }
        QNetworkProxy::setApplicationProxy(before_);
        if (used_system_) {
            QNetworkProxyFactory::setUseSystemConfiguration(true);
        }
    }

    ProxyInUse(const ProxyInUse &) = delete;
    ProxyInUse &operator=(const ProxyInUse &) = delete;

  private:
    bool is_set_;
    QNetworkProxy before_;
    bool used_system_;
};

/// Gives the password to servers that ask for it.
class Login {
  public:
    Login(const Requests &trusted, const QtRequests &requests)
        : trusted_(trusted), requests_(requests) {}

    /// `is_page` is whether that is for the page itself.
    void answer(const QUrl &url, bool is_page, QAuthenticator *authenticator) {
        const bool is_ours = requests_.has_login && trusts(trusted_, url);
        if (is_ours && !asked_.contains(url)) {
            asked_.append(url);
            authenticator->setUser(to_qstring(requests_.username));
            authenticator->setPassword(to_qstring(requests_.password));
            return;
        }
        if (is_ours || is_page) {
            status_ = 401;
            error_ = (url.toString(QUrl::RemoveUserInfo) + QLatin1Char(' '))
                         .toStdString() +
                     (is_ours ? WK_REFUSED_PASSWORD : WK_WANTS_PASSWORD);
        }
        // Go on without one.
        *authenticator = QAuthenticator();
    }

    /// The same for the proxy.
    void answer_proxy(const QUrl &url, QAuthenticator *authenticator) {
        const QtProxy &proxy = requests_.proxy;
        if (requests_.has_proxy && proxy.has_login &&
            !asked_by_proxy_.contains(url)) {
            asked_by_proxy_.append(url);
            authenticator->setUser(to_qstring(proxy.username));
            authenticator->setPassword(to_qstring(proxy.password));
            return;
        }
        if (requests_.has_proxy) {
            // Nothing would load.
            status_ = 407;
            error_ = std::string(proxy.has_login ? proxy.refused_password
                                                 : proxy.wants_password);
        }
        *authenticator = QAuthenticator();
    }

    /// Throws when a server wants another one.
    void check() const {
        if (!error_.empty()) {
            throw NotLoaded(status_, error_);
        }
    }

  private:
    const Requests &trusted_;
    const QtRequests &requests_;
    QList<QUrl> asked_;
    QList<QUrl> asked_by_proxy_;
    int status_ = 0;
    std::string error_;
};

/// A page that answers dialogs itself, as the original does: there is nobody
/// to click them away.
class Page : public QWebEnginePage {
  public:
    Page(QWebEngineProfile *profile, Interceptor &interceptor, Login &login,
         bool debug_javascript)
        : QWebEnginePage(profile), interceptor_(interceptor), login_(login),
          debug_javascript_(debug_javascript) {
        connect(this, &QWebEnginePage::authenticationRequired, this,
                [this](const QUrl &url, QAuthenticator *authenticator) {
                    login_.answer(url, url == interceptor_.page_url(),
                                  authenticator);
                });
        connect(this, &QWebEnginePage::proxyAuthenticationRequired, this,
                [this](const QUrl &url, QAuthenticator *authenticator,
                       const QString &) {
                    login_.answer_proxy(url, authenticator);
                });
        connect(this, &QWebEnginePage::renderProcessTerminated, this,
                [this] { crashed_ = true; });
        connect(this, &QWebEnginePage::loadingChanged, this,
                [this](const QWebEngineLoadingInfo &info) {
                    const auto status = info.status();
                    if (status == QWebEngineLoadingInfo::LoadStartedStatus) {
                        return;
                    }
                    const bool has_failed =
                        status == QWebEngineLoadingInfo::LoadFailedStatus;
                    const bool is_answer =
                        has_failed &&
                        info.errorDomain() ==
                            QWebEngineLoadingInfo::HttpStatusCodeDomain;
                    status_ = is_answer ? info.errorCode() : 0;
                    answered_ = info.url();
                    error_ = has_failed ? info.errorString() : QString();
                });
    }

    /// What the server answered for the page, if that is an error.  The page can have
    /// gone elsewhere since it was loaded.
    QtAnswer answer() const {
        QtAnswer answer;
        answer.is_missing = false;
        answer.status = status_;
        answer.url = answered_.toEncoded().toStdString();
        const auto add = [&](const QString &url, int status) {
            QtPart part;
            part.url = url.toStdString();
            part.status = status;
            answer.parts.push_back(part);
        };
        for (const QUrl &file : interceptor_.local_parts()) {
            add(QString::fromLatin1(file.toEncoded()), 0);
        }
        for (auto part = missing_.begin(); part != missing_.end(); ++part) {
            if (!part.key().startsWith(QLatin1String("file:"))) {
                add(part.key(), part.value());
            }
        }
        return answer;
    }

    /// Ask for the page.  `finish_load` waits for it, and others can be waited for
    /// before.
    void start_load(const QtPageRequest &request) {
        add_cookies(request);
        if (!request.requests.proxy.login_url.empty()) {
            log_in_to_proxy(to_qstring(request.requests.proxy.login_url));
        }
        connect(this, &QWebEnginePage::loadFinished, this, [this](bool ok) {
            // Where the page goes later is not what the user asked for.
            if (!loaded_) {
                loaded_ = true;
                ok_ = ok;
                since_load_.start();
                interceptor_.page_has_loaded();
            }
        });
        load(http_request(request));
        // Nobody sees it, but Chromium slows down the timers of hidden pages.
        // It has to be told after there is something to show.
        setVisible(true);
    }

    /// Wait for the page, and for its scripts.
    void finish_load(const QtPageRequest &request) {
        wait_until([&] { return loaded_; });
        login_.check();
        // A page that is not let go to a file is shown as far as it got, and the
        // one that says that there was an error is a page too.
        if (!ok_ && !interceptor_.stopped_page() &&
            (status_ < 400 || is_empty())) {
            throw NotLoaded(status_, status_ >= 400 ? std::string()
                                                    : error_.toStdString());
        }

        // The original's order: scripts, window.status, delay.  Another page may have
        // been printed since this one was loaded.
        qint64 waited = since_load_.elapsed();
        if (request.enable_javascript) {
            if (!request.run_scripts.empty() || !request.window_status.empty()) {
                waited = 0;
            }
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
        pause(static_cast<qint64>(request.js_delay_ms) - waited);
        login_.check();
        if (!request.style_script.empty()) {
            // The page may have thrown it away.
            evaluate(to_qstring(request.style_script),
                     QWebEngineScript::ApplicationWorld);
        }
    }

    const QtRequests &requests() const { return interceptor_.requests(); }

    /// What the script for it writes to the console starts with this, which the page
    /// does not know.  See `missing_parts.js`.
    const QString &token() const { return token_; }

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
        QEventLoop loop;
        QTimer poll;
        connect(&poll, &QTimer::timeout, &loop, [&] {
            if (crashed_ || done()) {
                loop.quit();
            }
        });
        poll.start(5);
        while (!done()) {
            if (crashed_) {
                throw std::runtime_error(
                    "Qt WebEngine: the process that renders the page ended");
            }
            loop.exec();
        }
    }

    void pause(qint64 milliseconds) {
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
        if (message.startsWith(token_)) {
            add_missing(message.mid(token_.size()));
        } else if (debug_javascript_) {
            std::fprintf(stderr, "%s:%d %s\n", qUtf8Printable(source), line,
                         qUtf8Printable(message));
        }
    }

  private:
    /// `part` is the status and the URL of a part of the page.
    void add_missing(const QString &part) {
        const int status = part.section(QLatin1Char(' '), 0, 0).toInt();
        const QString url = part.section(QLatin1Char(' '), 1);
        if (status > 0 && status < 400) {
            missing_.remove(url);
        } else if (status > 0 || !missing_.contains(url)) {
            missing_.insert(url, status);
        }
    }

    /// Whether the page has nothing in it.
    bool is_empty() {
        return evaluate(QStringLiteral("document.documentElement.outerHTML"),
                        QWebEngineScript::ApplicationWorld)
                   .toString() ==
               QLatin1String("<html><head></head><body></body></html>");
    }

    /// Make Chromium know that the proxy takes the password.
    void log_in_to_proxy(const QString &url) {
        QWebEnginePage page(profile());
        connect(&page, &QWebEnginePage::proxyAuthenticationRequired, this,
                [this](const QUrl &asked, QAuthenticator *authenticator,
                       const QString &) {
                    login_.answer_proxy(asked, authenticator);
                });
        bool loaded = false;
        connect(&page, &QWebEnginePage::loadFinished, this,
                [&](bool) { loaded = true; });
        page.load(QUrl(url));
        QElapsedTimer timer;
        timer.start();
        // Whatever else the proxy says, it has taken the password.
        wait_until([&] { return loaded || timer.elapsed() > 10000; });
        login_.check();
    }

    /// Give the page the cookies of the user, which its scripts see too.
    void add_cookies(const QtPageRequest &request) {
        const QtRequests &requests = request.requests;
        if (requests.sends_cookie_header) {
            return;
        }
        const QUrl url(to_qstring(request.url));
        QWebEngineCookieStore *store = profile()->cookieStore();
        std::size_t added = 0;
        const auto connection =
            connect(store, &QWebEngineCookieStore::cookieAdded, this,
                    [&](const QNetworkCookie &) { ++added; });
        std::size_t wanted = 0;
        for (const rust::String &domain : requests.cookie_domains) {
            for (const QtPair &pair : requests.cookies) {
                QNetworkCookie cookie(to_bytes(pair.name),
                                      to_bytes(pair.value));
                cookie.setPath(QStringLiteral("/"));
                // Without a domain it is for this host only.
                if (domain.size() > 0 && domain.data()[0] == '.') {
                    cookie.setDomain(to_qstring(domain));
                }
                store->setCookie(cookie, url);
                ++wanted;
            }
        }
        QElapsedTimer timer;
        timer.start();
        wait_until([&] { return added >= wanted || timer.elapsed() > 10000; });
        disconnect(connection);
        if (added < wanted) {
            throw std::runtime_error(
                "Qt WebEngine did not take the cookies of --cookie");
        }
    }

    static QWebEngineHttpRequest http_request(const QtPageRequest &request) {
        QWebEngineHttpRequest http(QUrl(to_qstring(request.url)));
        const QtRequests &requests = request.requests;
        if (requests.is_post) {
            http.setMethod(QWebEngineHttpRequest::Post);
            for (const QtPair &header : requests.post_headers) {
                http.setHeader(to_bytes(header.name), to_bytes(header.value));
            }
            http.setPostData(
                QByteArray(reinterpret_cast<const char *>(requests.body.data()),
                           static_cast<int>(requests.body.size())));
        }
        return http;
    }

    Interceptor &interceptor_;
    Login &login_;
    bool debug_javascript_;
    const QString token_ = QUuid::createUuid().toString();
    /// The status of each part that did not load, by URL.
    QMap<QString, int> missing_;
    bool crashed_ = false;
    /// Whether the page that was asked for has loaded, how, and since when.
    bool loaded_ = false;
    bool ok_ = false;
    QElapsedTimer since_load_;
    /// How the last load of a page ended: the status of HTTP if that is an error,
    /// where the page is, and what Chromium says went wrong.
    int status_ = 0;
    QUrl answered_;
    QString error_;
};

void apply_settings(Page &page, const QtPageRequest &request) {
    QWebEngineSettings &settings = *page.settings();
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
    // Otherwise local pages get no style sheets, images or scripts from a
    // server.  What their scripts may read of it is still up to the server.
    settings.setAttribute(QWebEngineSettings::LocalContentCanAccessRemoteUrls,
                          true);
    // A page that does not load is an error, not a picture of an error page.
    settings.setAttribute(QWebEngineSettings::ErrorPageEnabled, false);
    if (request.minimum_font_size > 0) {
        settings.setFontSize(QWebEngineSettings::MinimumFontSize,
                             request.minimum_font_size);
    }
    if (!request.default_encoding.empty()) {
        settings.setDefaultTextEncoding(to_qstring(request.default_encoding));
    }
    const auto add_script = [&](const QString &source) {
        QWebEngineScript script;
        script.setInjectionPoint(QWebEngineScript::DocumentCreation);
        script.setWorldId(QWebEngineScript::ApplicationWorld);
        script.setRunsOnSubFrames(true);
        script.setSourceCode(source);
        page.scripts().insert(script);
    };
    if (!request.style_script.empty()) {
        add_script(to_qstring(request.style_script));
    }
    add_script(to_qstring(request.find_missing)
                   .replace(QLatin1String("TOKEN"), page.token()));
}

/// A page that loads in a view, with all that it needs.
class OpenPage {
  public:
    /// `request` and the others have to outlive it.
    OpenPage(const QtPageRequest &request, const FileGuard &files,
             const Requests &requests, const QSize &size, const QColor &background)
        : request_(request), interceptor_(files, requests, request.requests),
          login_(requests, request.requests),
          page_(&profile_, interceptor_, login_, request.debug_javascript) {
        profile_.setUrlRequestInterceptor(&interceptor_);
        apply_settings(page_, request);
        page_.setBackgroundColor(background);
        // Without a view its scripts see a width of 0.
        view_.setPage(&page_);
        view_.setAttribute(Qt::WA_DontShowOnScreen);
        view_.resize(size);
        view_.show();
        try {
            page_.start_load(request);
        } catch (const NotLoaded &) {
            // `finish_load` says so.
            error_ = std::current_exception();
        }
    }

    OpenPage(const OpenPage &) = delete;
    OpenPage &operator=(const OpenPage &) = delete;

    /// Wait for the page, and say in `answer` when it is not there.
    bool finish_load(QtAnswer &answer) {
        try {
            if (error_) {
                std::rethrow_exception(error_);
            }
            page_.finish_load(request_);
            return true;
        } catch (const NotLoaded &error) {
            answer.is_missing = true;
            answer.status = error.status();
            answer.message = error.what();
            return false;
        }
    }

    Page &page() { return page_; }
    QWebEngineView &view() { return view_; }

  private:
    const QtPageRequest &request_;
    // Each outlives what uses it.
    Interceptor interceptor_;
    Login login_;
    QWebEngineProfile profile_; // off the record
    Page page_;
    QWebEngineView view_;
    std::exception_ptr error_;
};

/// Resize the view and wait until the page has been laid out for it.
void resize(QWebEngineView &view, Page &page, const QSize &size) {
    view.resize(size);
    // Two animation frames after the resize the new layout is there.  The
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

/// Width and height of all of the page, which is at least as large as the view.
QSize content_size(Page &page) {
    const QVariantList size =
        page.evaluate(QStringLiteral(WK_PAGE_SIZE_SCRIPT),
                      QWebEngineScript::ApplicationWorld)
            .toList();
    if (size.size() != 2) {
        throw std::runtime_error(
            "Qt WebEngine: did not say how large the page is");
    }
    return QSize(size[0].toInt(), size[1].toInt());
}

/// Take a picture of the page as it is now.
///
/// The view shows a frame some time after Chromium has drawn it, and does not
/// say which one it shows.  So put a mark in the corner of the page, wait until
/// it is in the view, remove it, and wait until it is gone: that frame was
/// drawn after everything before this call.
QImage take_picture(QWebEngineView &view, Page &page) {
    const QColor mark = QColor::fromRgb(QRandomGenerator::global()->generate());
    const auto wait_for_mark = [&](bool expected) {
        QElapsedTimer timer;
        timer.start();
        for (;;) {
            const QImage image = view.grab().toImage();
            const bool there =
                !image.isNull() && image.pixelColor(0, 0).rgb() == mark.rgb();
            if (there == expected) {
                return image;
            }
            // Something of the page may cover the corner.
            if (expected && timer.elapsed() > 5000) {
                return image;
            }
            page.pause(20);
        }
    };
    page.evaluate(
        QStringLiteral(
            "window.mark = document.createElement('div');"
            "mark.style.cssText = 'all:initial;position:fixed;left:0;top:0;"
            "width:4px;height:4px;z-index:2147483647;background:%1';"
            "document.documentElement.appendChild(mark);")
            .arg(mark.name()),
        QWebEngineScript::ApplicationWorld);
    wait_for_mark(true);
    page.evaluate(QStringLiteral("mark.remove();"),
                  QWebEngineScript::ApplicationWorld);
    return wait_for_mark(false);
}

/// The answer to a page that asks for a style sheet: see screen_styles.js.
QString load_style_sheet(Page &page, QNetworkAccessManager &network,
                         const QUrl &url, const FileGuard &files,
                         const Requests &trusted) {
    if (!allows(files, url)) {
        return QStringLiteral("screenStyles(null)");
    }
    QNetworkRequest request(url);
    // Some servers send every browser something else.
    request.setHeader(QNetworkRequest::UserAgentHeader,
                      page.profile()->httpUserAgent());
    request.setTransferTimeout(30000);
    // What the page sent for it.
    const QtRequests &own = page.requests();
    if (own.repeat_headers) {
        for (const QtPair &header : own.headers) {
            request.setRawHeader(to_bytes(header.name), to_bytes(header.value));
        }
    }
    if (!own.cookie_header.empty() && trusts(trusted, url)) {
        request.setRawHeader("Cookie", to_bytes(own.cookie_header));
    }
    if (own.has_proxy) {
        // As the page did.
        QNetworkProxy proxy(QNetworkProxy::NoProxy);
        if (!is_local_server(url)) {
            proxy = to_qt(own.proxy);
            proxy.setUser(to_qstring(own.proxy.username));
            proxy.setPassword(to_qstring(own.proxy.password));
        }
        network.setProxy(proxy);
    }
    const std::unique_ptr<QNetworkReply> reply(network.get(request));
    page.wait_until([&] { return reply->isFinished(); });
    // As strict as browsers are with what comes from elsewhere.
    const bool is_css =
        url.isLocalFile()
            ? url.path().endsWith(QLatin1String(".css"), Qt::CaseInsensitive)
            : reply->header(QNetworkRequest::ContentTypeHeader)
                  .toString()
                  .startsWith(QLatin1String("text/css"), Qt::CaseInsensitive);
    if (reply->error() != QNetworkReply::NoError || !is_css) {
        return QStringLiteral("screenStyles(null)");
    }
    return QStringLiteral("screenStyles('%1', '%2')")
        .arg(QString::fromLatin1(reply->readAll().toBase64()),
             QString::fromLatin1(reply->url().toEncoded().toBase64()));
}

/// Make the page print with its screen styles, which Qt has no setting for.
/// Returns the URLs of what may still apply its print styles.
QStringList use_screen_styles(Page &page, const QString &script,
                              const FileGuard &files,
                              const Requests &trusted) {
    page.evaluate(script, QWebEngineScript::ApplicationWorld);
    QNetworkAccessManager network;
    Login login(trusted, page.requests());
    QObject::connect(&network, &QNetworkAccessManager::authenticationRequired,
                     [&](QNetworkReply *reply, QAuthenticator *authenticator) {
                         login.answer(reply->url(), false, authenticator);
                     });
    QString call = QStringLiteral("screenStyles()");
    for (;;) {
        const QString answer =
            page.evaluate(call, QWebEngineScript::ApplicationWorld).toString();
        call = QStringLiteral("screenStyles()");
        if (answer == QLatin1String("wait")) {
            page.pause(20);
        } else if (answer.startsWith(QLatin1String("load "))) {
            call = load_style_sheet(page, network, QUrl(answer.mid(5)), files,
                                    trusted);
        } else if (answer.startsWith(QLatin1String("done"))) {
            return answer.split(QLatin1Char('\n')).mid(1);
        } else {
            return {page.url().toString()};
        }
    }
}

/// Print a page that has loaded.
void print(Page &page, const QtPrintOptions &options, rust::Str screen_styles,
           rust::Str page_facts, const FileGuard &files,
           const Requests &requests, QtPrintedPage &printed) {
    if (!screen_styles.empty()) {
        const QString script = QString::fromUtf8(
            screen_styles.data(), static_cast<int>(screen_styles.size()));
        for (const QString &url : use_screen_styles(page, script, files, requests)) {
            printed.unread.push_back(url.toStdString());
        }
    }

    printed.facts =
        page.evaluate(QString::fromUtf8(page_facts.data(),
                                        static_cast<int>(page_facts.size())),
                      QWebEngineScript::ApplicationWorld)
            .toString()
            .toStdString();

    printed.is_wide = options.wide_from > 0 &&
                      content_size(page).width() > options.wide_from;
    const QtPdfGeometry &paper =
        printed.is_wide ? options.wide_paper : options.paper;

    // Chromium rounds down to whole points, and Qt replaces a size within
    // half a point of one it knows, such as A4, by its own, which is a
    // fraction less than that.  So stay more than half a point above.
    const auto inches = [](double mm) {
        return (qRound(mm * 72.0 / 25.4) + 0.6) / 72.0;
    };
    const QPageSize size(QSizeF(inches(paper.page_width_mm),
                                inches(paper.page_height_mm)),
                         QPageSize::Inch, QString(), QPageSize::ExactMatch);
    const QMarginsF margins(paper.margin_left_mm, paper.margin_top_mm,
                            paper.margin_right_mm, paper.margin_bottom_mm);
    QPageLayout layout(size, QPageLayout::Portrait, QMarginsF(),
                       QPageLayout::Millimeter);
    if (!layout.isValid() || !layout.setMargins(margins) ||
        layout.paintRect().isEmpty()) {
        throw std::runtime_error("the margins leave no room on the page");
    }

    // Otherwise the page's own @page rules win over the options.  Not an
    // element, which its content security policy could forbid.
    page.evaluate(
        QStringLiteral(
            "{ const sheet = new CSSStyleSheet(); sheet.replaceSync('@page {"
            "  size: %1in %2in !important;"
            "  margin: %3mm %4mm %5mm %6mm !important }');"
            "  document.adoptedStyleSheets ="
            "    [...document.adoptedStyleSheets, sheet] }")
            .arg(inches(paper.page_width_mm))
            .arg(inches(paper.page_height_mm))
            .arg(paper.margin_top_mm)
            .arg(paper.margin_right_mm)
            .arg(paper.margin_bottom_mm)
            .arg(paper.margin_left_mm),
        QWebEngineScript::ApplicationWorld);

    // Shared for the same reason as in `evaluate`.
    const auto pdf = std::make_shared<std::optional<QByteArray>>();
    page.printToPdf([pdf](const QByteArray &bytes) { *pdf = bytes; },
                    layout);
    page.wait_until([&] { return pdf->has_value(); });
    if ((*pdf)->isEmpty()) {
        throw std::runtime_error("Qt WebEngine: could not print the page");
    }
    printed.answer = page.answer();
    printed.pdf = to_rust(**pdf);
}

} // namespace

QtPicture render_png(const QtPageRequest &request,
                     const QtImageGeometry &geometry, const FileGuard &files,
                     const Requests &requests) {
    QtPicture picture;
    render_on_qt_thread(request.sandbox, [&] {
        const ProxyInUse proxy(request.requests);
        const QSize first_size(geometry.width,
                               geometry.height > 0 ? geometry.height : 10);
        OpenPage open(request, files, requests, first_size, Qt::white);
        if (!open.finish_load(picture.answer)) {
            return;
        }

        Page &page = open.page();
        QWebEngineView &view = open.view();
        QSize size = view.size();
        resize(view, page, size);
        if (geometry.smart_width && content_size(page).width() > size.width()) {
            size.setWidth(content_size(page).width());
            resize(view, page, size);
        }
        if (geometry.height <= 0) {
            size.setHeight(content_size(page).height());
            resize(view, page, size);
        }

        const QImage image = take_picture(view, page);
        QByteArray png;
        QBuffer buffer(&png);
        buffer.open(QIODevice::WriteOnly);
        if (image.isNull() || !image.save(&buffer, "PNG")) {
            throw std::runtime_error(
                "Qt WebEngine: could not take a picture of the page");
        }
        picture.answer = page.answer();
        picture.png = to_rust(png);
    });
    return picture;
}

rust::Vec<QtPrintedPage> render_pdfs(const QtPages &pages,
                                     const QtPrintOptions &options,
                                     rust::Str screen_styles,
                                     rust::Str page_facts) {
    rust::Vec<QtPrintedPage> printed;
    if (pages.count() == 0) {
        return printed;
    }
    render_on_qt_thread(pages.request(0).sandbox, [&] {
        // It is the same for all.
        const ProxyInUse proxy(pages.request(0).requests);
        std::deque<OpenPage> open;
        for (std::size_t index = 0; index < pages.count(); ++index) {
            // The next ones load while this one is printed.
            for (std::size_t next = index + open.size();
                 next < pages.count() && open.size() < options.open_pages; ++next) {
                // On screen the page is as wide as it will be on paper.  That is
                // white already.  Headers and footers are printed on their own, and
                // would cover the page.
                open.emplace_back(pages.request(next), pages.files(next),
                                  pages.requests(next),
                                  QSize(options.view_width, options.view_height),
                                  Qt::transparent);
            }
            QtPrintedPage page;
            page.is_wide = false;
            const bool is_there = open.front().finish_load(page.answer);
            if (is_there) {
                print(open.front().page(), options, screen_styles, page_facts,
                      pages.files(index), pages.requests(index), page);
            }
            open.pop_front();
            printed.push_back(std::move(page));
            if (!is_there && options.stop_at_error) {
                break;
            }
        }
    });
    return printed;
}

} // namespace wkhtmltopdf
