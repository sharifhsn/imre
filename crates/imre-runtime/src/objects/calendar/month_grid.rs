//! Month grids own four to six ordinary, independently mutable week lists.
use super::*;
use crate::Int;
use crate::Word;
use crate::objects::words::WordKind;
use std::sync::atomic::{AtomicU8, Ordering};

// The public module setter updates this state for every subsequent grid.
static FIRST_WEEKDAY: AtomicU8 = AtomicU8::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn imre_calendar_firstweekday() -> Word {
    Int::from(i64::from(FIRST_WEEKDAY.load(Ordering::Relaxed))).into_raw()
}

fn argument_error(kind: exceptions::Kind, message: String, value: &Int) -> Error {
    // SAFETY: the caller keeps the integer rooted while the exception acquires its argument.
    Error::object_argument(kind, message, unsafe { WordKind::new(2).acquire(value.0) })
}

/// # Safety
/// The caller keeps the exact integer argument live throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_calendar_setfirstweekday(value: Word) -> u8 {
    // SAFETY: the checked caller supplies a rooted Python integer.
    let value = unsafe { Int::borrow(value) };
    if let Some(day @ 0..=6) = value.to_i64() {
        FIRST_WEEKDAY.store(day as u8, Ordering::Relaxed);
    } else {
        argument_error(
            exceptions::Kind::IllegalWeekdayError,
            format!(
                "bad weekday number {}; must be 0 (Monday) to 6 (Sunday)",
                *value
            ),
            &value,
        )
        .raise();
    }
    0
}

/// Map arbitrary-size signed Python integers onto a positive Gregorian or weekday cycle.
fn cycle_index(value: &Int, period: i32) -> i32 {
    if let Some(value) = value.to_i64() {
        return value.rem_euclid(i64::from(period)) as i32;
    }
    (value.big().as_ref() % period)
        .to_i32()
        .unwrap()
        .rem_euclid(period)
}

fn month_grid(year: &Int, month: &Int, firstweekday: i32) -> exceptions::Result<*const Object> {
    let Some(month @ 1..=12) = month.to_i64() else {
        return Err(argument_error(
            exceptions::Kind::IllegalMonthError,
            format!("bad month number {month}; must be 1-12"),
            month,
        ));
    };
    // Each Gregorian cycle has 146097 days, a whole number of weeks. Reduce
    // even unbounded Python years before entering the ordinary date arithmetic.
    let year = 2000 + cycle_index(year, 400);
    let month = month as i32;
    let first = ((ordinal(year, month, 1) - 1) % 7) as i32;
    let offset = (first - firstweekday).rem_euclid(7);
    let days = month_days(year, month);
    let mut rows = Words::new(4);
    rows.values
        .try_reserve_exact(((offset + days + 6) / 7) as usize)
        .map_err(|_| Error::memory_error())?;
    for start in (1 - offset..=days).step_by(7) {
        let mut values = Vec::new();
        values
            .try_reserve_exact(7)
            .map_err(|_| Error::memory_error())?;
        values.extend(
            (start..start + 7)
                .map(|day| Int::from(i64::from(if (1..=days).contains(&day) { day } else { 0 }))),
        );
        let week = crate::ListOwner::try_new(crate::List::new(values))
            .map_err(|_| Error::memory_error())?;
        rows.values
            .push(crate::to_word(crate::ListOwner::into_raw(week) as usize));
    }
    Ok(crate::ObjectOwner::into_raw(rows.into_object()))
}

/// # Safety
/// Both words are exact integers rooted by the checked caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_calendar_month_grid(year: Word, month: Word) -> *const Object {
    // SAFETY: both inputs remain owned by the caller until the result is returned.
    let (year, month) = unsafe { (Int::borrow(year), Int::borrow(month)) };
    finish(
        month_grid(
            &year,
            &month,
            i32::from(FIRST_WEEKDAY.load(Ordering::Relaxed)),
        ),
        std::ptr::null(),
    )
}

/// # Safety
/// The checked caller roots all three exact integer arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_calendar_instance_grid(
    year: Word,
    month: Word,
    firstweekday: Word,
) -> *const Object {
    // SAFETY: all inputs remain owned by the caller until the result is returned.
    let (year, month, firstweekday) = unsafe {
        (
            Int::borrow(year),
            Int::borrow(month),
            Int::borrow(firstweekday),
        )
    };
    finish(
        month_grid(&year, &month, cycle_index(&firstweekday, 7)),
        std::ptr::null(),
    )
}
