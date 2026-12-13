//! Order statistics keep the input intact. Ties select the first value,
//! including the original spelling or sign of zero.
use super::*;
use crate::objects::{mappings::IntKey, stdlib::stable_sort, words::Words};
use std::hash::Hash;

fn modes<K: Eq + Hash>(keys: impl Iterator<Item = K>, op: Statistic) -> Result<Vec<usize>> {
    let mut counts = std::collections::HashMap::new();
    let mut order = Vec::new();
    let mut max = 0;
    for (i, key) in keys.enumerate() {
        let j = *counts.entry(key).or_insert_with(|| {
            order.push((i, 0usize));
            order.len() - 1
        });
        order[j].1 += 1;
        max = max.max(order[j].1);
    }
    if max == 0 && op == Mode {
        return Err(error("no mode for empty data"));
    }
    Ok(order
        .into_iter()
        .filter_map(|(i, n)| (n == max).then_some(i))
        .take(if op == Mode { 1 } else { usize::MAX })
        .collect())
}

fn word_modes(op: Statistic, kind: u32, mut values: impl Iterator<Item = usize>) -> usize {
    if op == Mode {
        return values.next().unwrap();
    }
    let mut out = Words::new(kind);
    out.values.extend(values);
    crate::ObjectOwner::into_raw(out.into_object()) as usize
}

pub(super) fn string_modes(data: &Words, op: Statistic) -> Result<usize> {
    let hits = modes(data.strings().map(|(_, s)| s.as_str()), op)?;
    let words = hits.into_iter().map(|i| {
        // SAFETY: data.strings checked the layout and the list still owns each string.
        unsafe { WordKind::STR.acquire(data.values[i]).into_word() }
    });
    Ok(word_modes(op, 3, words))
}

fn numeric_modes(data: Data<'_>, op: Statistic) -> Result<usize> {
    match data {
        Data::Ints(xs) => {
            let hits = modes(xs.iter().cloned().map(IntKey), op)?;
            if op == Mode {
                return Ok(xs[hits[0]].clone().into_raw());
            }
            Ok(crate::new_list(hits.into_iter().map(|i| xs[i].clone()).collect()) as usize)
        }
        Data::Floats(xs) => {
            let hits = modes(
                xs.iter().map(|&word| {
                    let x = f64::from_bits(word as u64);
                    if x == 0.0 { 0 } else { word }
                }),
                op,
            )?;
            Ok(word_modes(op, 7, hits.into_iter().map(|i| xs[i])))
        }
    }
}

pub(super) fn numeric(data: Data<'_>, op: Statistic, extra: usize) -> Result<usize> {
    // A native float slot preserves bits but has no object identity. NaNs
    // can compare unequal even to themselves and offer no total ordering.
    if let Data::Floats(xs) = data
        && xs.iter().any(|&x| f64::from_bits(x as u64).is_nan())
    {
        return Err(error(
            "remove NaNs before computing modes or order statistics",
        ));
    }
    if matches!(op, Mode | Multimode) {
        return numeric_modes(data, op);
    }
    let len = data.len();
    let mut order: Vec<_> = (0..len).collect();
    let cmp = |&i: &usize, &j: &usize| match data {
        Data::Ints(xs) => xs[i].cmp(&xs[j]),
        Data::Floats(xs) => f64::from_bits(xs[i] as u64)
            .partial_cmp(&f64::from_bits(xs[j] as u64))
            .expect("NaNs excluded before sorting"),
    };
    stable_sort(&mut order, cmp);
    if matches!(op, Quantiles | QuantilesInclusive) {
        // SAFETY: n is the rooted integer operand of a quantiles call.
        let count = unsafe { Int::borrow(extra) };
        return quantiles(data, &order, op, &count);
    }
    if len == 0 {
        return Err(error("no median for empty data"));
    }
    let middle = order[len / 2];
    let low = order[(len - 1) / 2];
    if op == MedianGrouped {
        let i = order.partition_point(|j| cmp(j, &middle).is_lt());
        let f = order[i..].partition_point(|j| !cmp(j, &middle).is_gt());
        let interval = f64::from_bits(extra as u64);
        let lower = data.float(middle)? - interval / 2.0;
        let grouped = lower + interval * (len as f64 / 2.0 - i as f64) / f as f64;
        return Ok(grouped.to_bits() as usize);
    }
    if op == Median && len.is_multiple_of(2) {
        return match data {
            Data::Ints(xs) => Ok(boxed_float(floats::ratio(
                &xs[low].add(&xs[middle]),
                &Int::from(2),
            )?)),
            Data::Floats(_) => {
                Ok(((data.float(low)? + data.float(middle)?) / 2.0).to_bits() as usize)
            }
        };
    }
    let idx = if op == MedianLow { low } else { middle };
    Ok(match data {
        Data::Ints(xs) if op == Median => boxed_int(&xs[idx]),
        Data::Ints(xs) => xs[idx].clone().into_raw(),
        Data::Floats(xs) => xs[idx],
    })
}

fn quantiles(data: Data<'_>, order: &[usize], op: Statistic, count: &Int) -> Result<usize> {
    if count.cmp(&Int::from(1)).is_lt() {
        return Err(error("n must be at least 1"));
    }
    if order.is_empty() {
        return Err(error("must have at least one data point"));
    }
    let Some(n) = count
        .as_small()
        .filter(|&i| i as usize <= crate::MAX_LIST_LEN)
    else {
        return Err(Error::memory_error());
    };
    let mut out = Words::new(7);
    out.values
        .try_reserve_exact(n as usize - 1)
        .map_err(|_| Error::memory_error())?;
    if order.len() == 1 {
        out.values
            .resize(n as usize - 1, data.float(0)?.to_bits() as usize);
    } else {
        // Exclusive cuts may extrapolate beyond either endpoint.
        let exclusive = op == Quantiles;
        let m = order.len() as i128 + if exclusive { 1 } else { -1 };
        for i in 1..n {
            let pos = i128::from(i) * m;
            let mut j = pos / i128::from(n);
            if exclusive {
                j = j.clamp(1, order.len() as i128 - 1);
            }
            let delta = (pos - j * i128::from(n)) as i64;
            let start = j as usize - usize::from(exclusive);
            let (a, b) = (order[start], order[start + 1]);
            let q = match data {
                Data::Ints(xs) => {
                    let left = crate::integer_binary(&xs[a], &Int::from(n - delta), 2)?;
                    let right = crate::integer_binary(&xs[b], &Int::from(delta), 2)?;
                    floats::ratio(&left.add(&right), count)?
                }
                Data::Floats(_) => {
                    (data.float(a)? * (n - delta) as f64 + data.float(b)? * delta as f64) / n as f64
                }
            };
            out.values.push(q.to_bits() as usize);
        }
    }
    Ok(crate::ObjectOwner::into_raw(out.into_object()) as usize)
}

#[test]
fn reject_nan_ordering_and_identity() {
    let words = [0.0, -2.0, f64::NAN, f64::NAN].map(|x| x.to_bits() as usize);
    for op in [
        Median,
        MedianLow,
        MedianHigh,
        MedianGrouped,
        Quantiles,
        QuantilesInclusive,
        Mode,
        Multimode,
    ] {
        let n = Int::from(4);
        let err = numeric(Data::Floats(&words), op, n.0).unwrap_err();
        assert!(err.is_kind(Kind::StatisticsError));
    }
}
