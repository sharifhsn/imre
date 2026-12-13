//! Native date, local time, and ISO week conversions.
use super::*;
use crate::Word;
use crate::objects::logging::timed;

#[derive(Clone)]
pub(crate) struct Calendar(crate::ObjectOwner);

pub(crate) enum CalendarNumber {
    Int(Int),
    Float(f64),
}

/// Ordinal of the Monday in the ISO week containing January 4.
fn iso_week_one(year: i32) -> i32 {
    let jan4 = days_before_year(year) + 4;
    jan4 - (jan4 - 1) % 7
}

impl Calendar {
    pub(crate) fn datetime(fields: [i32; 8], zone: Option<&Self>) -> Result<Self, Error> {
        datetime_from_fields(fields, zone.map(|z| z.0.clone())).map(Self)
    }

    pub(crate) fn now(zone: Option<&Self>) -> Result<Self, Error> {
        let micros = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(delta) => delta.as_micros() as i128,
            Err(e) => (-(e.duration().as_nanos() as i128)).div_euclid(1000),
        };
        let seconds = i64::try_from(micros.div_euclid(1_000_000)).map_err(|_| timed::overflow())?;
        Self::from_timeval(seconds, micros.rem_euclid(1_000_000) as i32, zone)
    }

    fn from_timeval(seconds: i64, micros: i32, zone: Option<&Self>) -> Result<Self, Error> {
        let tm = timed::civil(seconds, zone.is_some())?;
        let year = tm.tm_year.checked_add(1900).ok_or_else(timed::overflow)?;
        let fields = [
            year,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec.min(59),
            micros,
            if zone.is_none() {
                conversion::local_fold(seconds)?
            } else {
                0
            },
        ];
        let value = Self::datetime(fields, zone)?;
        if let Some(zone) = zone {
            let adjustment = offset(&zone.0);
            if adjustment != 0 {
                return with(&value.0, |v| match v {
                    Value::Date { local, .. } => {
                        date(local.micros() + adjustment, Some(zone.0.clone())).map(Self)
                    }
                    _ => unreachable!(),
                });
            }
        }
        Ok(value)
    }

    pub(crate) fn iso_week_ordinal(year: i32, week: i32, day: i32) -> Result<i32, Error> {
        check(year, "year", 1, 9999)?;
        let first = iso_week_one(year);
        if !(1..=(iso_week_one(year + 1) - first) / 7).contains(&week) {
            return Err(Error::new(
                Kind::ValueError,
                format!("Invalid week: {week}"),
            ));
        }
        if !(1..=7).contains(&day) {
            return Err(Error::new(
                Kind::ValueError,
                format!("Invalid weekday: {day} (range is [1, 7])"),
            ));
        }
        Ok(first + (week - 1) * 7 + day - 1)
    }

    pub(crate) fn ordinal_fields(ordinal: i32) -> Result<[i32; 3], Error> {
        if ordinal < 1 {
            return Err(Error::new(Kind::ValueError, "ordinal must be >= 1"));
        }
        // Shift to March of year zero: leap day is then the last day of a year.
        // Complete 400-year cycles make this work for subclass years past 9999 too.
        let days = ordinal as u32 + 305;
        let cycle = days / 146_097;
        let day = days % 146_097;
        let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        let month = (5 * day + 2) / 153;
        let day = day - (153 * month + 2) / 5 + 1;
        let year = cycle * 400 + year + u32::from(month >= 10);
        let month = if month < 10 { month + 3 } else { month - 9 };
        Ok([year as i32, month as i32, day as i32])
    }

    /// Convert an ISO week date, including a final week that extends into year 10000.
    pub(crate) fn iso_week_date(year: i32, week: i32, weekday: i32) -> Option<[i32; 3]> {
        Self::ordinal_fields(Self::iso_week_ordinal(year, week, weekday).ok()?).ok()
    }

    /// Normalize ISO 24:00 before the receiving class validates the civil fields.
    pub(crate) fn iso_midnight(date: &mut [i32; 3], clock: &mut [i32; 4]) -> Result<(), Error> {
        let [year, month, day] = date;
        if clock[0] == 24 && *month <= 12 {
            // CPython's days-in-month table has a zero sentinel for month zero.
            let last = if *month == 0 {
                0
            } else {
                month_days(*year, *month)
            };
            if *day <= last {
                if clock[1..] != [0, 0, 0] {
                    return Err(Error::new(
                        Kind::ValueError,
                        "minute, second, and microsecond must be 0 when hour is 24",
                    ));
                }
                clock[0] = 0;
                *day += 1;
                if *day > last {
                    *day = 1;
                    *month += 1;
                    if *month > 12 {
                        *month = 1;
                        *year += 1;
                    }
                }
            }
        }
        Ok(())
    }
}

/// # Safety
/// A nonzero word holds a rooted fixed timezone for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_calendar_now(z: Word) -> *const Object {
    // SAFETY: a present zone stays rooted until the calendar owns it.
    let zone = (z != 0).then(|| Calendar(unsafe { retain(z as *const Object) }));
    rc_result(Calendar::now(zone.as_ref()).map(|datetime| datetime.0))
}
