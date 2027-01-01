fn main() {
    // Declare has_webkit as a valid cfg for downstream check-cfg.
    println!("cargo::rustc-check-cfg=cfg(has_webkit)");
    #[cfg(feature = "qt-webkit")]
    build_qt_backend();

    // ── Native WebKit rendering backend ──────────────────────────────────
    //
    // macOS:  Always available (WebKit.framework is part of the OS SDK).
    // Linux:  Available when pkg-config finds webkit2gtk-4.1 (or 4.0).
    //
    // Sets the `has_webkit` cfg flag so Rust code can conditionally include
    // the webkit module.

    for source in [
        "include/webkit_render.h",
        "src/webkit_render_linux.c",
        "src/webkit_render_macos.m",
    ] {
        println!("cargo:rerun-if-changed={source}");
    }

    #[cfg(target_os = "macos")]
    {
        cc::Build::new()
            .file("src/webkit_render_macos.m")
            .include("include")
            .flag("-fobjc-arc")
            // Silence deprecation warnings from older Cocoa APIs.
            .flag("-Wno-deprecated-declarations")
            .compile("webkit_render");

        println!("cargo:rustc-link-lib=framework=WebKit");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=Network");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-cfg=has_webkit");
    }

    #[cfg(target_os = "linux")]
    {
        // Try webkit2gtk-4.1 first (GNOME 42+), then fall back to 4.0.
        let webkit = pkg_config::Config::new()
            .probe("webkit2gtk-4.1")
            .or_else(|_| pkg_config::Config::new().probe("webkit2gtk-4.0"));

        let gtk = pkg_config::Config::new().probe("gtk+-3.0");

        if let (Ok(wk), Ok(gt)) = (webkit, gtk) {
            let mut build = cc::Build::new();
            build.file("src/webkit_render_linux.c");
            build.include("include");

            for path in wk.include_paths.iter().chain(gt.include_paths.iter()) {
                build.include(path);
            }

            build.compile("webkit_render");

            println!("cargo:rustc-cfg=has_webkit");
        } else {
            // WebKitGTK not found — the `has_webkit` cfg will not be set and
            // the Rust code will fall back to BackendUnavailable.
            println!(
                "cargo:warning=webkit2gtk not found; WebKit backend disabled. \
                 Install webkit2gtk-4.1-dev (or webkit2gtk-4.0-dev) and \
                 libgtk-3-dev to enable it."
            );
        }
    }
}

/// Compile the Qt WebEngine backend and its bridge to Rust.
///
/// Qt 6 with the WebEngineWidgets module must be installed on the build host.
/// `qmake6` or `qmake` on the PATH, or in the QMAKE variable, says where.
#[cfg(feature = "qt-webkit")]
fn build_qt_backend() {
    let modules = [
        "Core",
        "Gui",
        "Widgets",
        "Network",
        "WebEngineCore",
        "WebEngineWidgets",
    ];
    let qt = qt_build_utils::QtBuild::new(modules.map(String::from).to_vec())
        .expect("the qt-webkit feature needs Qt 6 with WebEngineWidgets");

    let mut build = cxx_build::bridge("src/qt_webkit.rs");
    build
        .file("src/webkit_renderer.cpp")
        .include("include")
        .includes(qt.include_paths())
        .std("c++17")
        // What Qt's headers ask of Visual C++, which others do not know.
        .flag_if_supported("/Zc:__cplusplus")
        .flag_if_supported("/permissive-");
    for path in qt.framework_paths() {
        build.flag(format!("-F{}", path.display()));
    }
    // In this order: the linker drops libraries that nothing before them uses.
    build.compile("wkhtmltopdf_qt");
    qt.cargo_link_libraries(&mut build);

    println!("cargo:rerun-if-changed=src/qt_webkit.rs");
    println!("cargo:rerun-if-changed=src/webkit_renderer.cpp");
    println!("cargo:rerun-if-changed=include/wkhtmltopdf/webkit_renderer.h");
    println!("cargo:rerun-if-changed=include/webkit_render.h");
}
