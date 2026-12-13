from statistics import StatisticsError, mean, median, pvariance, variance, pstdev, stdev
import statistics as st


def ints(data: list[int]) -> None:
    print(mean(data), median(data), pvariance(data), variance(data))
    print(pstdev(data), stdev(data))
    print(st.median_low(data), st.median_high(data), st.mode(data), st.multimode(data))
    v = mean(data)
    if isinstance(v, int):
        print("int", v)
    else:
        print("float", v)


def floats(data: list[float]) -> None:
    print(mean(data), median(data), pvariance(data), variance(data))
    print(pstdev(data), stdev(data))
    print(st.median_low(data), st.median_high(data), st.mode(data), st.multimode(data))
    print(st.quantiles(data), st.quantiles(data, n=3, method="inclusive"))


ints([1, 3])
ints([1, 2, 3])
ints([1, 1, 2, 3, 4])
ints([10**120, 10**120 + 2])
floats([1.0, 2.0, 3.0, 1.0, 2.0])
floats([1e16, 1.0, -1e16])
floats([2.5, 2.5, 2.5])
floats([1.0e-300, 1.1e-300, -1.0e-300])
print(mean([1.0e308, 1.0e308]), pstdev([-1.0e308, 1.0e308]))
print(st.mode(["z", "a", "z", "a"]), st.multimode(["z", "a", "z", "a"]))
print(st.fmean([1, 2, 3]), st.fmean([1e16, 1.0, -1e16]))
print(st.harmonic_mean([1]), st.harmonic_mean([1, 2]), st.harmonic_mean([0.0, -1.0]))
print(st.geometric_mean([1, 1, 1]), st.geometric_mean([1.0, 0.0]))
print(st.median_grouped([1, 2, 2, 3]), st.median_grouped([1.0, 2.0], interval=2.0))
print(st.quantiles([7.0]), st.quantiles([1, 100], n=5))
print(st.covariance([1, 2], [1, 2]), st.correlation([1.0, 2.0], [2.0, 1.0]))
print(mean((1, 2, 3)), median((1, 3)))
try:
    print(mean([]))
except StatisticsError as err:
    print(err)
try:
    print(variance([1]))
except ValueError as err:
    print(err)
try:
    print(st.geometric_mean([-1]))
except st.StatisticsError as err:
    print(err.args, str(err))
try:
    print(st.quantiles([1.0], n=0))
except st.StatisticsError as err:
    print(err)
try:
    print(st.correlation([1, 1], [1, 2]))
except st.StatisticsError as err:
    print(err)
try:
    print(stdev([1.0, float("inf")]))
except ValueError as err:
    print(err)
