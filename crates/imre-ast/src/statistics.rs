//! Identifiers shared by native statistics calls and the runtime.

#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
#[repr(u32)]
pub enum Statistic {
    Mean,
    FMean,
    GeometricMean,
    HarmonicMean,
    Variance,
    PVariance,
    Stdev,
    PStdev,
    Median,
    MedianLow,
    MedianHigh,
    MedianGrouped,
    Mode,
    Multimode,
    Quantiles,
    QuantilesInclusive,
    Covariance,
    Correlation,
}

impl Statistic {
    pub fn named(name: &str) -> Option<Self> {
        use Statistic::*;
        Some(match name {
            "mean" => Mean,
            "fmean" => FMean,
            "geometric_mean" => GeometricMean,
            "harmonic_mean" => HarmonicMean,
            "variance" => Variance,
            "pvariance" => PVariance,
            "stdev" => Stdev,
            "pstdev" => PStdev,
            "median" => Median,
            "median_low" => MedianLow,
            "median_high" => MedianHigh,
            "median_grouped" => MedianGrouped,
            "mode" => Mode,
            "multimode" => Multimode,
            "quantiles" => Quantiles,
            "covariance" => Covariance,
            "correlation" => Correlation,
            _ => return None,
        })
    }
}
