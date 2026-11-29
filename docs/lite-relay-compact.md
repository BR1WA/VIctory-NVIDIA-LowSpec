# Remove temporary allocations from relay bookkeeping

The relay previously copied every queued fence to a vector while holding the line mutex before finding the landable prefix. It now stops directly at the first unfinished fence and returns that fence with the prefix length. Bottom-of-pipe writes and signals still follow their producer. The shared interval merge compacts the existing vector after sorting, eliminating the separate output allocation and retaining capacity for the next pass.

The prefix regression covers ready and unready flights with queued signals and writes. The interval regression verifies byte coverage and backing-address stability across 192 generated cases. The serial GPU suite retry reported 437 passed and 35 ignored. One descriptor sync assertion in the first run also passed when isolated. The Windows release build passed.

In release-optimized CPU synthetic measurements, the 256-flight prefix case with its first fence pending went from 226 ns to 2.3 ns. With half the flights completed it went from 363 ns to 152 ns. Eight-range merge work went from about 75 ns to 40 ns. The 256-range overlapping merge was roughly unchanged at 2.75–2.77 µs. These tests measure CPU bookkeeping and preserve the same fence decisions.

The GPU unit-test harness can select the high-performance adapter with `VICTORY_TEST_HIGH_PERFORMANCE=1`. On the RTX 3070 Laptop, nine card-step tests passed. The separate relay test used stage 2 and copied all 48 eligible synthetic operations on the GPU. With write tracking unavailable, the model used 40 card copies and eight stale-range settles while preserving output. These results qualify the existing data paths on this adapter. They leave late writes in the title and gameplay performance open.
