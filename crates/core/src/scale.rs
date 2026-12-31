//! How large a page is printed.
//!
//! The original lays a page out for a width of 1.25 times the paper and shrinks
//! it to fit: "smart shrinking".  At its 96 dpi a CSS pixel is then 0.6 points
//! wide, not the 0.75 that CSS says.  What is wider still is shrunk more, down
//! to 0.375 points, and cut off beyond that.  `--disable-smart-shrinking` prints
//! 0.75 points, always.
//!
//! The engines have ranges of their own ([`EngineScale`]), which cannot be set.
//! So a page is printed on paper that is larger or smaller than the one asked
//! for, and the finished PDF is scaled to the right size.

use wkhtmltopdf_settings::{LoadPage, Web};

use crate::renderer::{PageGeometry, RenderError};

/// The sizes a CSS pixel may have on paper, in points.  It has the largest,
/// unless the page is too wide for the paper then.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrintScale {
    largest: f64,
    smallest: f64,
}

/// The sizes a CSS pixel has on paper when an engine prints, in points.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EngineScale {
    largest: f64,
    smallest: f64,
}

impl EngineScale {
    /// WebKit.framework and WebKitGTK.
    #[cfg(any(has_webkit, test))]
    pub(crate) const WEBKIT: Self = Self {
        largest: 0.8,
        smallest: 0.5,
    };
    /// Chrome and Qt WebEngine.
    pub(crate) const CHROMIUM: Self = Self {
        largest: 0.75,
        smallest: 0.5,
    };
}

/// What an engine's PDF has to be scaled by.  The paper that it prints on is
/// larger or smaller by the inverse: see [`PageGeometry::before_scaling`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PaperScale {
    pub(crate) normal: f64,
    /// For pages wider than a number of CSS pixels, another factor.
    pub(crate) wide: Option<(f64, f64)>,
}

impl PaperScale {
    /// The factor for a page of this width in CSS pixels.
    pub(crate) fn for_width(&self, width: f64) -> f64 {
        match self.wide {
            // Engines give the width in whole pixels.
            Some((limit, scale)) if width > limit.ceil() => scale,
            _ => self.normal,
        }
    }
}

impl Default for PrintScale {
    fn default() -> Self {
        Self {
            largest: 0.75 / 1.25,
            smallest: 0.75 / 2.0,
        }
    }
}

impl PrintScale {
    /// What `--zoom` and `--disable-smart-shrinking` ask for.
    pub fn from_settings(web: &Web, load: &LoadPage) -> Result<Self, RenderError> {
        if !(load.zoom.is_finite() && load.zoom > 0.0) {
            return Err(RenderError::RenderFailed(format!(
                "--zoom has to be above 0, not {}",
                load.zoom
            )));
        }
        let Self { largest, smallest } = if web.enable_intelligent_shrinking {
            Self::default()
        } else {
            Self {
                largest: 0.75,
                smallest: 0.75,
            }
        };
        Ok(Self {
            largest: largest * load.zoom,
            smallest: smallest * load.zoom,
        })
    }

    /// Width and height in CSS pixels of what fits between the margins: the
    /// view that a page is loaded in.
    pub(crate) fn view(&self, geometry: &PageGeometry) -> (i32, i32) {
        let (width, height) = geometry.content_points();
        let pixels = |points: f64| ((points / self.largest) as i32).max(1);
        (pixels(width), pixels(height))
    }

    /// Points that a CSS pixel has on paper, for a page of this width in CSS
    /// pixels.
    pub(crate) fn points_per_pixel(&self, geometry: &PageGeometry, width: f64) -> f64 {
        (geometry.content_points().0 / width).clamp(self.smallest, self.largest)
    }

    /// How to make an engine print in this scale.
    pub(crate) fn paper(&self, geometry: &PageGeometry, engine: EngineScale) -> PaperScale {
        let normal = self.largest / engine.largest;
        // How far the engine shrinks a wide page on that paper.
        let reach = normal * engine.smallest;
        let wide = ((reach / self.smallest - 1.0).abs() > 1e-6).then(|| {
            let limit = geometry.content_points().0 / reach.max(self.smallest);
            (limit, self.smallest / engine.smallest)
        });
        PaperScale { normal, wide }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A4: PageGeometry = PageGeometry {
        page_width_mm: 210.0,
        page_height_mm: 297.0,
        margin_top_mm: 10.0,
        margin_right_mm: 10.0,
        margin_bottom_mm: 10.0,
        margin_left_mm: 10.0,
    };

    fn scale(zoom: f64, enable_intelligent_shrinking: bool) -> PrintScale {
        let web = Web {
            enable_intelligent_shrinking,
            ..Web::default()
        };
        let load = LoadPage {
            zoom,
            ..LoadPage::default()
        };
        PrintScale::from_settings(&web, &load).expect("a scale")
    }

    /// Points that a CSS pixel has in the finished PDF, for a page as wide as
    /// this many CSS pixels.
    fn points(scale: PrintScale, engine: EngineScale, width: f64) -> f64 {
        let paper = scale.paper(&A4, engine).for_width(width);
        let room = A4.content_points().0 / paper;
        paper * (room / width).clamp(engine.smallest, engine.largest)
    }

    #[test]
    fn pixels_are_as_large_as_in_the_original() {
        // Measured with wkhtmltopdf 0.12.6.1 on A4: width, points.
        let smart = [
            (400.0, 0.6),
            (800.0, 0.6),
            (900.0, 0.5975),
            (1000.0, 0.53775),
            (1200.0, 0.448125),
            (1500.0, 0.375),
            (4000.0, 0.375),
        ];
        for engine in [EngineScale::WEBKIT, EngineScale::CHROMIUM] {
            for (width, expected) in smart {
                let actual = points(PrintScale::default(), engine, width);
                assert!((actual - expected).abs() < 0.002, "{width}: {actual}");
                let said = PrintScale::default().points_per_pixel(&A4, width);
                assert!((said - actual).abs() < 0.001, "{width}: {said}");
                let actual = points(scale(1.0, false), engine, width);
                assert!((actual - 0.75).abs() < 1e-9, "{width}: {actual}");
                let zoomed = points(scale(2.0, true), engine, width / 2.0);
                assert!((zoomed - 2.0 * expected).abs() < 0.004, "{width}: {zoomed}");
            }
        }
    }

    #[test]
    fn the_view_is_as_wide_as_the_paper() {
        assert_eq!(PrintScale::default().view(&A4), (897, 1308));
        assert_eq!(scale(1.0, false).view(&A4), (718, 1046));
        assert_eq!(scale(2.0, true).view(&A4), (448, 654));
    }

    #[test]
    fn a_zoom_that_shows_nothing_is_an_error() {
        for zoom in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let load = LoadPage {
                zoom,
                ..LoadPage::default()
            };
            assert!(PrintScale::from_settings(&Web::default(), &load).is_err());
        }
    }
}
