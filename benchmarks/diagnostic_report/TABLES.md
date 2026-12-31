# Diagnostic report measurements

The ratio divides median wall time by matching CPython wall time. Lower is faster.

## Fresh process, one report, 24 observations per row

| Graph | Linked % | Engine | Wall ms med / p95 | CPU ms med / p95 | Peak RSS MiB med / p95 | Rows/s | Wall vs Python |
|---|---|---|---|---|---|---|---|
| control | 0 | py | 1249.10 / 1741.96 | 1241.28 / 1672.71 | 24.50 / 24.55 | 81,979 | 1.000× |
| control | 0 | old-O0 | 899.76 / 1784.94 | 896.89 / 1630.15 | 9.95 / 10.09 | 113,809 | 0.720× |
| control | 0 | old-O3 | 935.68 / 1214.05 | 905.53 / 1133.77 | 9.83 / 9.95 | 109,439 | 0.749× |
| control | 0 | new-O0 | 932.44 / 1161.73 | 919.31 / 1109.60 | 9.95 / 10.05 | 109,819 | 0.746× |
| control | 0 | new-O3 | 794.52 / 1151.80 | 793.75 / 1077.01 | 9.77 / 9.96 | 128,883 | 0.636× |
| control | 25 | py | 1352.53 / 2303.24 | 1323.51 / 2189.67 | 24.50 / 24.62 | 75,710 | 1.000× |
| control | 25 | old-O0 | 955.27 / 1631.64 | 945.51 / 1502.32 | 9.88 / 9.97 | 107,195 | 0.706× |
| control | 25 | old-O3 | 800.04 / 1495.66 | 795.49 / 1408.20 | 9.81 / 9.89 | 127,994 | 0.592× |
| control | 25 | new-O0 | 897.86 / 1350.60 | 896.88 / 1243.88 | 9.91 / 10.05 | 114,049 | 0.664× |
| control | 25 | new-O3 | 905.79 / 2102.67 | 887.90 / 1925.71 | 9.84 / 9.96 | 113,050 | 0.670× |
| control | 100 | py | 1299.34 / 1717.39 | 1275.91 / 1632.90 | 24.63 / 24.68 | 78,809 | 1.000× |
| control | 100 | old-O0 | 870.63 / 1479.45 | 867.99 / 1362.38 | 9.89 / 10.02 | 117,616 | 0.670× |
| control | 100 | old-O3 | 926.89 / 1248.80 | 895.00 / 1161.99 | 9.80 / 9.89 | 110,478 | 0.713× |
| control | 100 | new-O0 | 899.81 / 1225.23 | 890.78 / 1135.70 | 9.91 / 10.05 | 113,802 | 0.693× |
| control | 100 | new-O3 | 883.30 / 1627.72 | 878.99 / 1621.85 | 9.88 / 10.03 | 115,929 | 0.680× |
| tracked | 0 | py | 1436.70 / 1826.52 | 1409.05 / 1744.47 | 24.63 / 24.67 | 71,275 | 1.000× |
| tracked | 0 | new-O0 | 913.63 / 1764.81 | 912.36 / 1672.88 | 9.98 / 10.11 | 112,081 | 0.636× |
| tracked | 0 | new-O3 | 865.40 / 1637.59 | 862.74 / 1483.96 | 9.90 / 10.02 | 118,327 | 0.602× |
| tracked | 25 | py | 1275.61 / 2027.06 | 1253.60 / 1869.27 | 25.04 / 25.16 | 80,275 | 1.000× |
| tracked | 25 | new-O0 | 897.75 / 1311.70 | 896.75 / 1291.25 | 12.08 / 12.21 | 114,063 | 0.704× |
| tracked | 25 | new-O3 | 925.19 / 1543.65 | 915.93 / 1453.90 | 11.89 / 12.06 | 110,680 | 0.725× |
| tracked | 100 | py | 1446.03 / 2445.98 | 1418.97 / 2353.66 | 25.98 / 26.10 | 70,815 | 1.000× |
| tracked | 100 | new-O0 | 1347.51 / 1813.22 | 1274.09 / 1724.84 | 17.25 / 17.42 | 75,992 | 0.932× |
| tracked | 100 | new-O3 | 1158.49 / 1808.98 | 1149.29 / 1684.30 | 17.16 / 17.36 | 88,391 | 0.801× |

Extra linked cost subtracts the tracked minus control gap at 0% from the same gap at the listed density. The interval resamples whole rounds.

All 576 measured processes are included. The median absolute wall-time deviation from each configuration's median was 14.1%. Involuntary context switches per process had median 24.5 and p95 296. Their rank correlation with wall time divided by its configuration median was 0.741. Total major faults were 75.

## Paired effects in the same round

| Difference | Level | Linked % | Wall ms | Wall 2.5–97.5% | CPU ms | Peak RSS MiB |
|---|---|---|---|---|---|---|
| Current − prior control | O0 | 0 | -8.96 | -125.56 to +115.73 | -12.78 | +0.00 |
| Tracked − CPython | O0 | 0 | -348.05 | -567.08 to -202.34 | -344.11 | -14.65 |
| Tracked − control | O0 | 0 | +114.82 | -62.92 to +248.80 | +101.58 | +0.03 |
| Current − prior control | O0 | 25 | -62.78 | -189.61 to +46.53 | -39.90 | +0.03 |
| Tracked − CPython | O0 | 25 | -341.68 | -585.82 to -239.06 | -322.87 | -12.99 |
| Tracked − control | O0 | 25 | +15.84 | -80.41 to +74.50 | +25.38 | +2.16 |
| Extra linked cost | O0 | 25 | -107.43 | -252.13 to +96.09 | -92.35 | +2.14 |
| Current − prior control | O0 | 100 | -68.34 | -184.48 to +62.92 | -51.10 | +0.03 |
| Tracked − CPython | O0 | 100 | -73.92 | -372.54 to +28.75 | -111.12 | -8.74 |
| Tracked − control | O0 | 100 | +487.63 | +271.81 to +582.90 | +459.97 | +7.36 |
| Extra linked cost | O0 | 100 | +381.99 | +213.39 to +563.14 | +371.19 | +7.22 |
| Current − prior control | O3 | 0 | -141.94 | -330.63 to +22.91 | -104.75 | -0.07 |
| Tracked − CPython | O3 | 0 | -423.64 | -596.25 to -236.26 | -420.34 | -14.72 |
| Tracked − control | O3 | 0 | +60.93 | +13.31 to +130.92 | +55.38 | +0.12 |
| Current − prior control | O3 | 25 | +125.35 | +0.20 to +333.71 | +115.44 | +0.02 |
| Tracked − CPython | O3 | 25 | -310.90 | -611.84 to -182.31 | -289.48 | -13.21 |
| Tracked − control | O3 | 25 | -26.02 | -144.20 to +178.03 | +0.29 | +2.06 |
| Extra linked cost | O3 | 25 | -45.33 | -343.22 to +154.47 | -28.21 | +1.96 |
| Current − prior control | O3 | 100 | -17.37 | -123.09 to +102.38 | -11.03 | +0.10 |
| Tracked − CPython | O3 | 100 | -362.61 | -476.01 to -89.08 | -347.21 | -8.84 |
| Tracked − control | O3 | 100 | +289.85 | +165.98 to +388.29 | +284.14 | +7.28 |
| Extra linked cost | O3 | 100 | +238.25 | -8.72 to +350.56 | +240.17 | +7.17 |

The repeated series divides wall and CPU time by the report count. RSS remains the process peak. A dash indicates no matching Python arm in this series.

## Fresh process, 5 reports, 24 observations per row

| Graph | Linked % | Engine | Wall ms med / p95 | CPU ms med / p95 | Peak RSS MiB med / p95 | Rows/s | Wall vs Python |
|---|---|---|---|---|---|---|---|
| control | 0 | new-O3 | 912.87 / 1106.57 | 899.94 / 1067.26 | 9.97 / 10.11 | 112,174 | — |
| control | 25 | new-O3 | 925.59 / 1101.89 | 897.92 / 1030.68 | 9.94 / 10.06 | 110,632 | — |
| control | 100 | new-O3 | 909.76 / 1164.11 | 885.59 / 1117.76 | 10.02 / 10.07 | 112,557 | — |
| tracked | 0 | new-O3 | 972.91 / 1221.35 | 948.47 / 1166.75 | 10.14 / 10.19 | 105,251 | 0.734× |
| tracked | 25 | new-O3 | 1040.44 / 1244.77 | 1026.53 / 1207.83 | 15.74 / 15.87 | 98,420 | 0.782× |
| tracked | 100 | new-O3 | 1222.12 / 1710.21 | 1190.83 / 1641.23 | 19.08 / 19.42 | 83,789 | 0.846× |
| control | 0 | old-O3 | 893.54 / 1078.91 | 874.82 / 1052.47 | 9.91 / 10.12 | 114,600 | — |
| control | 25 | old-O3 | 906.07 / 1160.87 | 889.84 / 1107.01 | 9.91 / 10.06 | 113,016 | — |
| control | 100 | old-O3 | 913.20 / 1075.72 | 894.44 / 1042.00 | 9.95 / 10.08 | 112,133 | — |
| tracked | 0 | py | 1325.38 / 1549.84 | 1300.17 / 1487.43 | 26.99 / 27.16 | 77,261 | 1.000× |
| tracked | 25 | py | 1330.71 / 1825.58 | 1313.05 / 1764.34 | 29.13 / 29.14 | 76,951 | 1.000× |
| tracked | 100 | py | 1444.79 / 1863.43 | 1423.95 / 1784.14 | 34.21 / 34.36 | 70,876 | 1.000× |

All 288 measured processes are included. The median absolute wall-time deviation from each configuration's median was 7.1%. Involuntary context switches per process had median 230 and p95 836. Their rank correlation with wall time divided by its configuration median was 0.721. Total major faults were 121.

## Paired effects in the same round

| Difference | Level | Linked % | Wall ms | Wall 2.5–97.5% | CPU ms | Peak RSS MiB |
|---|---|---|---|---|---|---|
| Current − prior control | O3 | 0 | -12.42 | -38.68 to +53.00 | -6.08 | +0.05 |
| Tracked − CPython | O3 | 0 | -366.56 | -403.27 to -286.33 | -363.94 | -16.86 |
| Tracked − control | O3 | 0 | +2.60 | -31.98 to +67.15 | +21.58 | +0.17 |
| Current − prior control | O3 | 25 | -0.70 | -37.19 to +63.48 | -12.08 | -0.01 |
| Tracked − CPython | O3 | 25 | -287.13 | -379.59 to -236.10 | -277.73 | -13.39 |
| Tracked − control | O3 | 25 | +148.41 | +73.90 to +199.04 | +144.12 | +5.77 |
| Extra linked cost | O3 | 25 | +103.79 | +18.58 to +157.75 | +85.25 | +5.63 |
| Current − prior control | O3 | 100 | +3.29 | -33.22 to +51.53 | -0.89 | +0.02 |
| Tracked − CPython | O3 | 100 | -200.10 | -314.11 to -68.97 | -203.30 | -15.13 |
| Tracked − control | O3 | 100 | +328.87 | +252.17 to +415.29 | +319.18 | +9.11 |
| Extra linked cost | O3 | 100 | +280.27 | +175.61 to +387.52 | +294.61 | +8.91 |

## No-cache Python-to-binary builds

| Graph | Engine | Trials | Median wall ms | CPU ms | Peak RSS MiB | Binary bytes | Text bytes |
|---|---|---|---|---|---|---|---|
| control | old-O0 | 3 | 7777.87 | 7691.60 | 156.23 | 73261544 | 5605671 |
| control | old-O3 | 3 | 7721.87 | 7636.66 | 112.86 | 7144072 | 5525107 |
| control | new-O0 | 3 | 8735.31 | 8578.00 | 156.16 | 73268784 | 5600443 |
| control | new-O3 | 3 | 9608.14 | 9469.96 | 112.79 | 7137192 | 5519815 |
| tracked | new-O0 | 3 | 8079.66 | 7973.77 | 156.41 | 73278304 | 5606755 |
| tracked | new-O3 | 3 | 9464.99 | 9458.10 | 112.79 | 7142616 | 5526127 |

Late and early use the medians of the last four and first four completed passes.

## Sustained post-pass memory

| Graph | Linked % | Engine | Passes | First RSS MiB | Last RSS MiB | Late − early RSS MiB | Late − early anonymous MiB | Highest VmHWM MiB |
|---|---|---|---|---|---|---|---|---|
| control | 0 | py | 16 | 20.00 | 27.35 | +0.18 | +0.18 | 27.35 |
| control | 0 | old-O3 | 16 | 7.61 | 10.09 | +0.00 | +0.00 | 10.09 |
| control | 0 | new-O3 | 16 | 7.61 | 10.10 | +0.00 | +0.00 | 10.10 |
| control | 25 | py | 16 | 20.00 | 27.34 | +0.17 | +0.17 | 27.35 |
| control | 25 | old-O3 | 16 | 7.45 | 9.94 | +0.01 | +0.01 | 9.94 |
| control | 25 | new-O3 | 16 | 7.57 | 10.06 | +0.00 | +0.00 | 10.06 |
| control | 100 | py | 16 | 19.96 | 27.24 | +0.17 | +0.17 | 27.24 |
| control | 100 | old-O3 | 16 | 7.45 | 9.93 | +0.00 | +0.00 | 9.93 |
| control | 100 | new-O3 | 16 | 7.58 | 10.07 | +0.01 | +0.01 | 10.07 |
| tracked | 0 | py | 16 | 19.93 | 27.04 | +0.04 | +0.04 | 27.04 |
| tracked | 0 | new-O3 | 16 | 7.80 | 10.28 | +0.00 | +0.00 | 10.28 |
| tracked | 25 | py | 16 | 20.52 | 31.86 | +2.80 | +2.77 | 31.86 |
| tracked | 25 | new-O3 | 16 | 9.13 | 15.73 | +1.24 | +1.24 | 15.73 |
| tracked | 100 | py | 16 | 21.60 | 36.78 | +5.13 | +5.13 | 37.76 |
| tracked | 100 | new-O3 | 16 | 11.72 | 13.33 | +0.75 | +0.75 | 19.72 |

## Linker diagnostics on O3

| Graph | Linked % | Engine | Requests | Requested MiB | Collector calls | Calls allocating | Their CPU ms | % of process CPU | Collector requests | Collector MiB |
|---|---|---|---|---|---|---|---|---|---|---|
| control | 0 | old-O3 | 2,615,902 | 288.9 | 0 | 0 | 0.00 | 0.00% | 0 | 0.00 |
| control | 25 | old-O3 | 2,615,958 | 288.9 | 0 | 0 | 0.00 | 0.00% | 0 | 0.00 |
| control | 100 | old-O3 | 2,616,124 | 288.9 | 0 | 0 | 0.00 | 0.00% | 0 | 0.00 |
| control | 0 | new-O3 | 2,615,902 | 288.9 | 0 | 0 | 0.00 | 0.00% | 0 | 0.00 |
| control | 25 | new-O3 | 2,615,958 | 288.9 | 0 | 0 | 0.00 | 0.00% | 0 | 0.00 |
| control | 100 | new-O3 | 2,616,124 | 288.9 | 0 | 0 | 0.00 | 0.00% | 0 | 0.00 |
| tracked | 0 | new-O3 | 2,616,057 | 291.3 | 105601 | 5 | 3.25 | 0.46% | 142 | 2.04 |
| tracked | 25 | new-O3 | 2,638,543 | 308.8 | 105601 | 19 | 50.56 | 7.01% | 809 | 18.78 |
| tracked | 100 | new-O3 | 2,705,631 | 378.2 | 105601 | 48 | 313.40 | 29.91% | 2175 | 85.34 |

## Weak-key lifecycle

| Linked % | Cyclic records | CPython after GC | Native watched | Peak keys | Periodic drops | Before force | After force |
|---|---|---|---|---|---|---|---|
| 0 | 0 | 0 | 105600 | 7281 | 0 | 0 | 0 |
| 25 | 26400 | 0 | 105600 | 12292 | 19569 | 6831 | 0 |
| 100 | 105600 | 0 | 105600 | 19486 | 92466 | 13134 | 0 |

## Optimized sampling

| Binary and density | Passes | Profile process tree CPU s | Sampled CPU s | Clock |
|---|---|---|---|---|
| control-100-old-O3 | 40 | 31.63 | 0.315 | Clock-profiling, interval = 997 microsecs. |
| control-100-new-O3 | 40 | 38.30 | 0.381 | Clock-profiling, interval = 997 microsecs. |
| tracked-0-new-O3 | 40 | 39.69 | 0.395 | Clock-profiling, interval = 997 microsecs. |
| tracked-100-new-O3 | 40 | 46.81 | 0.466 | Clock-profiling, interval = 997 microsecs. |

Profile CPU includes the collector tool and its child. The sampled total is the profiler estimate from clock ticks. Inclusive percentages overlap.

## Top exclusive samples for control-100-old-O3

| Rank | Exclusive % | Inclusive % | Symbol |
|---|---|---|---|
| 1 | 7.28 | 7.59 | `regex_automata::dfa::search::find_fwd::<&regex_automata::dfa::dense::DFA<alloc::vec::Vec<u32>>>` |
| 2 | 6.96 | 9.18 | `<static>@0x9fae3 (<libc.so.6>)` |
| 3 | 4.75 | 4.75 | `<static>@0x8f174 (<libc.so.6>)` |
| 4 | 3.48 | 16.77 | `<regex_automata::meta::strategy::Core as regex_automata::meta::strategy::Strategy>::search_slots` |
| 5 | 3.48 | 3.48 | `<static>@0x161e27 (<libc.so.6>)` |
| 6 | 3.16 | 3.16 | `munmap` |
| 7 | 2.85 | 5.06 | `<imre_runtime::objects::files::text_memory::TextMemory>::write` |
| 8 | 2.85 | 3.16 | `<imre_runtime::shared::Shared<compact_str::CompactString>>::try_new` |
| 9 | 2.53 | 6.65 | `imre_context_new` |
| 10 | 2.53 | 3.80 | `regex_automata::dfa::search::find_rev::<regex_automata::dfa::dense::DFA<alloc::vec::Vec<u32>>>` |

## Top exclusive samples for control-100-new-O3

| Rank | Exclusive % | Inclusive % | Symbol |
|---|---|---|---|
| 1 | 4.97 | 5.50 | `<imre_runtime::objects::files::text_memory::TextMemory>::write` |
| 2 | 4.97 | 6.81 | `<static>@0x9fae3 (<libc.so.6>)` |
| 3 | 3.93 | 4.19 | `regex_automata::dfa::search::find_fwd::<&regex_automata::dfa::dense::DFA<alloc::vec::Vec<u32>>>` |
| 4 | 3.66 | 10.73 | `<regex_automata::dfa::regex::Regex>::try_search` |
| 5 | 3.40 | 3.66 | `<imre_runtime::shared::Shared<compact_str::CompactString>>::try_new` |
| 6 | 3.40 | 21.99 | `imre_regex_replace` |
| 7 | 3.40 | 3.40 | `mmap` |
| 8 | 3.14 | 3.14 | `<static>@0x8f174 (<libc.so.6>)` |
| 9 | 2.88 | 2.88 | `<static>@0x161e27 (<libc.so.6>)` |
| 10 | 2.88 | 4.71 | `free` |

## Top exclusive samples for tracked-0-new-O3

| Rank | Exclusive % | Inclusive % | Symbol |
|---|---|---|---|
| 1 | 5.30 | 7.83 | `<static>@0x9fae3 (<libc.so.6>)` |
| 2 | 4.55 | 15.66 | `<regex_automata::meta::strategy::Core as regex_automata::meta::strategy::Strategy>::search_slots` |
| 3 | 4.04 | 4.04 | `munmap` |
| 4 | 3.79 | 3.79 | `<static>@0x161e27 (<libc.so.6>)` |
| 5 | 3.54 | 5.30 | `regex_automata::dfa::search::find_fwd::<&regex_automata::dfa::dense::DFA<alloc::vec::Vec<u32>>>` |
| 6 | 3.28 | 4.04 | `regex_automata::dfa::search::find_rev::<regex_automata::dfa::dense::DFA<alloc::vec::Vec<u32>>>` |
| 7 | 2.78 | 4.55 | `<imre_runtime::objects::files::text_memory::TextMemory>::write` |
| 8 | 2.53 | 2.53 | `<static>@0x8f174 (<libc.so.6>)` |
| 9 | 2.53 | 4.80 | `imre_context_new` |
| 10 | 2.53 | 3.79 | `malloc` |

## Top exclusive samples for tracked-100-new-O3

| Rank | Exclusive % | Inclusive % | Symbol |
|---|---|---|---|
| 1 | 11.99 | 28.48 | `imre_record_collect_cycles` |
| 2 | 5.78 | 10.06 | `<static>@0x9fae3 (<libc.so.6>)` |
| 3 | 5.35 | 6.85 | `<imre_runtime::objects::records::cycles::Graph>::edge` |
| 4 | 4.71 | 4.71 | `<static>@0x161e27 (<libc.so.6>)` |
| 5 | 4.28 | 6.42 | `<imre_runtime::objects::files::text_memory::TextMemory>::write` |
| 6 | 3.43 | 4.07 | `regex_automata::dfa::search::find_fwd::<&regex_automata::dfa::dense::DFA<alloc::vec::Vec<u32>>>` |
| 7 | 3.21 | 11.35 | `<regex_automata::meta::strategy::Core as regex_automata::meta::strategy::Strategy>::search_slots` |
| 8 | 2.78 | 2.78 | `<static>@0x8f174 (<libc.so.6>)` |
| 9 | 2.78 | 2.78 | `<static>@0x9dc80 (<libc.so.6>)` |
| 10 | 2.14 | 2.14 | `<hashbrown::map::HashMap<*const usize, (), std::hash::random::RandomState>>::insert` |

## O3 under Callgrind, one report per process

| Graph | Linked % | Engine | Total Ir | Collector self / inclusive % | Graph edge self / inclusive % | Regex replace self / inclusive % | Text write self / inclusive % |
|---|---|---|---|---|---|---|---|
| control | 100 | old-O3 | 4,541,747,713 | 0.00 / 0.00 | 0.00 / 0.00 | 2.28 / 28.33 | 7.42 / 7.94 |
| control | 100 | new-O3 | 4,547,238,545 | 0.00 / 0.00 | 0.00 / 0.00 | 2.28 / 28.29 | 7.41 / 7.93 |
| tracked | 0 | new-O3 | 4,598,592,211 | 0.11 / 0.26 | 0.00 / 0.01 | 2.25 / 27.99 | 7.33 / 7.84 |
| tracked | 25 | new-O3 | 4,704,757,193 | 0.30 / 3.05 | 0.25 / 0.70 | 2.20 / 27.32 | 7.17 / 7.78 |
| tracked | 100 | new-O3 | 5,073,997,931 | 0.90 / 11.76 | 1.30 / 3.50 | 2.04 / 25.37 | 6.64 / 7.15 |

Ir counts guest instructions. Inclusive counts overlap. The control binaries omit the collector and its graph traversal. Percentages do not measure CPU time.

## O3 under Memcheck

| Graph | Linked % | Engine | Passes | Allocations | Frees | Requested MiB | Definite B | Indirect B | Possible B | Reachable B | Suppressed B | Errors | Exit |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| control | 100 | old-O3 | 1 | 2,616,166 | 2,616,161 | 288.94 | 0 | 0 | 64 | 132,109 | 0 | 1 | 40 |
| control | 100 | new-O3 | 1 | 2,616,166 | 2,616,161 | 288.94 | 0 | 0 | 64 | 132,109 | 0 | 1 | 40 |
| tracked | 0 | new-O3 | 1 | 2,616,100 | 2,616,095 | 291.26 | 0 | 0 | 64 | 132,109 | 0 | 1 | 40 |
| tracked | 25 | new-O3 | 1 | 2,638,586 | 2,638,581 | 308.83 | 0 | 0 | 64 | 132,109 | 0 | 1 | 40 |
| tracked | 100 | new-O3 | 1 | 2,705,674 | 2,705,669 | 378.17 | 0 | 0 | 64 | 132,109 | 0 | 1 | 40 |
| tracked | 100 | new-O3 | 3 | 8,108,696 | 8,108,691 | 1123.64 | 0 | 0 | 64 | 132,109 | 0 | 1 | 40 |

Each diagnostic process passed the stdout and final report checks. Exit 40 marks Memcheck findings, including possible losses. The individual reports include the allocation stacks.

## Empty-program startup under Memcheck

| Engine | Definite B | Indirect B | Possible B | Reachable B | Suppressed B | Errors | Exit |
|---|---|---|---|---|---|---|---|
| startup-old-O3 | 0 | 0 | 64 | 1029 | 0 | 1 | 40 |
| startup-new-O3 | 0 | 0 | 64 | 1029 | 0 | 1 | 40 |
