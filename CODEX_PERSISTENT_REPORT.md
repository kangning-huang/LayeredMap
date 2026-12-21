# NimbleMap performance and regression audit

2026-12-21 · `codex/nimblemap-persistent` · base `4a3b2d6983adc471ad79f73c008465c14e7b007a` (origin/main, PR #80)

The largest measured improvement was **5.61× for profiling typed city data**. Place queries averaged **0.401 ms** in the timed batches, down from 0.928 ms. The desktop app built on macOS. Full verification is blocked by local test environment restrictions described below. No merge, commit, push or history rewrite occurred.

**What changed.** Production sections shrank by 64 lines. All 39 historical properties failed on restored buggy code and passed here. Five more checks passed and four broader claims have counterexamples. Comparing test names and outcomes within each test target found 44 additional passes and no changed baseline outcomes. The same 119 failures remain, so this branch still needs verification before release.

## Measured work

I timed the code that builds and queries the offline place index, evaluates a text filter and profiles imported fields. These numbers cover in-memory operations. Launch, rendering, end-to-end file import, GPU work, disk and network latency are outside the measurements.

| Work per sample | Before, ms | After, ms | Before / after |
|---|---:|---:|---:|
| Parse the bundled TSV, build the index and drop it | 30.235 | 26.619 | 1.14× |
| 120 searches with up to eight hits each | 111.318 | 48.157 | 2.31× |
| Ten full country-code filter passes | 11.835 | 5.591 | 2.12× |
| Profile six typed fields | 36.787 | 6.558 | 5.61× |
| Profile the same fields with raw cells supplied | 44.458 | 14.098 | 3.15× |

**Machine and method.** Mac `NYUSH-C02GX119Q6X3`, arm64 T8103, macOS 27.2.1 (26B131), Darwin 27.2.0, rustc 1.99.1 (58cf8f9c3), aarch64-apple-darwin. I ran `cargo bench -p lm-profile --bench desktop_paths` using the same harness on the base production code and the edits. I saved the two optimized executables and reran them without concurrent builds in order A B B A A B. Each process warms each workload once, times 11 samples with `web_time::Instant`, and reports the median. The table takes the median of the three process medians per version. Build-time runs under load are excluded. No timing gates changed.

**Workload.** [The benchmark](crates/lm-profile/benches/desktop_paths.rs) uses the 34,163 places in `assets/geonames/cities.tsv`. It repeats the existing `search_is_fast` sequence ten times (`s`, `sh`, `sha`, `shan`, `shang`, `shangh`, `shangha`, `shanghai`, `lisb`, `成都`, `sao pa`, `barcelnoa`). The filter is `Test::Is("us")`. The dataset uses ID, longitude, latitude, population, name and country, with raw tabular strings reconstructed from the same values. Dataset and query setup are outside the timers. The harness uses the workspace's existing web-time crate as a dev dependency. To time the base, copy only the benchmark, its manifest entries and lockfile change onto a disposable copy of the base.

**Changes and tradeoffs**

- [Place search](crates/lm-core/src/places.rs) skips redundant folding of identical aliases and computes a 64-bit letter mask over both folded spellings once per place. It checks the query mask once per candidate before word scans and typo matching. The extra field costs eight bytes per place, 273,304 bytes of mask payload on this index. Chinese matching remains separate. Ranking and edit allowances are unchanged.
- [Filters](crates/lm-core/src/filter.rs) borrow trimmed text. Numbers still use the existing formatted strings. ASCII equality, Unicode substring operations and date ordering keep their different rules.
- [Field profiling](crates/lm-profile/src/fields.rs) borrows strings and consumes one column at a time. It counts numeric runs in the existing median sort, trimmed text in a set and booleans with two flags. That removes a formatted string and hash insertion per numeric cell. The date parser avoids a temporary vector. The first name column and assumption order still follow input order.

**Differential run.** I linked one local driver separately against the saved base and changed libraries. It compared 1,261 searches on every 137th bundled place plus edge cases, nine filters on three cell types for all cities, and 402 profile outputs (typed and raw city data plus 200 generated datasets in both modes, including ragged rows and mixed values). The two output files matched byte for byte with `cmp` (8,112,282 bytes each). This samples actual outputs, including ranked IDs, match kinds, field roles, statistics and evidence. It cannot establish identical behavior for every input.

## Deletions and limits

| Change | Net production lines |
|---|---:|
| Share Auto, Light and Dark provider defaults and remove the unreachable second fallback | −35 |
| Reuse the core thousands formatter in Ask while retaining its public function | −8 |
| Share WGS 84 constants, authalic function and projected quadrilateral area in zonal and Find Where | −25 |
| Search, filter and profiling changes together | +4 |
| **Net production change** | **−64** |

The seven changed production sections total 3,168 lines before and 3,104 after, counting physical lines up to their first test section. The remaining source edits are tests and test helpers. The 188 tracked Rust files under `crates/lm-*/src` and `apps/layeredmap/src` went from 80,507 to 81,089 lines including inline tests. The three new integration test files and benchmark add another 355 lines. **The Rust diff including tests and benchmark grows by 937 lines.** No deleted test coverage is counted as a saving.

I retained the five provider choices and their order, including offline mode. The shared area calculation keeps the old operation order and treats a non-finite projected cell area as zero in both callers. The existing N11 projected-reference, zonal projected-cell, N3 and N4 reference tests passed. I left two copies of the UI's `lower_first` helper alone because screenshot verification is unavailable. I also left upstream code, platforms, formats, translations, examples, fixtures and gate thresholds intact. Cutting half the source would require removing or rewriting live behavior without sufficient evidence. No measured workload reached 100×. I did not narrow search results, sample the input rows or relax precision to reach a target.

## Historical regression properties

I used the local merge history, commit bodies and diffs, and existing example tests. There are 639 reachable commits and 162 non-merge subjects under `crates/lm-*` and `apps/layeredmap`. The merge trail includes PRs #9, #24, #30, #31, #79 and #80. Some commits fix several bugs. The table counts **39 deterministic generated properties**, not a count of distinct bug reports. Inputs vary over finite domains and event sequences, with no random seed or external service required.

| Fix in Git | Tests | Rule exercised and example of the old behavior |
|---|---:|---|
| `8b4cf37` · #79 | 1 | After 0–3 cancellations and a discard, every one of six later frames can close the unsaved map with unchanged document and empty file requests. The first follow-up failed. |
| `f07155d` · #80 | 1 | Groups 2–7 with at most that many distinct values and three frequency skews give singleton labels matching each row's color. The old legend produced “0 – 0” for 0. |
| `055f8f5` · #80 | 1 | Three S1 GeoTIFFs × two single-band layouts × three citation prefixes retain the NY/NJ extent, count, range and NoData. The old reader rejected the CRS. Only in-memory copies vary. |
| `7b4fe8d` · #31 | 1 | Traditional and Simplified queries find the same exact Chinese name across both stored scripts and preserve its spelling. Cross-script hits were missing. |
| `d6eb8b8` · #24 | 3 | Year chips for five field names stay ungrouped, tracks across 180° give one hit in each of five world copies, and repeated tile credits give one OpenStreetMap attribution. Previously “1,000”, a missed track and duplicate credits. |
| `fdea67b` | 1 | The same integer from 1000 through 2100 is ungrouped in four year fields and grouped as a population. The cell formatter grouped both. |
| `ac76faa` | 1 | Zooming farther out at the world limit preserves horizontal center over five heights, 33 anchors and four wheel steps. Previously the map drifted. |
| `f0f19e3` · #30 | 1 | Picking a raster across whole-world shifts preserves values and missing cells, including the seam. A copy gave no value. |
| `55db6c3` · #30 | 1 | Classified line transparency composes both alpha values for all 65,536 byte pairs. The style alpha was lost. |
| `135c414` | 2 | Country scale bars obey the inclusive 7,000 km and exclusive 28° limits. Full-world frames use 60° spacing over 361 central meridians. A US-sized map lost its bar and a world frame had 13 ticks. |
| `4991c75` | 1 | Card text round-trips three-significant-digit rates through 12 decimal places, both signs. −0.0101 became −0.01. |
| `d3782d7` | 1 | Merged and per-feature buffers describe the same distance and place. “Tokyo (within 1 m)” previously read as a plain area. |
| `384ec8b` | 7 | Ambiguous commas require scale evidence. Declared f32 NoData survives rounding and a declared NaN prevents edge guessing. Western and rare GBK names keep the intended encoding or visible uncertainty. Embedded tokens must not imply a map offset or additive raster. Previously 1,073 became 1.073 and −1.1 leaked into the valid range. |
| `2fc2b2b` | 4 | A count hint needs a word. Surplus CSV cells stay on their rows, GeoJSON IDs fill only missing properties, and unlocated rows remain in the table outside the map count. Previously a surplus field disappeared and 20 placed rows counted as 21. |
| `895bcce` | 2 | Survey coordinate headers survive reordering. Repeated origins are excluded by row without losing a valid zero coordinate. The former detector missed the pair or reported no exclusions. |
| `91f1f12` | 1 | A plain coordinate pair wins at 98% coverage, with the other fix preferred below it in the generated tables. The former preference selected the wrong pair. |
| `dfebcdf` | 1 | Geographic GeoJSON has a known CRS. The old importer raised a guessed-GPS assumption. |
| `9e237e7` | 2 | GBK after a long ASCII prefix still decodes and source bytes stay intact. Repeated spreadsheet headers each address a different column. The old paths failed to decode or kept duplicate headings. |
| `88620f7` | 1 | Corrupting each shape in turn reports its own row and preserves other shapes and all attributes. The old exclusion was missing. |
| `d135fef` | 1 | All 64 six-choice temperature histories use the stored range and apply the Kelvin adjustment once, within 1e−6. Earlier choices changed the result. |
| `7245e36` | 3 | Removing a unit clears it, encoding changes preserve a converted GPS copy, and declining repeated placements yields a table. A unit, original coordinates or drawable geometry previously persisted incorrectly. |
| `b255872` · #30 | 2 | With a scripted transport, a 400 retry changes only tool choice and stays model-local. Repair messages identify each bare step and missing inputs. The old session failed the retry or omitted repair details. |

Find them by `history_` in [core](crates/lm-core/tests/history.rs), [profile](crates/lm-profile/tests/history.rs), [mapview](crates/lm-mapview/tests/history.rs), [jobs import](crates/lm-jobs/src/import/tests.rs), [Excel](crates/lm-jobs/src/import/excel.rs), [inspection](crates/lm-jobs/src/inspect.rs), [action cards](crates/lm-jobs/src/actions/tests.rs), [Ask](crates/lm-ask/src/tests.rs), and UI [workspace](crates/lm-ui/src/workspace.rs), [saving](crates/lm-ui/src/saving.rs) and [credits](crates/lm-ui/src/basemap.rs).

**Old-code check.** In an isolated archive of the base under `target/persistent/red`, I kept the new tests and restored the relevant pre-fix implementations from `git show <fix>^:<path>`. I used whole files for the old place index and GeoTIFF reader, functions or individual branches elsewhere. For code that moved, I adapted call sites, including passing the drawn credits to the old inline attribution logic. Multiple old branches were active together. This tests the historical failure mechanisms on compatible scaffolding. It does not imply that every historical checkout built, or isolate every change independently. All 39 failed in that run. For example, the old GeoTIFF reader failed on the first CRS lookup, so that failure alone does not isolate its separate planar flag issue.

To run the focused suite from the workspace root, use the following command. The full workspace gate was also attempted separately.

```sh
cargo test --lib --test history --no-fail-fast -p lm-core -p lm-profile \
  -p lm-jobs -p lm-mapview -p lm-ui -p lm-ask history_
```

The local replay used `--config 'profile.dev.package."*".opt-level=0'` before `test` to limit rebuild time. The ignored `target/persistent/replay.py` and `red-tiff.log` record the exact local edits and failures. The source history and table above identify the fixes after a build-cache cleanup. I did not disable existing tests or update expected fixture outputs.

**Coverage limits.** These are the fixes for which I obtained executable old-code failures. They do not cover all historical bugs. Examples outside this set include Dock/Open With events, keyboard focus and table scrolling, floating-panel wheel routing, live account redirects and Mac App Store entitlements, pixel layout, long-running fuzz timeouts and full multi-step Ask workflows. A timing comparison alone would be a poor regression test for a hang. I did not count an example as a new historical property just because it already passes.

## Invariants and counterexamples

These are finite checks, direct arguments and concrete counterexamples. I did not run a general-purpose proof assistant or establish a formal proof for all inputs. The historical rules above are additional checked invariants. The audit concentrates on the affected paths and state transitions.

| Proposed invariant in plain words | Evidence and scope |
|---|---|
| Skipping a Latin candidate cannot discard a match within the edit allowance. | Each missing query bit represents at least one character absent from both complete spellings. From any candidate prefix, an insertion or substitution adds at most one missing bit. A deletion or adjacent swap adds none. A hash collision, extra suffix or second spelling can only allow more candidates. A literal later-word prefix is missing no bits. The Chinese result is calculated separately. `letter_mask_preserves_ranked_matches` compared 896 ranked searches with the mask disabled on 256 constructed names. |
| A key shorter than query length minus one cannot give an eligible typo prefix. | Every prefix is at most the key length and the previous loop accepted only columns with `j + 1 >= n`. A separate Rust checker compared the old function and the new mask plus function against a full optimal-string-alignment matrix. It enumerated queries of length 4–9 and keys of length 0–9 over `ab`, and lengths 4–6 and 0–6 over `a!b` (including a bit collision). All 2,182,113 pairs agreed. |
| Invalid or blank typed cells are null. A text numeral, a number and a boolean have distinct namespaces. Signed zeros remain distinct. | `distinct_and_null_counts_match_the_display_key_rule` compared all 3,375 ordered triples from 15 typed cells to the old tagged string keys, including NaN, infinity, adjacent floats, signed zero, whitespace and mixed types. Only finite numbers enter the sort. Equal bit patterns are adjacent under total ordering. |
| Borrowed text preserves whitespace, case and ordering rules. | `borrowed_text_preserves_trimming_and_case_rules` checked eight operators over eight strings, four paddings and eight needles. The real-data comparison also exercised date ranges and numeric formatting. |
| Provider IDs are unique, retain chooser order and resolve back to their definitions. | `auto_is_the_default_and_ids_are_unique` checks the five ordered IDs, each lookup and the Auto fallback. It now sorts before checking for duplicates. |
| A selection contains unique rows in one active layer and two Escapes clear it. | `every_short_selection_sequence_stays_in_one_layer_and_escapes` checks every prefix of 46,656 six-event sequences, starting empty with two layers, two rows each, Escape and removal of layer 1. |
| Undo, redo, divergent edits and a failed rename plus invalid visibility edit restore the expected document and stack position. | `bounded_edit_histories_match_snapshots` compares the actual stack to saved document snapshots over all 3,125 depth-five paths from the sample. The model uses snapshots of successful edits, so this verifies history semantics. The stronger rollback claim below fails. |
| Imports preserve source bytes and superseded work cannot commit its results. | Existing fixture byte comparisons, `history_ascii_prefix_does_not_hide_late_gbk`, cancellation cleanup, the 1,000 rapid parameter changes test and the one-undo-step job test passed on macOS. These cover their actual fixtures and schedules. |

### Four broader claims that failed

I ran separate probes so these counterexamples do not become tests that bless unintended results. No behavior was changed for them.

1. **A failed transaction restores every document field.** Start with `document::tests::sample()` and clone a layer with ID 100. Apply a single transaction adding it twice at index 0. The second operation returns `DuplicateLayer`. The inverse removes the first copy, but `next_layer_id` goes from 4 to 101. The allocator may intentionally reserve IDs. Changing ID reuse needs a decision.
2. **Limiting coincident hits always gives a prefix of the full ranking.** Index 101 identical point rows at (0°, 0°). Query at the projected origin, default symbol, 1 metre/pixel. Limit 1 returned row 96 at zero distance. Limit 101 put row 100 first, also at zero. `HitIndex::query_limited` stops at equality on distance before considering later rows that could win a tie. The particular row depends on tree traversal.
3. **Any ordered finite bounds with a positive step are safe for export ticks.** In an overflow-checked build `ticks(1e20, 1e20, 1.0)` panics at `k0 + 10_000` after the cast saturates. This is far outside normal longitude bounds. The probe establishes a helper-level counterexample, with no demonstrated path from ordinary map export.
4. **Plain area names are always preserved in result captions.** `area_phrase("A (within B)")` returns “within B of A”. The helper infers a buffer from the name alone. That string can also be a literal imported name. A reliable distinction would need separate provenance.

The first two probes ran in an isolated test tree. The latter two used the unchanged functions extracted verbatim from the base in a `rustc --test -C overflow-checks=yes` harness. The log files under `target/persistent` are `green-probes.log` and `limits.log`. The bounded search checker is `osa.py` and its generated `osa.rs`.

## Verification and remaining blockers

| macOS check | Result |
|---|---|
| `cargo build -p layeredmap` | Passed and linked the native desktop executable in the dev profile. No interactive launch or visual sign-off. |
| `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` | Passed on the final Rust files. Cargo also printed its existing rustgis-python manifest advisory. |
| `cargo xtask layers` | Passed, including 13 NimbleMap crates and the network gate. |
| `cargo xtask ci` | **Failed on the base and after edits.** The two lm-account redirect tests cannot bind a local listener. The combined command stops there. |
| `cargo test --workspace --no-fail-fast` on base production code | 1,409 passed, 119 failed, 46 already ignored. |
| Same full workspace command on the final changes | 1,453 passed, 119 failed, 46 already ignored. Every baseline test name and result was retained. All 44 added tests passed, comprising the 39 historical failures above and five further invariant tests. The existing provider test was also strengthened. |
| Archive suite with a writable `HOME` | 11 of 11 passed on both versions, including the two default-cache failures. |

The 119 failures match by name in the two runs. **84** reported “No adapter found” in the egui graphics harness. **33** reported permission errors in tests using local sockets, across account, Ask, jobs, the UI and upstream tests. **Two** were archive-cache failures in lm-jobs. I reran the archive module from the built test binary with `HOME` under `target/persistent/home`. The main runs used the same default home for comparability. Both hostile-parameter suites passed. I kept the failing tests enabled and did not substitute a dummy renderer. The comparison cannot rule out regressions in tests that could not exercise their assertions.

The build initially could not download the renderer's five sample GeoJSON files. I read the existing copies from the other checkout's ignored RustGIS render build cache and copied them into this checkout's `target/persistent/data`. I set `RUSTGIS_DATA_DIR` to that directory, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_INCREMENTAL=0`. I made no edits in the other checkout. The three pre-existing CRLF CSVs still show as modified and their byte hashes are unchanged.

**Review and scope.** An independent agent reviewed the analysis refactor and job changes, including the added properties. No blocking issue was found. I applied two length checks to catch silent truncation and clarified the search test's scope. Windows, Linux and wasm32 builds were not run. The wasm32 target was not installed. No platform-specific code or UI production code changed. The remaining verification needs a macOS test environment with local listeners, a graphics adapter and writable user caches. The CI gate remains red and Git metadata is read-only here, so all work is uncommitted on the requested branch.

**Local evidence.** The ignored build directory `target/persistent/` contains the timing samples in `paired.log`, comparison outputs in `original-cmp.log` and `deps-cmp.log`, old-behavior failures in `red-tiff.log`, workspace results in `baseline-all.log` and `final-all.log`, and the result comparison in `audit.py`. Those are local build products and may disappear with `cargo clean`. The benchmark and regression tests are in the source tree.
