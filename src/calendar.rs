//! XNYS regular trading sessions; the list and its version travel with the binary.
use crate::{
    error::{Error, Result},
    model::validate_date,
};
use std::sync::OnceLock;

const SESSIONS: &str = include_str!("../data-sources/xnys-sessions.txt");

pub(crate) fn sessions() -> &'static [&'static str] {
    static INDEX: OnceLock<Vec<&'static str>> = OnceLock::new();
    INDEX.get_or_init(|| SESSIONS.lines().collect())
}

/// The latest XNYS session strictly before `date` (the last completed
/// trading day when `date` is today).
pub fn last_session_before(date: &str) -> Result<String> {
    validate_date(date)?;
    if date <= "1990-01-02" || date > "2036-01-01" {
        return Err(Error::Invalid(
            "date outside exchange calendar range".into(),
        ));
    }
    let days = sessions();
    let index = days.partition_point(|day| *day < date);
    index
        .checked_sub(1)
        .and_then(|position| days.get(position))
        .map(|day| (*day).to_owned())
        .ok_or_else(|| Error::Invalid("no earlier exchange session".into()))
}

/// US Eastern civil date using the post-2007 transition rules.
pub fn eastern_date_for(instant: time::OffsetDateTime) -> Result<String> {
    let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
        .map_err(|error| Error::Invalid(error.to_string()))?;
    eastern_time_for(instant)?
        .date()
        .format(&format)
        .map_err(|error| Error::Invalid(error.to_string()))
}

/// US Eastern civil time, including the post-2007 daylight saving transitions.
pub fn eastern_time_for(instant: time::OffsetDateTime) -> Result<time::OffsetDateTime> {
    let now_utc = instant.to_offset(time::UtcOffset::UTC);
    let year = now_utc.year();
    let dst_start_date = nth_sunday_of_month(year, time::Month::March, 2)?;
    let dst_end_date = nth_sunday_of_month(year, time::Month::November, 1)?;
    let dst_start_time =
        time::Time::from_hms(7, 0, 0).map_err(|error| Error::Invalid(error.to_string()))?;
    let dst_end_time =
        time::Time::from_hms(6, 0, 0).map_err(|error| Error::Invalid(error.to_string()))?;
    let dst_start_utc = time::PrimitiveDateTime::new(dst_start_date, dst_start_time).assume_utc();
    let dst_end_utc = time::PrimitiveDateTime::new(dst_end_date, dst_end_time).assume_utc();
    let offset_hours: i8 = if now_utc >= dst_start_utc && now_utc < dst_end_utc {
        -4
    } else {
        -5
    };
    let offset = time::UtcOffset::from_hms(offset_hours, 0, 0)
        .map_err(|error| Error::Invalid(error.to_string()))?;
    Ok(now_utc.to_offset(offset))
}

fn nth_sunday_of_month(year: i32, month: time::Month, nth: u8) -> Result<time::Date> {
    let first = time::Date::from_calendar_date(year, month, 1)
        .map_err(|error| Error::Invalid(error.to_string()))?;
    let days_to_sunday: u8 = match first.weekday() {
        time::Weekday::Sunday => 0,
        time::Weekday::Monday => 6,
        time::Weekday::Tuesday => 5,
        time::Weekday::Wednesday => 4,
        time::Weekday::Thursday => 3,
        time::Weekday::Friday => 2,
        time::Weekday::Saturday => 1,
    };
    let base: u8 = match nth {
        1 => 1,
        2 => 8,
        _ => return Err(Error::Invalid("unsupported Sunday ordinal".into())),
    };
    let day = base.saturating_add(days_to_sunday);
    time::Date::from_calendar_date(year, month, day)
        .map_err(|error| Error::Invalid(error.to_string()))
}

/// A historical as-of date is inclusive. Exclude the capture day and later
/// dates so a same-day refresh cannot select an unfinished daily bar.
pub(crate) fn historical_price_end(as_of: &str, captured_at: &str) -> Result<String> {
    validate_date(as_of)?;
    if !("1990-01-02"..="2035-12-31").contains(&as_of) {
        return Err(Error::Invalid(
            "date outside exchange calendar range".into(),
        ));
    }
    let captured =
        time::OffsetDateTime::parse(captured_at, &time::format_description::well_known::Rfc3339)
            .map_err(|_| Error::Invalid("invalid market capture timestamp".into()))?;
    let today = eastern_date_for(captured)?;
    let days = sessions();
    let index = days.partition_point(|day| *day <= as_of && *day < today.as_str());
    index
        .checked_sub(1)
        .and_then(|position| days.get(position))
        .map(|day| (*day).to_owned())
        .ok_or_else(|| Error::Invalid("no completed exchange session".into()))
}

/// Count market sessions strictly after the closing price through the run date.
pub fn price_age(price_date: &str, as_of: &str) -> Result<u32> {
    validate_date(price_date)?;
    validate_date(as_of)?;
    if price_date > as_of || price_date < "1990-01-01" || as_of > "2035-12-31" {
        return Err(Error::Invalid(
            "price or run date outside exchange calendar range".into(),
        ));
    }
    let days = sessions();
    let price = days
        .binary_search(&price_date)
        .map_err(|_| Error::Invalid("closing price date is not an exchange session".into()))?;
    let after = days.partition_point(|day| *day <= as_of);
    u32::try_from(after.saturating_sub(price.saturating_add(1)))
        .map_err(|_| Error::Limit("calendar days".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_prices_include_the_selected_session_once() -> Result<()> {
        let capture = "2026-12-17T13:00:00Z";
        assert_eq!(historical_price_end("2026-12-16", capture)?, "2026-12-16");
        assert_eq!(historical_price_end("2026-12-17", capture)?, "2026-12-16");
        assert_eq!(historical_price_end("2026-12-18", capture)?, "2026-12-16");
        assert_eq!(historical_price_end("2026-12-13", capture)?, "2026-12-11");
        assert_eq!(
            historical_price_end("2026-12-25", "2026-12-28T12:00:00Z")?,
            "2026-12-24"
        );
        Ok(())
    }

    #[test]
    fn market_cutoff_uses_eastern_midnight_in_both_seasons() -> Result<()> {
        assert_eq!(
            historical_price_end("2026-12-16", "2026-12-17T04:59:59Z")?,
            "2026-12-15"
        );
        assert_eq!(
            historical_price_end("2026-12-16", "2026-12-17T05:00:00Z")?,
            "2026-12-16"
        );
        assert_eq!(
            historical_price_end("2026-06-10", "2026-06-11T03:59:59Z")?,
            "2026-06-09"
        );
        assert_eq!(
            historical_price_end("2026-06-10", "2026-06-11T04:00:00Z")?,
            "2026-06-10"
        );
        assert!(historical_price_end("2026-06-10", "bad").is_err());
        Ok(())
    }

    #[test]
    fn last_session_skips_weekends_and_holidays() -> Result<()> {
        // Saturday 2026-12-12 -> Friday 2026-12-11.
        assert_eq!(last_session_before("2026-12-12")?, "2026-12-11");
        // Monday 2026-12-14 -> Friday 2026-12-11.
        assert_eq!(last_session_before("2026-12-14")?, "2026-12-11");
        // Saturday 2026-12-26 -> Thursday 2026-12-24 (Christmas closed).
        assert_eq!(last_session_before("2026-12-26")?, "2026-12-24");
        Ok(())
    }
}
