//! The settings as text: how the original's options and its C library write
//! them, and how it reads them.
//!
//! [`FromStr`] reads a value and [`Display`] writes it.  What cannot be read is
//! an error, as in the original, never a default.

use std::fmt::{self, Display};
use std::str::FromStr;

use crate::{
    ColorMode, LoadErrorHandling, LogLevel, Orientation, PageSize, PrintResolution, Proxy,
    ProxyType, RenderBackend, Unit, UnitReal,
};

/// Give each variant its name.  They are read without regard to case.
macro_rules! names {
    ($type:ident { $($variant:ident = $name:literal),* $(,)? }) => {
        impl $type {
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                [$(Self::$variant),*]
                    .into_iter()
                    .find(|variant| variant.name().eq_ignore_ascii_case(name))
            }
        }

        impl Display for $type {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.name())
            }
        }

        impl FromStr for $type {
            type Err = String;

            fn from_str(name: &str) -> Result<Self, String> {
                Self::from_name(name)
                    .ok_or_else(|| format!("use one of {}", [$($name),*].join(", ")))
            }
        }
    };
}

names!(LogLevel {
    None = "none",
    Error = "error",
    Warn = "warn",
    Info = "info",
    Debug = "debug",
});

names!(RenderBackend {
    Printpdf = "printpdf",
    Qt = "qt",
    Chrome = "chrome",
    Webkit = "webkit",
});

names!(Orientation {
    Portrait = "Portrait",
    Landscape = "Landscape",
});

names!(ColorMode {
    Color = "color",
    Grayscale = "grayscale",
});

names!(PrintResolution {
    ScreenResolution = "screen",
    PrinterResolution = "printer",
    HighResolution = "high",
});

names!(LoadErrorHandling {
    Abort = "abort",
    Skip = "skip",
    Ignore = "ignore",
});

names!(PageSize {
    A0 = "A0",
    A1 = "A1",
    A2 = "A2",
    A3 = "A3",
    A4 = "A4",
    A5 = "A5",
    A6 = "A6",
    A7 = "A7",
    A8 = "A8",
    A9 = "A9",
    B0 = "B0",
    B1 = "B1",
    B2 = "B2",
    B3 = "B3",
    B4 = "B4",
    B5 = "B5",
    B6 = "B6",
    B7 = "B7",
    B8 = "B8",
    B9 = "B9",
    B10 = "B10",
    C5E = "C5E",
    Comm10E = "Comm10E",
    DLE = "DLE",
    Executive = "Executive",
    Folio = "Folio",
    Ledger = "Ledger",
    Legal = "Legal",
    Letter = "Letter",
    Tabloid = "Tabloid",
    Custom = "Custom",
});

/// Points in a didot point, as in Qt.  A cicero is 12 of them.
const DIDOT: f64 = 1.065826771;

impl FromStr for UnitReal {
    type Err = String;

    /// A number that is not negative, and a unit.  Without one it is in
    /// millimetres.
    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let end = text
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(text.len());
        let (number, unit) = text.split_at(end);
        let (scale, unit) = match unit.trim_start().to_ascii_lowercase().as_str() {
            "" | "mm" | "millimeter" => (1.0, Unit::Millimeter),
            "cm" | "centimeter" => (1.0, Unit::Centimeter),
            "m" | "meter" => (1000.0, Unit::Millimeter),
            "in" | "inch" => (1.0, Unit::Inch),
            "pt" | "point" => (1.0, Unit::Point),
            "pc" | "pica" => (1.0, Unit::Pica),
            "px" | "pixel" => (1.0, Unit::Pixel),
            "didot" => (DIDOT, Unit::Point),
            "cicero" => (12.0 * DIDOT, Unit::Point),
            _ => return Err("use a number and a unit, such as 10mm, 2.5cm or 1in".into()),
        };
        let value: f64 = number
            .parse()
            .map_err(|_| "it has to start with a number, such as 10mm")?;
        Ok(Self {
            value: value * scale,
            unit,
        })
    }
}

impl Display for UnitReal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let unit = match self.unit {
            Unit::Millimeter => "mm",
            Unit::Centimeter => "cm",
            Unit::Inch => "in",
            Unit::Point => "pt",
            Unit::Pica => "pica",
            Unit::Pixel => "px",
        };
        write!(f, "{}{unit}", self.value)
    }
}

impl FromStr for Proxy {
    type Err = String;

    /// `none`, or `[http://|socks5://][user[:password]@]host[:port]`.  An IPv6
    /// address is in brackets.
    fn from_str(text: &str) -> Result<Self, String> {
        /// What the original uses when none is given, for HTTP too.
        const DEFAULT_PORT: u16 = 1080;

        if text == "none" {
            return Ok(Self::default());
        }
        let (proxy_type, rest) = if let Some(rest) = text.strip_prefix("socks5://") {
            (ProxyType::Socks5, rest)
        } else {
            let rest = text
                .strip_prefix("http://")
                .or_else(|| text.strip_prefix("https://"));
            (ProxyType::Http, rest.unwrap_or(text))
        };
        let (login, address) = match rest.rsplit_once('@') {
            Some((login, address)) => (Some(login), address),
            None => (None, rest),
        };
        let (username, password) = match login.map(|login| login.split_once(':')) {
            Some(Some((user, password))) => (Some(user), Some(password)),
            Some(None) => (login, None),
            None => (None, None),
        };
        let (host, port) = match address.strip_prefix('[') {
            Some(address) => {
                let (host, port) = address
                    .split_once(']')
                    .ok_or("the bracket before the host is not closed")?;
                (host, port.strip_prefix(':'))
            }
            None => match address.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (address, None),
            },
        };
        if host.is_empty() {
            return Err("it names no host".into());
        }
        let port = match port {
            Some(port) => port
                .trim_end_matches('/')
                .parse()
                .map_err(|_| format!("'{port}' is not a port"))?,
            None => DEFAULT_PORT,
        };
        Ok(Self {
            proxy_type,
            host: Some(host.trim_end_matches('/').into()),
            port: Some(port),
            username: username.map(Into::into),
            password: password.map(Into::into),
        })
    }
}

impl Display for Proxy {
    /// Nothing for no proxy.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = match self.proxy_type {
            ProxyType::None => return Ok(()),
            ProxyType::Http => "http",
            ProxyType::Socks5 => "socks5",
        };
        write!(f, "{scheme}://")?;
        if let Some(user) = &self.username {
            write!(f, "{user}")?;
            if let Some(password) = &self.password {
                write!(f, ":{password}")?;
            }
            write!(f, "@")?;
        }
        let host = self.host.as_deref().unwrap_or_default();
        if host.contains(':') {
            write!(f, "[{host}]")?;
        } else {
            write!(f, "{host}")?;
        }
        match self.port {
            Some(port) => write!(f, ":{port}"),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_without_regard_to_case() {
        assert_eq!("landscape".parse(), Ok(Orientation::Landscape));
        assert_eq!("LETTER".parse(), Ok(PageSize::Letter));
        assert_eq!("comm10e".parse(), Ok(PageSize::Comm10E));
        assert_eq!("Debug".parse(), Ok(LogLevel::Debug));
        assert_eq!(PageSize::Comm10E.to_string(), "Comm10E");
    }

    #[test]
    fn unknown_names_are_errors() {
        let error = "sideways".parse::<Orientation>().unwrap_err();
        assert_eq!(error, "use one of Portrait, Landscape");
        assert!("".parse::<PageSize>().is_err());
        assert!("A44".parse::<PageSize>().is_err());
    }

    #[test]
    fn lengths_are_read_in_every_unit() {
        for (text, value, unit) in [
            ("10", 10.0, Unit::Millimeter),
            ("10mm", 10.0, Unit::Millimeter),
            ("  2.5 CM ", 2.5, Unit::Centimeter),
            ("0.5meter", 500.0, Unit::Millimeter),
            ("1in", 1.0, Unit::Inch),
            (".5inch", 0.5, Unit::Inch),
            ("72pt", 72.0, Unit::Point),
            ("6pc", 6.0, Unit::Pica),
            ("100px", 100.0, Unit::Pixel),
            ("2cicero", 24.0 * DIDOT, Unit::Point),
        ] {
            let length: UnitReal = text.parse().expect(text);
            assert!((length.value - value).abs() < 1e-9, "{text}: {length}");
            assert_eq!(length.unit, unit, "{text}");
            let again: UnitReal = length.to_string().parse().expect("what was written");
            assert_eq!(again.value, length.value, "{text}");
            assert_eq!(again.unit, length.unit, "{text}");
        }
    }

    #[test]
    fn what_is_no_length_is_an_error() {
        for text in ["", "mm", "abc", "-5mm", "1.2.3mm", "10 parsecs", "."] {
            assert!(text.parse::<UnitReal>().is_err(), "{text}");
        }
    }

    #[test]
    fn proxies_are_read_and_written() {
        for (text, written) in [
            ("proxy", "http://proxy:1080"),
            ("proxy:3128", "http://proxy:3128"),
            ("http://proxy:3128/", "http://proxy:3128"),
            ("https://proxy:3128", "http://proxy:3128"),
            ("socks5://me@proxy", "socks5://me@proxy:1080"),
            ("http://me:p@ss@proxy:80", "http://me:p@ss@proxy:80"),
            ("http://[::1]:8080", "http://[::1]:8080"),
            ("none", ""),
        ] {
            let proxy: Proxy = text.parse().expect(text);
            assert_eq!(proxy.to_string(), written);
        }
        let proxy: Proxy = "http://me:secret@[::1]:8080".parse().expect("a proxy");
        assert_eq!(proxy.proxy_type, ProxyType::Http);
        assert_eq!(proxy.host.as_deref(), Some("::1"));
        assert_eq!(proxy.port, Some(8080));
        assert_eq!(proxy.username.as_deref(), Some("me"));
        assert_eq!(proxy.password.as_deref(), Some("secret"));
    }

    #[test]
    fn what_is_no_proxy_is_an_error() {
        for text in ["", "http://", "proxy:", "proxy:99999", "proxy:x", "[::1"] {
            assert!(text.parse::<Proxy>().is_err(), "{text}");
        }
    }
}
