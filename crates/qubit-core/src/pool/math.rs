//! Full-width integer operations for base-unit amounts. Keep the high limb
//! first so tuple ordering compares products without truncation.
use crate::Amount;

type Wide = (u128, u128);

pub(super) fn product(a: Amount, b: Amount) -> Wide {
    let (low, high) = a.carrying_mul(b, 0);
    (high, low)
}

// Find the largest representable input whose monotonic product fits the
// bound. At most 128 probes, even when both operands are at the wire limit.
fn floor(bound: Wide, f: impl Fn(Amount) -> Wide) -> Amount {
    let mut result = 0;
    for bit in (0..128).rev() {
        let candidate = result | (1u128 << bit);
        if f(candidate) <= bound {
            result = candidate;
        }
    }
    result
}

pub(super) fn geometric_mean(a: Amount, b: Amount) -> Amount {
    floor(product(a, b), |x| product(x, x))
}

pub(super) fn ratio(a: Amount, b: Amount, divisor: Amount) -> Option<Amount> {
    let numerator = product(a, b);
    // A quotient needs more than 128 bits exactly when the high limb
    // reaches the divisor. This also refuses a zero divisor.
    if numerator.0 >= divisor {
        return None;
    }
    Some(floor(numerator, |x| product(x, divisor)))
}

pub(super) fn required(a: Amount, b: Amount, divisor: Amount) -> Option<Amount> {
    let n = ratio(a, b, divisor)?;
    n.checked_add(u128::from(product(n, divisor) < product(a, b)))
}

#[test]
fn full_width_rounding() {
    let max = Amount::MAX;
    assert_eq!(product(max, max), (max - 1, 1));
    assert_eq!(geometric_mean(max, max), max);
    assert_eq!(geometric_mean(max, 1), u64::MAX as u128);
    assert_eq!(ratio(max, max, max), Some(max));
    assert_eq!(ratio(max, max, max - 1), None);
    assert_eq!(ratio(max, 1, 0), None);
    assert_eq!(ratio(max - 1, max - 1, max), Some(max - 2));
    assert_eq!(required(max - 1, max - 1, max), Some(max - 1));
}
