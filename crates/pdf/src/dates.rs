//! The date and the time as the original writes them in headers and footers.

use chrono::{DateTime, Local, Locale};

/// `[date]`, `[time]` and `[isodate]`.
pub(crate) struct Now {
    pub(crate) date: String,
    pub(crate) time: String,
    pub(crate) iso_date: String,
}

impl Now {
    pub(crate) fn new() -> Self {
        Self::at(&Local::now(), locale(&system_locale().unwrap_or_default()))
    }

    fn at(now: &DateTime<Local>, locale: Locale) -> Self {
        let write = |format: &str| now.format_localized(format, locale).to_string();
        let (date, time) = match locale {
            Locale::POSIX => (write("%-d %b %Y"), write("%H:%M:%S")),
            _ => {
                let half = write("%p");
                let has_halves = !half.is_empty() && write("%X").contains(&half);
                let date = if locale == Locale::en_US {
                    "%-m/%-d/%y"
                } else {
                    "%x"
                };
                let time = if has_halves { "%-I:%M %p" } else { "%H:%M" };
                (write(date), write(time))
            }
        };
        Self {
            date,
            time,
            iso_date: write("%Y-%m-%d"),
        }
    }
}

/// The name of the user's locale, such as `de_DE.UTF-8` or `de-DE`.
fn system_locale() -> Option<String> {
    let from_environment = ["LC_ALL", "LC_TIME", "LANG"]
        .iter()
        .flat_map(std::env::var)
        .find(|name| !name.is_empty());
    from_environment
        .filter(|_| cfg!(unix))
        .or_else(sys_locale::get_locale)
}

/// `POSIX`, which is also called `C`, if there is none of this name.
fn locale(name: &str) -> Locale {
    let name = name.split(['.', '@']).next().unwrap_or_default();
    // Some have the script between language and country: zh-Hans-CN.
    let mut parts = name.split(['-', '_']);
    let language = parts.next().unwrap_or_default();
    let country = parts.next_back().unwrap_or_default();
    Locale::try_from(format!("{language}_{country}").as_str()).unwrap_or(Locale::POSIX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn dates_and_times_are_those_of_the_original() {
        // As wkhtmltopdf 0.12.6.1 wrote them.
        for (name, date, time) in [
            ("C", "31 Dec 2026", "07:47:33"),
            ("C.UTF-8", "31 Dec 2026", "07:47:33"),
            ("", "31 Dec 2026", "07:47:33"),
            ("en_US.UTF-8", "12/31/26", "7:47 AM"),
        ] {
            let now = Local.with_ymd_and_hms(2026, 12, 31, 7, 47, 33).unwrap();
            let now = Now::at(&now, locale(name));
            assert_eq!(now.date, date, "{name}");
            assert_eq!(now.time, time, "{name}");
            assert_eq!(now.iso_date, "2026-12-31", "{name}");
        }
    }

    #[test]
    fn other_locales_have_their_own_dates() {
        let now = Local.with_ymd_and_hms(2026, 12, 31, 17, 47, 33).unwrap();
        // The original writes the year with two digits.
        let german = Now::at(&now, locale("de-DE"));
        assert_eq!(german.date, "31.12.2026");
        assert_eq!(german.time, "17:47");
        assert_eq!(locale("zh-Hans-CN"), Locale::zh_CN);
    }
}
