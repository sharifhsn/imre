//! Comparison scheduling is observable. A callback can raise on a specific
//! invocation, mutate an external object, or log both arguments. Match the
//! CPython 3.14 run detection and powersort schedule for these callbacks.
//! Scalar sorts without user code use their own ordering functions.
use smallvec::SmallVec;

const GALLOP: usize = 7;

#[derive(Copy, Clone)]
struct Run {
    start: usize,
    end: usize,
    power: u32,
}

impl Run {
    fn len(self) -> usize {
        self.end - self.start
    }

    // Depth of the first binary partition that separates adjacent midpoints.
    // Both numerators have denominator 2*n. Use u128 for the doubled indices.
    fn boundary(self, next: Run, n: usize) -> u32 {
        let point = |r: Run| r.start as u128 + r.end as u128;
        let (mut a, mut b) = (point(self), point(next));
        let n = n as u128;
        let mut depth = 1;
        while (a < n) == (b < n) {
            a = 2 * (a % n);
            b = 2 * (b % n);
            depth += 1;
        }
        depth
    }
}

type Pending = SmallVec<[Run; 8]>;
type Scratch<T> = SmallVec<[T; 32]>;

pub(super) fn sort_by_less<T: Copy, E>(
    values: &mut [T],
    reverse: bool,
    mut less: impl FnMut(T, T) -> Result<bool, E>,
    allocation_error: impl FnOnce() -> E,
) -> Result<(), E> {
    let n = values.len();
    if n < 2 {
        return Ok(());
    }
    let mut minimum = n;
    let mut round_up = 0;
    while minimum >= 64 {
        round_up |= minimum & 1;
        minimum >>= 1;
    }
    minimum += round_up;
    let mut scratch = Scratch::new();
    let mut stack = Pending::new();
    if (minimum < n && scratch.try_reserve_exact(n).is_err())
        || stack.try_reserve_exact(n.div_ceil(minimum)).is_err()
    {
        return Err(allocation_error());
    }
    if reverse {
        values.reverse();
    }
    let result = schedule(values, minimum, &mut stack, &mut scratch, &mut less);
    if reverse {
        values.reverse();
    }
    result
}

/// Scan the initial nondecreasing prefix first. A plateau that precedes
/// a decrease belongs to the downward run. Reverse equal subruns before
/// reversing that run so that equal elements retain their input order.
fn ascending<T: Copy, E>(
    v: &mut [T],
    less: &mut impl FnMut(T, T) -> Result<bool, E>,
) -> Result<usize, E> {
    let mut n = 1;
    while n < v.len() && !less(v[n], v[n - 1])? {
        n += 1;
    }
    if n == v.len() {
        return Ok(n);
    }
    if n > 1 {
        if less(v[0], v[n - 1])? {
            return Ok(n);
        }
        v[..n].reverse();
    }
    let mut ties = n;
    n += 1;
    while n < v.len() {
        if less(v[n], v[n - 1])? {
            v[ties..n].reverse();
            ties = n;
        } else if less(v[n - 1], v[n])? {
            break;
        }
        n += 1;
    }
    v[ties..n].reverse();
    v[..n].reverse();
    // Recheck the boundary against the new high end of the run.
    while n < v.len() && !less(v[n], v[n - 1])? {
        n += 1;
    }
    Ok(n)
}

fn schedule<T: Copy, E>(
    values: &mut [T],
    minimum: usize,
    stack: &mut Pending,
    scratch: &mut Scratch<T>,
    less: &mut impl FnMut(T, T) -> Result<bool, E>,
) -> Result<(), E> {
    let mut threshold = GALLOP;
    let mut start = 0;
    while start < values.len() {
        let v = &mut values[start..];
        let prefix = ascending(v, less)?;
        let len = prefix.max(minimum.min(v.len()));
        for i in prefix..len {
            // Do not move an owner until all comparisons for this pivot succeed.
            let mut lo = 0;
            let mut hi = i;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if less(v[i], v[mid])? {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            v[lo..=i].rotate_right(1);
        }
        let next = Run {
            start,
            end: start + len,
            power: 0,
        };
        if let Some(previous) = stack.last() {
            let power = previous.boundary(next, values.len());
            while stack.len() >= 2 && stack[stack.len() - 2].power > power {
                let i = stack.len() - 2;
                merge(values, stack, i, scratch, less, &mut threshold)?;
            }
            stack.last_mut().unwrap().power = power;
        }
        stack.push(next);
        start = next.end;
    }
    while stack.len() > 1 {
        let mut i = stack.len() - 2;
        if i > 0 && stack[i - 1].len() < stack[i + 1].len() {
            i -= 1;
        }
        merge(values, stack, i, scratch, less, &mut threshold)?;
    }
    Ok(())
}
/// Find the partition of a run by probing exponentially from the active
/// end and then bisecting in ordinary index order. The direction and the
/// orientation of the predicate both matter to an observable comparator.
fn boundary<T: Copy, E>(
    v: &[T],
    back: bool,
    mut before: impl FnMut(T) -> Result<bool, E>,
) -> Result<usize, E> {
    let mut lo = 0;
    let mut hi = v.len();
    let mut offset = 0;
    while offset < v.len() {
        let i = if back { v.len() - 1 - offset } else { offset };
        let left = before(v[i])?;
        if left {
            lo = i + 1;
        } else {
            hi = i;
        }
        if left == back {
            break;
        }
        offset = offset.saturating_mul(2).saturating_add(1);
    }
    while lo < hi {
        let i = lo + (hi - lo) / 2;
        if before(v[i])? {
            lo = i + 1;
        } else {
            hi = i;
        }
    }
    Ok(lo)
}

/// Unconsumed parts of two adjacent runs. Copy toward the smaller
/// run's former location. At every fallible call the unfilled interval
/// has exactly enough room for all remaining elements, in source order.
struct Merge<'a, T> {
    left: &'a [T],
    right: &'a [T],
    dest: &'a mut [T],
    back: bool,
}

impl<T: Copy> Merge<'_, T> {
    fn edge(&self, v: &[T]) -> T {
        v[if self.back { v.len() - 1 } else { 0 }]
    }

    fn emit(&mut self, from_left: bool, count: usize) {
        let src = if from_left {
            &mut self.left
        } else {
            &mut self.right
        };
        let out = std::mem::take(&mut self.dest);
        let (copy, write);
        if self.back {
            (*src, copy) = src.split_at(src.len() - count);
            (self.dest, write) = out.split_at_mut(out.len() - count);
        } else {
            (copy, *src) = src.split_at(count);
            (write, self.dest) = out.split_at_mut(count);
        }
        write.copy_from_slice(copy);
    }

    fn done(&self) -> bool {
        self.left.len() <= usize::from(!self.back) || self.right.len() <= usize::from(self.back)
    }

    fn weave<E>(
        &mut self,
        less: &mut impl FnMut(T, T) -> Result<bool, E>,
        limit: &mut usize,
    ) -> Result<(), E> {
        // The two boundary searches already established the first winner
        // and the final sentinel at the opposite end of the shorter run.
        self.emit(self.back, 1);
        while !self.done() {
            let mut streak = 0;
            let mut prior = false;
            while streak < *limit {
                let left = less(self.edge(self.right), self.edge(self.left))? == self.back;
                self.emit(left, 1);
                if self.done() {
                    return Ok(());
                }
                streak = if left == prior { streak + 1 } else { 1 };
                prior = left;
            }
            // Switch to galloping after a streak. Carry the adaptive
            // threshold to later merges in this sort only.
            *limit += 1;
            loop {
                *limit = (*limit - 1).max(1);
                let b = self.edge(self.right);
                let cut = boundary(self.left, self.back, |a| less(b, a).map(|p| !p))?;
                let a_count = if self.back {
                    self.left.len() - cut
                } else {
                    cut
                };
                self.emit(true, a_count);
                if self.done() {
                    return Ok(());
                }
                self.emit(false, 1);
                if self.done() {
                    return Ok(());
                }
                let a = self.edge(self.left);
                let cut = boundary(self.right, self.back, |b| less(b, a))?;
                let b_count = if self.back {
                    self.right.len() - cut
                } else {
                    cut
                };
                self.emit(false, b_count);
                if self.done() {
                    return Ok(());
                }
                self.emit(true, 1);
                if self.done() {
                    return Ok(());
                }
                if a_count.max(b_count) < GALLOP {
                    *limit += 1;
                    break;
                }
            }
        }
        Ok(())
    }

    fn finish(self, success: bool) {
        let (first, second) = if success {
            // A surviving sentinel goes after the other run when filling
            // forward, before it when filling backward.
            (self.right, self.left)
        } else {
            // The failing comparison has not committed a winner.
            (self.left, self.right)
        };
        let (a, b) = self.dest.split_at_mut(first.len());
        a.copy_from_slice(first);
        b.copy_from_slice(second);
    }
}

fn merge<T: Copy, E>(
    values: &mut [T],
    stack: &mut Pending,
    index: usize,
    scratch: &mut Scratch<T>,
    less: &mut impl FnMut(T, T) -> Result<bool, E>,
    limit: &mut usize,
) -> Result<(), E> {
    let right = stack.remove(index + 1);
    let left = stack[index];
    stack[index].end = right.end;
    let mid = right.start;
    let start = left.start
        + boundary(&values[left.start..mid], false, |x| {
            less(values[mid], x).map(|p| !p)
        })?;
    if start == mid {
        return Ok(());
    }
    let end = mid + boundary(&values[mid..right.end], true, |x| less(x, values[mid - 1]))?;
    if end == mid {
        return Ok(());
    }
    scratch.clear();
    scratch.extend_from_slice(&values[start..end]);
    let (left, right) = scratch.split_at(mid - start);
    let back = left.len() > right.len();
    let mut merge = Merge {
        left,
        right,
        dest: &mut values[start..end],
        back,
    };
    let result = merge.weave(less, limit);
    merge.finish(result.is_ok());
    result
}
