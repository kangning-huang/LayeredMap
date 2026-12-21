use std::path::PathBuf;

use lm_core::model::{AssumptionKind, ImportStatus, LayerKind, Treatment};

use super::*;

pub(super) fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

/// The generated fixtures (`cargo xtask fixtures`): `$LM_FIXTURES_DIR`, else `fixtures/generated`,
/// when the folder exists.
pub(super) fn generated() -> Option<PathBuf> {
    let dir = std::env::var_os("LM_FIXTURES_DIR").map(PathBuf::from).unwrap_or_else(|| fixtures().join("generated"));
    dir.is_dir().then_some(dir)
}

/// The data file with extension `ext` in a generated fixture's folder (`T3` → `t3_rows.csv`).
pub(super) fn generated_file(id: &str, ext: &str) -> Option<PathBuf> {
    std::fs::read_dir(generated()?.join(id))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == ext) && !p.file_name().and_then(|n| n.to_str()).unwrap_or("").starts_with('.'))
}

fn open(rel: &str) -> Result<Vec<ImportedLayer>, ImportError> {
    import_path(&fixtures().join(rel), &Ctx::detached(Ticket::default()))
}

fn has(l: &ImportedLayer, k: AssumptionKind) -> bool {
    l.profile.assumptions.iter().any(|a| a.kind == k)
}

pub(super) fn sha(path: &std::path::Path) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(std::fs::read(path).unwrap()).to_vec()
}

#[test]
fn t1_csv_lands_with_a_visible_assumption_and_six_exclusions() {
    let l = open("T1/schools.csv").unwrap();
    let l = &l[0];
    assert_eq!(l.profile.kind, LayerKind::Points);
    assert_eq!(l.profile.count, 242, "248 rows, 6 without a location");
    assert_eq!(l.profile.exclusions.len(), 6, "{:?}", l.profile.exclusions);
    assert_eq!(l.status, ImportStatus::CompleteWithExclusions);
    let a = l.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::CsvCoordinateColumns).unwrap();
    assert_eq!(a.treatment, Treatment::Visible);
    assert!(a.line.starts_with("Located using "), "{}", a.line);
}

#[test]
fn t2_ambiguous_columns_need_a_decision_and_can_be_answered() {
    let l = open("T2/deliveries.csv").unwrap().remove(0);
    assert_eq!(l.status, ImportStatus::NeedsDecision);
    let q = l.profile.open_questions().next().unwrap().clone();
    assert_eq!(q.kind, AssumptionKind::CsvAmbiguousColumns);
    let pick = q.alternatives.iter().find(|c| c.id.starts_with("columns:")).unwrap().clone();
    let fixed = relocate_csv(&l, &pick).unwrap();
    assert_ne!(fixed.status, ImportStatus::NeedsDecision);
    let not_sure = relocate_csv(&l, &lm_core::model::Choice::not_sure()).unwrap();
    assert_eq!(not_sure.profile.kind, LayerKind::Table);
}

#[test]
fn t4_gbk_csv_keeps_raw_strings() {
    let l = open("T4/stations_gbk.csv").unwrap().remove(0);
    assert_eq!(l.profile.encoding.as_deref(), Some("GBK"));
    let LayerData::Vector(ds) = &l.data else { panic!() };
    let has_leading_zero = ds.features.iter().any(|f| f.attrs.iter().any(|v| matches!(v, rustgis_engine::data::Value::Text(t) if t.len() > 1 && t.starts_with('0') && t.chars().all(|c| c.is_ascii_digit()))));
    assert!(has_leading_zero, "leading-zero codes stay as written");
}

#[test]
fn v1_geojson_districts_open_as_areas() {
    let l = open("V1/districts.geojson").unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].profile.kind, LayerKind::Areas);
    assert_eq!(l[0].profile.count, 17);
}

#[test]
fn v2_mixed_geometry_is_split() {
    let l = open("V2/mixed.geojson").unwrap();
    assert_eq!(l.len(), 3, "points, lines and areas");
    assert!(l.iter().all(|x| has(x, AssumptionKind::MixedGeometrySplit)));
}

#[test]
fn v3_shapefile_without_prj_assumes_gps_coordinates() {
    let l = open("V3/sites.shp").unwrap().remove(0);
    assert!(has(&l, AssumptionKind::NoCrsLonLat), "{:?}", l.profile.assumptions);
    assert_eq!(l.profile.kind, LayerKind::Points);
}

#[test]
fn v4_projected_shapefile_asks_where_and_can_be_placed() {
    let l = open("V4/districts_gk.shp").unwrap().remove(0);
    assert!(has(&l, AssumptionKind::NoCrsProjected), "{:?}", l.profile.assumptions);
    assert_eq!(l.status, ImportStatus::NeedsDecision);
    assert!(l.profile.extent_wgs84.is_none(), "not drawn until placed");
}

#[test]
fn v5_gbk_dbf_is_read_as_chinese() {
    let l = open("V5/places_gbk.shp").unwrap().remove(0);
    assert_eq!(l.profile.encoding.as_deref(), Some("GBK"));
    let LayerData::Vector(ds) = &l.data else { panic!() };
    let name = ds.field_index("name").unwrap();
    assert_eq!(ds.value(0, name), &rustgis_engine::data::Value::Text("人民广场".into()));
}

#[test]
fn c1_amap_named_file_asks_to_convert() {
    let l = open("C1/amap_pois.csv").unwrap().remove(0);
    assert!(has(&l, AssumptionKind::ChinaOffsetNamed), "{:?}", l.profile.assumptions);
}

#[test]
fn r6_raster_opens_with_its_nodata_assumption() {
    let dir = fixtures().join("R6");
    let tif = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "tif")).unwrap();
    let l = import_path(&tif, &Ctx::detached(Ticket::default())).unwrap().remove(0);
    assert_eq!(l.profile.kind, LayerKind::Raster);
    assert!(has(&l, AssumptionKind::RasterNoData), "{:?}", l.profile.assumptions);
}

#[test]
fn every_hand_made_fixture_opens_and_stays_byte_identical() {
    let mut opened = 0;
    for dir in std::fs::read_dir(fixtures()).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        if dir.file_name().is_some_and(|n| n == "generated") {
            continue;
        }
        for f in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()) {
            let n = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            // Expected-answer files sit beside the data; they are CSVs but not inputs.
            if n.starts_with('.')
                || n.starts_with("expected")
                || n.contains("TODO")
                || n == "vectors.csv"
                || !matches!(ext.as_str(), "csv" | "geojson" | "shp" | "zip" | "tif" | "gpkg" | "xlsx" | "kml" | "kmz" | "gpx" | "nc")
            {
                continue;
            }
            let siblings: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
            let before: Vec<Vec<u8>> = siblings.iter().map(|p| sha(p)).collect();
            let r = import_path(&f, &Ctx::detached(Ticket::default()));
            let after: Vec<Vec<u8>> = siblings.iter().map(|p| sha(p)).collect();
            assert_eq!(before, after, "{} changed a source file", f.display());
            let now: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
            assert_eq!(siblings.len(), now.len(), "{} left a file beside it", f.display());
            match r {
                Ok(layers) => {
                    assert!(!layers.is_empty(), "{}", f.display());
                    opened += 1;
                }
                // Some fixtures (V9's GeoPackage, P1) may honestly fail; never with a panic.
                Err(e) => eprintln!("{}: {e}", f.display()),
            }
        }
    }
    assert!(opened >= 15, "only {opened} fixtures opened");
}

#[test]
fn unsafe_archives_and_huge_rasters_are_refused_quickly() {
    let Some(generated) = generated() else {
        eprintln!("skipped: no generated fixtures (set LM_FIXTURES_DIR or run cargo xtask fixtures)");
        return;
    };
    for (f, word) in [("X1/x1_bomb.zip", "archives inside"), ("X2/x2_traversal.zip", "outside"), ("X4/x4_billion.tif", "pixels")] {
        let p = generated.join(f);
        if !p.exists() {
            continue;
        }
        let t = std::time::Instant::now();
        let err = import_path(&p, &Ctx::detached(Ticket::default())).err().unwrap();
        assert!(err.to_string().contains(word), "{f}: {err}");
        assert!(t.elapsed().as_secs_f64() < 1.0, "{f} took {:?}", t.elapsed());
    }
}

#[test]
fn a_canceled_import_returns_nothing() {
    let t = Ticket::default();
    t.cancel();
    assert_eq!(import_path(&fixtures().join("T1/schools.csv"), &Ctx::detached(t)).err(), Some(ImportError::Canceled));
}

#[test]
fn unsupported_and_missing_files_say_so_plainly() {
    let dir = std::env::temp_dir().join(format!("lm-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dwg = dir.join("plan.dwg");
    std::fs::write(&dwg, b"AC1032 not really").unwrap();
    assert_eq!(import_path(&dwg, &Ctx::detached(Ticket::default())).err().unwrap().to_string(), "NimbleMap can't open .dwg files yet.");
    let gone = import_path(&dir.join("gone.csv"), &Ctx::detached(Ticket::default())).err().unwrap();
    assert!(gone.to_string().contains("no longer where it was"), "{gone}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_job_thread_reports_stages_and_finishes() {
    let job = start(fixtures().join("V1/districts.geojson"), || {});
    let t = std::time::Instant::now();
    let mut stages = Vec::new();
    loop {
        for e in job.poll() {
            match e {
                ImportEvent::Stage(s) => stages.push(s),
                ImportEvent::Preparing => {}
                ImportEvent::Done(r) => {
                    assert!(r.is_ok());
                    assert!(stages.contains(&Stage::Profile));
                    return;
                }
            }
        }
        assert!(t.elapsed().as_secs() < 30, "import never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// One stress result for the gate report (Stress tests: fixture ID · measured value · threshold ·
/// pass/fail), printed as a `STRESS` line that `cargo xtask stress` collects.
pub(super) fn stress_line(fixture: &str, measured: &str, threshold: &str, pass: bool) -> bool {
    println!("STRESS\t{fixture}\t{measured}\t{threshold}\t{}", if pass { "pass" } else { "FAIL" });
    pass
}

/// Imports a generated file and checks that it, and every file beside it, is byte-identical
/// afterwards (Gate 2: the source-unchanged hash check). Returns the result, the seconds the
/// import alone took, and whether the files are unchanged.
fn import_unchanged(id: &str, p: &std::path::Path) -> (Result<Vec<ImportedLayer>, ImportError>, f64, bool) {
    let siblings: Vec<PathBuf> = p.parent().and_then(|d| std::fs::read_dir(d).ok()).map_or_else(Vec::new, |rd| {
        rd.flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && !p.file_name().and_then(|n| n.to_str()).unwrap_or("").starts_with('.'))
            .collect()
    });
    let before: Vec<Vec<u8>> = siblings.iter().map(|p| sha(p)).collect();
    let t = std::time::Instant::now();
    let r = import_path(p, &Ctx::detached(Ticket::default()));
    let secs = t.elapsed().as_secs_f64();
    let after: Vec<Vec<u8>> = siblings.iter().map(|p| sha(p)).collect();
    let same = before == after;
    stress_line(&format!("{id} hash"), if same { "unchanged" } else { "CHANGED" }, "byte-identical", same);
    (r, secs, same)
}

/// The large stress fixtures (Gate 2): run with
/// `cargo test -p lm-jobs --release large_fixtures -- --ignored --nocapture`, or `cargo xtask stress`.
/// Every check runs and prints its line before the test fails on any of them.
#[test]
#[ignore = "needs the generated fixtures (several GB); run by hand or by cargo xtask stress"]
fn large_fixtures() {
    let Some(_) = generated() else {
        panic!("no generated fixtures: set LM_FIXTURES_DIR or run cargo xtask fixtures --large");
    };
    let mut ok = true;
    let mut missing = Vec::new();
    // X1: a ZIP bomb is rejected in under 1 second.
    match generated_file("X1", "zip") {
        Some(p) => {
            let (r, secs, same) = import_unchanged("X1", &p);
            let refused = matches!(r, Err(ImportError::Refused(_)));
            ok &= same & stress_line("X1", &format!("{secs:.3} s, refused: {refused}"), "refused in < 1 s", refused && secs < 1.0);
        }
        None => missing.push("X1"),
    }
    // T3: a 1,000,000-row CSV opens.
    match generated_file("T3", "csv") {
        Some(p) => {
            let (r, secs, same) = import_unchanged("T3", &p);
            let count = r.as_ref().ok().and_then(|l| l.first()).map_or(0, |l| l.profile.count);
            ok &= same & stress_line("T3", &format!("{count} rows in {secs:.2} s"), "opens, >= 1,000,000 rows", count >= 1_000_000);
            ok &= super::gate2_tests::check_generated_snapshot("T3", &[("t3_rows.csv".to_string(), r)]);
        }
        None => missing.push("T3"),
    }
    // R4: the 2 GB COG previews within 3 seconds.
    match generated_file("R4", "tif") {
        Some(p) => {
            // Timed first, before hashing reads the whole file into the system's cache.
            let t = std::time::Instant::now();
            let r = import_path(&p, &Ctx::detached(Ticket::default()));
            let secs = t.elapsed().as_secs_f64();
            let opened = r.is_ok();
            ok &= stress_line("R4", &format!("{secs:.2} s, opened: {opened}"), "preview < 3 s", opened && secs < 3.0);
            ok &= import_unchanged("R4", &p).2;
            ok &= super::gate2_tests::check_generated_snapshot("R4", &[("r4_cog.tif".to_string(), r)]);
        }
        None => missing.push("R4"),
    }
    // R5: the preparation step for the 4 GB TIFF without overviews can be canceled.
    match generated_file("R5", "tif") {
        Some(p) => {
            let before = sha(&p);
            let job = start(p.clone(), || {});
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let read = job.ticket.bytes();
            let t = std::time::Instant::now();
            job.cancel();
            let mut result = None;
            while t.elapsed().as_secs() < 10 {
                if let Some(ImportEvent::Done(r)) = job.poll().into_iter().find(|e| matches!(e, ImportEvent::Done(_))) {
                    result = Some(r);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let stopped = t.elapsed().as_secs_f64();
            let canceled = matches!(result, Some(Err(ImportError::Canceled)));
            ok &= stress_line(
                "R5",
                &format!("canceled after {} of {} bytes; stopped {stopped:.2} s after cancel", read.0, read.1),
                "canceled, stops < 2 s",
                canceled && stopped < 2.0,
            );
            let same = sha(&p) == before;
            ok &= stress_line("R5 hash", if same { "unchanged" } else { "CHANGED" }, "byte-identical", same);
        }
        None => missing.push("R5"),
    }
    // V6: a 500 MB GeoJSON opens while a 60 fps interface loop keeps polling (the plan's file is
    // an OpenStreetMap extract; a synthetic stand-in of the same size and shape is used until then).
    match generated_file("V6", "geojson") {
        Some(p) => {
            let before = sha(&p);
            let t = std::time::Instant::now();
            let job = start(p.clone(), || {});
            let (mut worst, mut last) = (0.0f64, std::time::Instant::now());
            let result = loop {
                let polled = job.poll();
                if let Some(ImportEvent::Done(r)) = polled.into_iter().find(|e| matches!(e, ImportEvent::Done(_))) {
                    break r;
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
                worst = worst.max(last.elapsed().as_secs_f64() * 1000.0);
                last = std::time::Instant::now();
                if t.elapsed().as_secs() > 300 {
                    break Err(ImportError::Canceled);
                }
            };
            let secs = t.elapsed().as_secs_f64();
            let n = result.as_ref().map(|l| l.iter().map(|x| x.profile.count).sum::<u64>()).unwrap_or(0);
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            ok &= stress_line(
                "V6",
                &format!(
                    "{name}: {} features in {secs:.1} s; interface loop's worst gap {worst:.0} ms",
                    lm_core::model::group_thousands(n)
                ),
                "opens, map stays interactive (gap ≤ 100 ms)",
                result.is_ok() && worst <= 100.0,
            );
            let same = sha(&p) == before;
            ok &= stress_line("V6 hash", if same { "unchanged" } else { "CHANGED" }, "byte-identical", same);
        }
        None => println!("STRESS\tV6\tnot run: no V6 GeoJSON in the generated fixtures\topens, map stays interactive\tn/a"),
    }
    if !missing.is_empty() {
        eprintln!("missing generated fixtures: {} (cargo xtask fixtures --large)", missing.join(", "));
    }
    assert!(ok, "a stress check failed (see the STRESS lines)");
    assert!(missing.is_empty(), "missing generated fixtures: {missing:?}");
}

#[test]
fn the_problem_list_holds_each_excluded_row_and_defuses_formulas() {
    let l = open("T1/schools.csv").unwrap().remove(0);
    let csv = problem_list_csv(&l);
    assert_eq!(csv.lines().count(), 1 + 6, "{csv}");
    assert!(csv.lines().next().unwrap().starts_with("row,reason,"));
    let mut x5 = l.clone();
    x5.profile.exclusions = vec![lm_core::model::Exclusion { row: 1, reason: "=HYPERLINK(\"x\")".into() }];
    x5.raw = None;
    assert!(problem_list_csv(&x5).contains("\"'=HYPERLINK(\"\"x\"\")\""));
}

#[test]
fn v4_where_should_this_data_be_finds_its_zone_near_shanghai() {
    let l = open("V4/districts_gk.shp").unwrap().remove(0);
    let c = place_candidates(&l, (121.47, 31.23));
    assert!(!c.is_empty(), "no candidates");
    assert!(c.len() <= 6);
    eprintln!("{:?}", c.iter().map(|x| (x.epsg, x.name.clone(), x.distance_km.round())).collect::<Vec<_>>());
    let best = &c[0];
    assert_eq!(best.epsg, 4549, "V4 expected.json: expected_top_candidate_epsg");
    assert!(best.distance_km < 30.0, "{best:?}");
    let placed = reproject(&l, u32::from(best.epsg)).unwrap();
    assert_eq!(placed.profile.kind, LayerKind::Areas);
    let e = placed.profile.extent_wgs84.unwrap();
    assert!((120.8..122.2).contains(&e.min_x) && (30.6..31.9).contains(&e.min_y), "{e:?}");
    let a = placed.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::NoCrsProjected).unwrap();
    assert!(a.confirmed_by_user && a.line.contains("100 m"), "{}", a.line);
    assert_ne!(placed.status, ImportStatus::NeedsDecision);
}

fn expected(id: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(fixtures().join(id).join("expected.json")).unwrap()).unwrap()
}

fn kind_word(k: LayerKind) -> &'static str {
    match k {
        LayerKind::Points => "point",
        LayerKind::Lines => "line",
        LayerKind::Areas => "area",
        _ => "other",
    }
}

#[test]
fn v9_geopackage_opens_as_one_group_of_three_layers() {
    let layers = open("V9/city_layers.gpkg").unwrap();
    let exp = &expected("V9")["groups"]["city_layers.gpkg"];
    assert_eq!(layers.len() as u64, exp["layer_count"].as_u64().unwrap());
    // One group: the same source file, each layer a member named after its table.
    let path = &layers[0].profile.source.path;
    assert!(path.ends_with("city_layers.gpkg"), "{path}");
    for l in &layers {
        assert_eq!(&l.profile.source.path, path);
        assert_eq!(l.profile.source.member.as_deref(), Some(l.name.as_str()));
        assert_eq!(l.profile.format, "GeoPackage");
        assert_eq!(l.profile.crs.value, lm_core::model::Crs::Wgs84, "{}", l.name);
        assert_eq!(l.profile.crs.confidence, lm_core::model::Confidence::Certain, "declared, not assumed");
        assert!(l.profile.crs.evidence.0.contains("EPSG:4326"), "{}", l.profile.crs.evidence.0);
        assert!(l.profile.exclusions.is_empty(), "{:?}", l.profile.exclusions);
        assert_eq!(l.status, ImportStatus::Complete, "{}: {:?}", l.name, l.profile.assumptions);
        assert!(l.profile.extent_wgs84.is_some());
    }
    for e in exp["layers"].as_array().unwrap() {
        let name = e["name"].as_str().unwrap();
        let l = layers.iter().find(|l| l.name == name).unwrap_or_else(|| panic!("no layer {name}"));
        assert_eq!(kind_word(l.profile.kind), e["geometry"].as_str().unwrap(), "{name}");
        assert_eq!(l.profile.count, e["count"].as_u64().unwrap(), "{name}");
    }
    // expected.json lists no assumptions for V9: nothing shown about the file (silent field roles
    // aside); a China offset notice may be added by the catalog.
    for l in &layers {
        assert!(
            l.profile.assumptions.iter().all(|a| a.treatment == Treatment::Silent || a.kind == AssumptionKind::ChinaOffsetPossible),
            "{}: {:?}",
            l.name,
            l.profile.assumptions
        );
    }
}

#[test]
fn v9_zipped_shapefile_in_nested_folders_still_opens() {
    let layers = open("V9/roads_bundle.zip").unwrap();
    let exp = &expected("V9")["archives"]["roads_bundle.zip"];
    assert_eq!(layers.len(), 1);
    let l = &layers[0];
    let e = &exp["layers"][0];
    assert_eq!(l.name, e["name"].as_str().unwrap());
    assert_eq!(kind_word(l.profile.kind), e["geometry"].as_str().unwrap());
    assert_eq!(l.profile.count, e["count"].as_u64().unwrap());
    assert_eq!(l.profile.source.member.as_deref(), exp["shapefile_path"].as_str());
    assert_eq!(l.profile.crs.value, lm_core::model::Crs::Wgs84);
}

/// The .gpkg and every SQLite sidecar beside it (present or not), hashed.
fn gpkg_state(gpkg: &std::path::Path) -> Vec<(String, Option<Vec<u8>>)> {
    ["", "-wal", "-shm", "-journal"]
        .into_iter()
        .map(|s| {
            let p = gpkg::sidecar(gpkg, s);
            (s.to_string(), p.exists().then(|| sha(&p)))
        })
        .collect()
}

#[test]
fn a_geopackage_and_its_sidecars_stay_byte_identical() {
    let gpkg = fixtures().join("V9/city_layers.gpkg");
    let before = gpkg_state(&gpkg);
    assert!(before.iter().skip(1).all(|(_, h)| h.is_none()), "the fixture has no sidecars to begin with");
    open("V9/city_layers.gpkg").unwrap();
    assert_eq!(before, gpkg_state(&gpkg), "the GeoPackage or a sidecar changed or appeared");
}

/// A GeoPackage another program has open in WAL mode, with a change still in its -wal: the change
/// is read (from a settled copy), and the file, its -wal and -shm stay exactly as they were.
#[test]
fn a_geopackage_with_changes_in_its_wal_is_read_whole_and_left_alone() {
    let dir = std::env::temp_dir().join(format!("lm-gpkg-wal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gpkg = dir.join("city.gpkg");
    std::fs::copy(fixtures().join("V9/city_layers.gpkg"), &gpkg).unwrap();
    let writer = rusqlite::Connection::open(&gpkg).unwrap();
    writer.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0)).unwrap();
    writer.execute_batch("PRAGMA wal_autocheckpoint = 0;").unwrap();
    // The R-tree triggers call GeoPackage SQL functions plain SQLite lacks.
    let triggers: Vec<String> = {
        let mut st = writer.prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    for t in triggers {
        writer.execute_batch(&format!("DROP TRIGGER \"{t}\";")).unwrap();
    }
    let cols: Vec<String> = {
        let mut st = writer.prepare("SELECT name FROM pragma_table_info('schools') WHERE pk = 0").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    let cols = cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    writer.execute_batch(&format!("INSERT INTO schools ({cols}) SELECT {cols} FROM schools LIMIT 1;")).unwrap();
    let before = gpkg_state(&gpkg);
    assert!(before[1].1.is_some() && before[2].1.is_some(), "the writer keeps a -wal and -shm");
    let files_before = std::fs::read_dir(&dir).unwrap().count();
    let layers = import_path(&gpkg, &Ctx::detached(Ticket::default())).unwrap();
    assert_eq!(before, gpkg_state(&gpkg), "the GeoPackage or a sidecar changed");
    assert_eq!(files_before, std::fs::read_dir(&dir).unwrap().count());
    let schools = layers.iter().find(|l| l.name == "schools").unwrap();
    assert_eq!(schools.profile.count, 9, "the row still in the -wal is read");
    drop(writer);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn t5_excel_opens_the_only_sheet_with_coordinates() {
    let l = open("T5/survey.xlsx").unwrap().remove(0);
    let exp = expected("T5");
    let want = exp["chosen_sheet"].as_str().unwrap();
    let sheet = exp["sheets"].as_array().unwrap().iter().find(|s| s["name"] == want).unwrap();
    assert_eq!(l.profile.format, "Excel");
    assert_eq!(l.profile.source.member.as_deref(), Some(want));
    assert_eq!(l.profile.kind, LayerKind::Points);
    assert_eq!(l.profile.count, sheet["rows"].as_u64().unwrap());
    assert!(l.profile.exclusions.is_empty(), "{:?}", l.profile.exclusions);
    assert_eq!(l.status, ImportStatus::Complete);
    let a = l.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::ExcelSheet).unwrap();
    assert_eq!(a.treatment, Treatment::Visible);
    assert_eq!(a.line, format!("Opened sheet '{want}'."));
    let names: Vec<&str> = exp["sheets"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(a.alternatives.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), names, "the other sheets are the alternatives");
    // crs_wgs84_assumed: for tables, the coordinate-columns line says "as GPS coordinates (WGS 84)".
    let c = l.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::CsvCoordinateColumns).unwrap();
    assert_eq!(c.treatment, Treatment::Visible);
    let coords = &sheet["coordinates"];
    assert_eq!(c.line, lm_profile::lines::csv_located(coords["x"].as_str().unwrap(), coords["y"].as_str().unwrap()));
    // The cells are kept as written, for relocation and the problem list.
    assert_eq!(l.raw.as_ref().map(|r| r.rows.len()), Some(20));
    let LayerData::Vector(ds) = &l.data else { panic!() };
    for (field, _) in exp["fields"].as_object().unwrap() {
        assert!(ds.field_index(field).is_some(), "no field {field}");
    }
}

#[test]
fn t5_another_sheet_can_be_chosen_and_columns_changed_without_losing_the_sheet() {
    let l = open("T5/survey.xlsx").unwrap().remove(0);
    let summary = lm_core::model::Choice::new("sheet:Summary", "Summary");
    let s = choose_sheet(&l, &summary).unwrap();
    assert_eq!(s.name, l.name);
    assert_eq!(s.profile.source.member.as_deref(), Some("Summary"));
    assert_eq!(s.profile.kind, LayerKind::Table);
    let a = s.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::ExcelSheet).unwrap();
    assert_eq!((a.chosen.id.as_str(), a.confirmed_by_user), ("sheet:Summary", true));
    assert_eq!(a.line, "Opened sheet 'Summary'.");
    assert!(choose_sheet(&l, &lm_core::model::Choice::not_sure()).is_err());
    // Changing the coordinate columns keeps the format, the sheet and the sheet choice.
    let t = relocate_csv(&l, &lm_core::model::Choice::not_sure()).unwrap();
    assert_eq!(t.profile.kind, LayerKind::Table);
    assert_eq!(t.profile.format, "Excel");
    assert_eq!(t.profile.source.member.as_deref(), Some("Schools"));
    assert!(has(&t, AssumptionKind::ExcelSheet));
}

#[test]
fn excel_sources_stay_byte_identical() {
    let x = fixtures().join("T5/survey.xlsx");
    let before = sha(&x);
    open("T5/survey.xlsx").unwrap();
    assert_eq!(before, sha(&x));
}

#[test]
fn switched_off_p1_formats_are_refused_plainly() {
    let gpkg = fixtures().join("V9/city_layers.gpkg");
    let xlsx = fixtures().join("T5/survey.xlsx");
    let msg = |p: &std::path::Path, head: &[u8]| pick_adapter(p, head, false).err().map(|e| e.to_string());
    assert_eq!(msg(&gpkg, b"SQLite format 3\0"), Some("NimbleMap can't open .gpkg files yet.".into()));
    // An .xlsx starts like a ZIP: it must not reach the zipped-Shapefile reader.
    assert_eq!(msg(&xlsx, b"PK\x03\x04"), Some("NimbleMap can't open .xlsx files yet.".into()));
    assert_eq!(pick_adapter(&gpkg, b"SQLite format 3\0", true).map(|a| a.name()).ok(), Some("GeoPackage"));
    assert_eq!(pick_adapter(&xlsx, b"PK\x03\x04", true).map(|a| a.name()).ok(), Some("Excel"));
    assert_eq!(
        pick_adapter(&fixtures().join("V9/roads_bundle.zip"), b"PK\x03\x04", false).map(|a| a.name()).ok(),
        Some("Zipped Shapefile")
    );
}

#[test]
fn canceled_p1_imports_return_nothing() {
    for f in ["V9/city_layers.gpkg", "T5/survey.xlsx"] {
        let t = Ticket::default();
        t.cancel();
        assert_eq!(import_path(&fixtures().join(f), &Ctx::detached(t)).err(), Some(ImportError::Canceled), "{f}");
        // Canceled after detection: each reader checks the ticket while reading.
        let t = Ticket::default();
        let ctx = Ctx::detached(t.clone());
        let p = fixtures().join(f);
        let a = pick_adapter(&p, b"", true).unwrap();
        let m = a.open_metadata(&p, &ctx).unwrap();
        t.cancel();
        assert_eq!(a.stream_features(&p, &m, &ctx).err(), Some(ImportError::Canceled), "{f}");
    }
}

#[test]
fn zip_based_documents_are_not_taken_for_zipped_shapefiles() {
    // survey.xlsx-style input goes to Excel, by extension, before the ZIP magic is looked at.
    let xlsx = fixtures().join("T5/survey.xlsx");
    let head = std::fs::read(&xlsx).unwrap();
    assert!(head.starts_with(b"PK\x03\x04"));
    assert_eq!(pick_adapter(&xlsx, &head, true).map(|a| a.name()).ok(), Some("Excel"));
    assert_eq!(pick_adapter(std::path::Path::new("Survey.XLSX"), b"PK\x03\x04", true).map(|a| a.name()).ok(), Some("Excel"));
    // A KMZ has its own adapter.
    assert_eq!(pick_adapter(std::path::Path::new("places.kmz"), b"PK\x03\x04", true).map(|a| a.name()).ok(), Some("KMZ"));
    for f in ["report.docx", "slides.pptx", "sheet.ods"] {
        let ext = f.rsplit('.').next().unwrap();
        let e = pick_adapter(std::path::Path::new(f), b"PK\x03\x04", true).err().map(|e| e.to_string());
        assert_eq!(e, Some(format!("NimbleMap can't open .{ext} files yet.")), "{f}");
    }
    // A ZIP without a telling name is still tried as a zipped Shapefile.
    assert_eq!(pick_adapter(std::path::Path::new("download"), b"PK\x03\x04", true).map(|a| a.name()).ok(), Some("Zipped Shapefile"));
}

/// R6: scale 0.1 and offset −100 come from the GDAL metadata, so the values shown are decoded
/// (about 0–160), never the raw integers (a wrong number would be an S1).
#[test]
fn r6_scale_and_offset_are_applied() {
    let l = open("R6/scaled.tif").unwrap().remove(0);
    let b = &l.profile.bands[0];
    assert_eq!(b.scale, Some(0.1), "{b:?}");
    assert_eq!(b.offset, Some(-100.0));
    let (lo, hi) = (b.min.unwrap(), b.max.unwrap());
    assert!(lo >= -1.0 && hi <= 161.0 && hi > 50.0, "decoded range {lo}..{hi}");
}

#[test]
fn geojson_states_no_assumed_gps_line() {
    let l = open("V1/districts.geojson").unwrap().remove(0);
    assert!(!has(&l, AssumptionKind::NoCrsLonLat), "{:?}", l.profile.assumptions);
    assert_eq!(l.profile.crs.value, lm_core::model::Crs::Wgs84);
}

/// Review finding (S1): the NoData line must be true. R6's −9999 border is left out of the band's
/// numbers and drawn clear; choosing "a real value" puts it back, and the line says so.
#[test]
fn r6_detected_nodata_is_applied_and_can_be_changed() {
    let l = open("R6/scaled.tif").unwrap().remove(0);
    let LayerData::Raster(r) = &l.data else { panic!() };
    assert_eq!(r.nodata, Some(-9999.0));
    let b = &l.profile.bands[0];
    assert!(b.min.unwrap() > -1.0, "the −9999 border is out of the range: {:?}", b.min);
    let a = l.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::RasterNoData).unwrap().clone();
    let real = a.alternatives.iter().find(|c| c.id == "value").unwrap().clone();
    let changed = rechoose_raster(&l, a.kind, &a.subject, &real).unwrap();
    let LayerData::Raster(r2) = &changed.data else { panic!() };
    assert_eq!(r2.nodata, None);
    assert!(changed.profile.bands[0].min.unwrap() < -1000.0, "now −9999 × 0.1 − 100 is in the range");
    let line = &changed.profile.assumptions.iter().find(|x| x.kind == AssumptionKind::RasterNoData).unwrap().line;
    assert!(line.contains("real value"), "{line}");
}

/// Review finding (S1): changing the text encoding re-reads the file in that encoding.
#[test]
fn v5_text_encoding_can_be_changed() {
    let l = open("V5/places_gbk.shp").unwrap().remove(0);
    let utf8 = lm_core::model::Choice::new("utf8", "Unicode (UTF-8)");
    let changed = reread_encoding(&l, &utf8).unwrap();
    let LayerData::Vector(ds) = &changed.data else { panic!() };
    let name = ds.field_index("name").unwrap();
    assert_ne!(ds.value(0, name), &rustgis_engine::data::Value::Text("人民广场".into()));
    let back = reread_encoding(&changed, &lm_core::model::Choice::new("gbk", "Chinese (GBK)")).unwrap();
    let LayerData::Vector(ds) = &back.data else { panic!() };
    assert_eq!(ds.value(0, name), &rustgis_engine::data::Value::Text("人民广场".into()));
}

/// Writes `text` to a fresh temporary CSV and imports it.
fn import_text(file: &str, text: &str) -> ImportedLayer {
    let dir = std::env::temp_dir().join(format!("lm-numstyle-{}-{file}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(file);
    std::fs::write(&path, text).unwrap();
    let l = import_path(&path, &Ctx::detached(Ticket::default())).unwrap().remove(0);
    let _ = std::fs::remove_dir_all(dir);
    l
}

fn column(l: &ImportedLayer, name: &str) -> Vec<rustgis_engine::data::Value> {
    let LayerData::Vector(ds) = &l.data else { panic!() };
    let i = ds.field_index(name).unwrap();
    (0..ds.features.len()).map(|r| ds.value(r, i).clone()).collect()
}

#[test]
fn csv_thousands_separators_are_read_as_thousands() {
    // Regression (S1): "12,500" was read as 12.5.
    use rustgis_engine::data::Value;
    let l = import_text(
        "towns.csv",
        "name,population,lon,lat\nA,\"12,500\",121.40,31.20\nB,\"3,400\",121.41,31.21\nC,\"1,250,000\",121.42,31.22\nD,980,121.43,31.23\n",
    );
    assert_eq!(column(&l, "population"), vec![Value::Int(12_500), Value::Int(3_400), Value::Int(1_250_000), Value::Int(980)]);
    // Only d,ddd values and a comma delimiter: not guessed, kept as written.
    let l = import_text("towns2.csv", "name,population,lon,lat\nA,\"12,500\",121.40,31.20\nB,\"3,400\",121.41,31.21\n");
    assert_eq!(column(&l, "population"), vec![Value::Text("12,500".into()), Value::Text("3,400".into())]);
    // With semicolons, decimal commas.
    let l = import_text("werte.csv", "name;wert;lon;lat\nA;12,500;121,40;31,20\nB;3,400;121,41;31,21\n");
    assert_eq!(column(&l, "wert"), vec![Value::Float(12.5), Value::Float(3.4)]);
    assert_eq!(l.profile.kind, LayerKind::Points);
}

/// Review finding (S1): the header counts located points, not rows with no location.
#[test]
fn t1_counts_located_points() {
    let l = open("T1/schools.csv").unwrap().remove(0);
    assert_eq!(l.profile.count + l.profile.exclusions.len() as u64, 248, "{}", l.profile.subtitle());
    assert_eq!(l.profile.subtitle(), format!("{} points · schools.csv", l.profile.count));
}

/// Review finding (S2): nothing is dropped silently: extra CSV cells and GeoJSON ids are kept.
#[test]
fn ragged_rows_and_feature_ids_are_kept() {
    let csv = import_text("ragged.csv", "name,lon,lat\nA,121.4,31.2,extra\nB,121.5,31.3\n");
    let LayerData::Vector(ds) = &csv.data else { panic!() };
    assert!(ds.field_index("column 4").is_some(), "{:?}", ds.fields.iter().map(|f| &f.name).collect::<Vec<_>>());
    let dir = std::env::temp_dir().join(format!("lm-gj-id-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("ids.geojson");
    std::fs::write(&p, r#"{"type":"FeatureCollection","features":[{"type":"Feature","id":"a1","geometry":{"type":"Point","coordinates":[1,2]},"properties":{"n":1}}]}"#).unwrap();
    let l = import_path(&p, &Ctx::detached(Ticket::default())).unwrap().remove(0);
    let LayerData::Vector(ds) = &l.data else { panic!() };
    let i = ds.field_index("id").unwrap();
    assert_eq!(ds.value(0, i), &rustgis_engine::data::Value::Text("a1".into()));
    let _ = std::fs::remove_dir_all(dir);
}

/// Review finding (S3): a CSV whose first 64 KiB are ASCII but which is GBK further on.
#[test]
fn gbk_after_an_ascii_head_is_read_as_gbk() {
    let mut text = String::from("name,lon,lat\n");
    for i in 0..4000 {
        text.push_str(&format!("site{i},121.4,31.2\n"));
    }
    text.push_str("人民广场,121.47,31.23\n");
    let (bytes, _, _) = encoding_rs::GBK.encode(&text);
    let dir = std::env::temp_dir().join(format!("lm-gbk-tail-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("tail.csv");
    std::fs::write(&p, &bytes).unwrap();
    let l = import_path(&p, &Ctx::detached(Ticket::default())).unwrap().remove(0);
    assert_eq!(l.profile.encoding.as_deref(), Some("GBK"));
    let LayerData::Vector(ds) = &l.data else { panic!() };
    assert_eq!(ds.value(4000, 0), &rustgis_engine::data::Value::Text("人民广场".into()));
    let _ = std::fs::remove_dir_all(dir);
}

/// Fuzzing (Gate 2) found a `.shp` alone whose header promises more than the file holds: the
/// reader returned the same error forever and the import never finished.
#[test]
fn a_truncated_shapefile_without_its_index_finishes() {
    let dir = std::env::temp_dir().join(format!("lm-import-trunc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut shp = std::fs::read(fixtures().join("V3/sites.shp")).unwrap();
    shp[24..28].copy_from_slice(&1_000_000u32.to_be_bytes());
    shp.truncate(shp.len() - 6);
    let p = dir.join("cut.shp");
    std::fs::write(&p, &shp).unwrap();
    let job = start(p, || {});
    let t = std::time::Instant::now();
    let result = loop {
        if let Some(ImportEvent::Done(r)) = job.poll().into_iter().find(|e| matches!(e, ImportEvent::Done(_))) {
            break r;
        }
        assert!(t.elapsed().as_secs() < 10, "the import never finished");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let l = result.unwrap().remove(0);
    assert_eq!(l.profile.count, 24, "the shapes before the cut");
    assert!(l.profile.notices.iter().any(|n| n.contains("couldn't be read")), "{:?}", l.profile.notices);
    let _ = std::fs::remove_dir_all(dir);
}

/// Review finding (S2): a shape that can't be read is listed in the import report at its own row
/// (not dropped, and the rows after it keep their own attributes).
#[test]
fn an_unreadable_shape_is_listed_not_dropped() {
    let dir = std::env::temp_dir().join(format!("lm-unreadable-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for ext in ["shp", "shx", "dbf", "cpg"] {
        std::fs::copy(fixtures().join(format!("V3/sites.{ext}")), dir.join(format!("sites.{ext}"))).unwrap();
    }
    let good = open("V3/sites.shp").unwrap().remove(0);
    // Mark the second record's shape type as unknown (99).
    let mut shp = std::fs::read(dir.join("sites.shp")).unwrap();
    let len1 = u32::from_be_bytes(shp[104..108].try_into().unwrap()) as usize * 2;
    let second = 100 + 8 + len1;
    shp[second + 8..second + 12].copy_from_slice(&99i32.to_le_bytes());
    std::fs::write(dir.join("sites.shp"), &shp).unwrap();
    let bad = import_path(&dir.join("sites.shp"), &Ctx::detached(Ticket::default())).unwrap().remove(0);
    let (LayerData::Vector(g), LayerData::Vector(b)) = (&good.data, &bad.data) else { panic!() };
    assert_eq!(b.features.len(), g.features.len(), "no row dropped");
    assert!(bad.profile.exclusions.iter().any(|e| e.row == 2 && e.reason.contains("couldn't be read")), "{:?}", bad.profile.exclusions);
    assert_eq!(b.features[2].attrs, g.features[2].attrs, "the next row keeps its own attributes");
    assert_eq!(b.features[1].attrs, g.features[1].attrs, "the unreadable row keeps its attributes");
    let _ = std::fs::remove_dir_all(dir);
}

fn temperature_layer() -> (ImportedLayer, lm_core::model::Choice, lm_core::model::Choice) {
    let mut l = open("R6/scaled.tif").unwrap().remove(0);
    let kelvin = lm_core::model::Choice::new("kelvin", "Kelvin, shown in °C");
    let stored = lm_core::model::Choice::new("as_stored", "The values as stored");
    l.profile.assumptions.push(lm_core::model::Assumption {
        kind: AssumptionKind::RasterKelvin,
        subject: lm_core::model::Subject::Band(1),
        chosen: kelvin.clone(),
        alternatives: vec![kelvin.clone(), stored.clone()],
        confidence: lm_core::model::Confidence::Likely,
        consequence: lm_core::model::Consequence::ChangesNumbers,
        treatment: lm_core::model::Treatment::Visible,
        line: String::new(),
        confirmed_by_user: false,
    });
    (l, kelvin, stored)
}

// d135fef. All six-step histories ending in the same choice give the same values.
#[test]
fn history_kelvin_switches_use_file_offsets() {
    let (original, on, off) = temperature_layer();
    let band = &original.profile.bands[0];
    for mask in 0..64 {
        let mut layer = original.clone();
        for step in 0..6 {
            let celsius = mask & (1 << step) != 0;
            layer =
                rechoose_raster(&layer, AssumptionKind::RasterKelvin, &lm_core::model::Subject::Band(1), if celsius { &on } else { &off })
                    .unwrap();
            let shown = &layer.profile.bands[0];
            let delta = if celsius { 273.15 } else { 0.0 };
            for (actual, stored) in [(shown.min, band.min), (shown.max, band.max)] {
                assert!((actual.unwrap() - (stored.unwrap() - delta)).abs() < 1e-6, "mask={mask} step={step}");
            }
        }
    }
}

/// Second review (N1): applying raster choices again never shifts the numbers again. Kelvin on,
/// off and on again gives the same °C range; a NoData change in between doesn't double it.
#[test]
fn kelvin_choices_are_idempotent() {
    let (l, kelvin, stored) = temperature_layer();
    let s = lm_core::model::Subject::Band(1);
    let on = rechoose_raster(&l, AssumptionKind::RasterKelvin, &s, &kelvin).unwrap();
    let off = rechoose_raster(&on, AssumptionKind::RasterKelvin, &s, &stored).unwrap();
    let on2 = rechoose_raster(&off, AssumptionKind::RasterKelvin, &s, &kelvin).unwrap();
    let nd = on2.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::RasterNoData).unwrap().clone();
    let on3 = rechoose_raster(&on2, nd.kind, &nd.subject, &nd.chosen).unwrap();
    let range = |x: &ImportedLayer| (x.profile.bands[0].min.unwrap(), x.profile.bands[0].max.unwrap());
    let (a, b) = (range(&on), range(&off));
    assert!((a.0 - (b.0 - 273.15)).abs() < 1e-6, "{a:?} vs {b:?}");
    assert_eq!(range(&on2), a);
    assert_eq!(range(&on3), a);
    assert_eq!(off.profile.bands[0].unit.value.as_deref(), Some("K"));
    assert_eq!(on2.profile.bands[0].unit.value.as_deref(), Some("°C"));
}

/// Second review (N5): placing counts the shapes that were placed.
#[test]
fn placing_recounts() {
    let l = open("V4/districts_gk.shp").unwrap().remove(0);
    let placed = reproject(&l, 4549).unwrap();
    assert_eq!(placed.profile.count + placed.profile.exclusions.len() as u64, 17);
}

/// The location line of a layer located by one column, if any.
fn point_line(l: &ImportedLayer) -> Option<&lm_core::model::Assumption> {
    l.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::CsvCoordinateColumns && a.chosen.id.starts_with("point:"))
}

fn first_point(l: &ImportedLayer) -> (f64, f64) {
    let LayerData::Vector(ds) = &l.data else { panic!() };
    match ds.features.iter().find_map(|f| f.geometry.as_ref()) {
        Some(rustgis_engine::data::geometry::Geometry::Point(c)) => (c.x, c.y),
        other => panic!("{other:?}"),
    }
}

/// A table whose location is one WKT column (`the_geom`, as Socrata and CARTO export it).
#[test]
fn csv_wkt_point_column_is_located() {
    let l = import_text("wkt.csv", "name,the_geom\nA,POINT (-87.62 41.88)\nB,POINT (-87.65 41.90)\nC,POINT (-87.70 41.95)\nD,\n");
    assert_eq!(l.profile.kind, LayerKind::Points);
    assert_eq!(l.profile.count, 3);
    assert_eq!(l.profile.exclusions.len(), 1, "the blank row: {:?}", l.profile.exclusions);
    assert_eq!(l.profile.exclusions[0].row, 4);
    assert_eq!(l.profile.crs.value, lm_core::model::Crs::Wgs84);
    assert_eq!(first_point(&l), (-87.62, 41.88));
    let a = point_line(&l).unwrap();
    assert_eq!(a.treatment, Treatment::Visible);
    assert_eq!(a.line, "Located using the_geom as GPS coordinates (WGS 84).");
    assert_eq!(a.alternatives.last(), Some(&lm_core::model::Choice::not_sure()));
    assert!(l.profile.notices.is_empty(), "no 'no coordinate columns' notice: {:?}", l.profile.notices);
    // The column's text is kept as written.
    assert_eq!(column(&l, "the_geom")[0], rustgis_engine::data::Value::Text("POINT (-87.62 41.88)".into()));
}

/// Socrata's `Location 1`: `(lat, lon)`, or an address whose last line is the pair. Not sure
/// opens it as a table, and the point column can be chosen again.
#[test]
fn csv_socrata_location_column_is_located_and_can_be_changed() {
    let l = import_text(
        "socrata.csv",
        "Name,Location 1\n\
         A,\"(41.88, -87.62)\"\n\
         B,\"(41.90, -87.65)\"\n\
         C,\"121 N LaSalle St\nChicago, IL 60602\n(41.8837, -87.6324)\"\n\
         D,\"(41.95, -87.70)\"\n",
    );
    assert_eq!(l.profile.kind, LayerKind::Points);
    assert_eq!(l.profile.count, 4);
    assert!(l.profile.exclusions.is_empty(), "{:?}", l.profile.exclusions);
    assert_eq!(first_point(&l), (-87.62, 41.88), "latitude first");
    let LayerData::Vector(ds) = &l.data else { panic!() };
    assert!(
        matches!(ds.features[2].geometry, Some(rustgis_engine::data::geometry::Geometry::Point(c)) if c.x == -87.6324 && c.y == 41.8837),
        "the pair on the address's last line"
    );
    let a = point_line(&l).unwrap().clone();
    assert_eq!(a.line, "Located using Location 1 as GPS coordinates (WGS 84).");
    assert_eq!(a.chosen.id, "point:Location 1");

    let t = relocate_csv(&l, &lm_core::model::Choice::not_sure()).unwrap();
    assert_eq!(t.profile.kind, LayerKind::Table);
    assert!(t.profile.exclusions.is_empty());
    let ta = point_line(&t).map(|a| a.chosen.id.clone());
    assert_eq!(ta, None, "Not sure is recorded on the line");
    let ta = t.profile.assumptions.iter().find(|a| a.kind == AssumptionKind::CsvCoordinateColumns).unwrap();
    assert_eq!((ta.chosen.id.as_str(), ta.confirmed_by_user), ("not_sure", true));

    let back = relocate_csv(&t, &a.chosen).unwrap();
    assert_eq!(back.profile.kind, LayerKind::Points);
    assert_eq!(back.profile.count, 4);
    assert!(point_line(&back).unwrap().confirmed_by_user);
}

/// A point column is only looked for when no coordinate pair is found; a table without either
/// still opens as a table, with its notice.
#[test]
fn csv_without_a_location_stays_a_table() {
    let l = import_text("plain.csv", "name,notes,count\nA,\"(1, 2)\",3\nB,\"(4, 5)\",6\n");
    assert_eq!(l.profile.kind, LayerKind::Table);
    assert!(point_line(&l).is_none(), "{:?}", l.profile.assumptions);
    assert!(l.profile.exclusions.is_empty());
    assert!(!l.profile.notices.is_empty(), "the table's reason is shown");
}

/// NASA's meteorites in miniature: a find on Mars (longitude 354°) and two rows at 0, 0 (their
/// "unknown") must not stop the rest opening as points, and each comes off with a reason.
#[test]
fn csv_mars_and_zero_zero_rows_are_excluded_not_fatal() {
    let dir = std::env::temp_dir().join(format!("lm-jobs-mars-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("meteorites.csv");
    let mut text = String::from("name,reclat,reclong\nMeridiani Planum,-1.946170,354.473330\nU1,0,0\nU2,0.000000,0.000000\n");
    for i in 0..40 {
        text.push_str(&format!("m{i},{},{}\n", 10.0 + f64::from(i) * 0.5, 20.0 + f64::from(i) * 0.5));
    }
    std::fs::write(&f, text).unwrap();
    let l = import_path(&f, &Ctx::detached(Ticket::default())).unwrap().remove(0);
    assert_eq!(l.profile.kind, LayerKind::Points);
    let LayerData::Vector(ds) = &l.data else { panic!("vector") };
    assert_eq!(ds.features.iter().filter(|f| f.geometry.is_some()).count(), 40);
    let reasons: Vec<&str> = l.profile.exclusions.iter().map(|e| e.reason.as_str()).collect();
    assert_eq!(reasons.len(), 3, "{reasons:?}");
    assert!(reasons[0].contains("outside longitude"), "{reasons:?}");
    assert!(reasons[1].contains("0, 0") && reasons[2].contains("0, 0"), "{reasons:?}");
}

/// A single point at 0, 0 may be real (a buoy, a test site): it stays.
#[test]
fn csv_one_zero_zero_row_stays() {
    let dir = std::env::temp_dir().join(format!("lm-jobs-zero-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("buoys.csv");
    std::fs::write(&f, "name,lat,lon\nSoul,0,0\nA,10,20\nB,11,21\n").unwrap();
    let l = import_path(&f, &Ctx::detached(Ticket::default())).unwrap().remove(0);
    let LayerData::Vector(ds) = &l.data else { panic!("vector") };
    assert_eq!(ds.features.iter().filter(|f| f.geometry.is_some()).count(), 3);
}

/// LM_FILES=<paths, one per line> (or LM_CSV=<one path>): import each as the desktop does and
/// print one summary line per layer (`LMCHECK` prefix), for sweeping real downloads.
#[test]
#[ignore]
fn import_a_real_csv() {
    let list = std::env::var("LM_FILES").or_else(|_| std::env::var("LM_CSV")).unwrap_or_default();
    for path in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let t = std::time::Instant::now();
        match import_path(std::path::Path::new(path), &Ctx::detached(Ticket::default())) {
            Ok(layers) => {
                for l in layers {
                    let p = &l.profile;
                    let located = match &l.data {
                        LayerData::Vector(ds) => ds.features.iter().filter(|f| f.geometry.is_some()).count().to_string(),
                        _ => "-".to_string(),
                    };
                    println!(
                        "LMCHECK {path}\t{}\tkind={:?}\tcount={}\tlocated={located}\tcrs={:?}/{:?}\textent={:?}\texcl={}\tstatus={:?}\t{:.1}s",
                        l.name,
                        p.kind,
                        p.count,
                        p.crs.value,
                        p.crs.confidence,
                        p.extent_wgs84.map(|e| (e.min_x as i64, e.min_y as i64, e.max_x as i64, e.max_y as i64)),
                        p.exclusions.len(),
                        l.status,
                        t.elapsed().as_secs_f64()
                    );
                    for a in &p.assumptions {
                        println!("LMCHECK   assumption {:?}: {}", a.kind, a.line);
                    }
                    for n in &p.notices {
                        println!("LMCHECK   notice: {n}");
                    }
                    if let Some(e) = p.exclusions.first() {
                        println!("LMCHECK   first exclusion: row {} {}", e.row, e.reason);
                    }
                }
            }
            Err(e) => println!("LMCHECK {path}\tERROR {e:?}\t{:.1}s", t.elapsed().as_secs_f64()),
        }
    }
}

// 2fc2b2b. Move the ragged row and vary its surplus. Every cell stays on its own row.
#[test]
fn history_widest_csv_row_sets_the_schema() {
    for width in 1..=8 {
        let extra = (1..=width).map(|i| format!(",value{i}")).collect::<String>();
        for pos in 0..3 {
            let mut csv = "name,lon,lat\n".to_owned();
            for r in 0..3 {
                csv.push_str(&format!("site{r},120,30{}\n", if r == pos { &extra } else { "" }));
            }
            let l = import_text("surplus.csv", &csv);
            for i in 1..=width {
                let cells = column(&l, &format!("column {}", 3 + i));
                assert_eq!(cells.len(), 3);
                for (r, v) in cells.iter().enumerate() {
                    use rustgis_engine::data::Value;
                    assert_eq!(*v, if r == pos { Value::Text(format!("value{i}")) } else { Value::Null });
                }
            }
        }
    }
}

#[test]
fn history_intrinsic_ids_fill_missing_properties_only() {
    use rustgis_engine::data::Value;
    for n in 1..=12 {
        let features: Vec<_> = (0..n).map(|i| serde_json::json!({
            "type":"Feature", "id": format!("feature{i}"), "geometry":{"type":"Point","coordinates":[1,2]},
            "properties": match i%3 {0 => serde_json::Value::Null,1 => serde_json::json!({"n":i}), _ => serde_json::json!({"id":"local"})}
        })).collect();
        let json = serde_json::json!({"type":"FeatureCollection","features":features});
        let l = import_text("identity.geojson", &json.to_string());
        let expected: Vec<_> = (0..n).map(|i| Value::Text(if i % 3 == 2 { "local".into() } else { format!("feature{i}") })).collect();
        assert_eq!(column(&l, "id"), expected);
    }
}

#[test]
fn history_located_count_excludes_unplaced_rows() {
    for n in 1..=12 {
        let csv = format!("name,lon,lat\n{}{}", "A,120,30\n".repeat(20), "B,120,\n".repeat(n));
        let l = import_text("unplaced.csv", &csv);
        assert_eq!(l.profile.kind, LayerKind::Points);
        assert_eq!((l.profile.count, l.profile.exclusions.len()), (20, n));
        assert_eq!(column(&l, "name").len(), 20 + n);
    }
}

// 895bcce. Only repeated origins are placeholders. Zero in just one axis is valid.
#[test]
fn history_repeated_origin_exclusions_preserve_rows() {
    for n in 0..=12 {
        let csv = format!("name,lon,lat\nA,0,12\n{}B,1,0\n", "O,0,0\n".repeat(n));
        let l = import_text("origins.csv", &csv);
        let rows: Vec<_> = l.profile.exclusions.iter().map(|e| e.row).collect();
        assert_eq!(rows, if n < 2 { vec![] } else { (2..=n as u64 + 1).collect() });
        assert_eq!(l.profile.count + rows.len() as u64, n as u64 + 2);
        assert_eq!(column(&l, "name").len(), n + 2);
    }
}
// 7245e36. Clear a user-entered unit after arbitrary edits of an unlabelled band.
#[test]
fn history_clearing_a_unit_forgets_the_previous_choice() {
    use lm_core::model::Choice;
    let layer = open("R6/scaled.tif").unwrap().remove(0);
    let LayerData::Raster(r) = &layer.data else { panic!() };
    let mut profile = layer.profile.clone();
    profile.assumptions.clear();
    profile.assumptions.push(lm_profile::raster_unit(None, 1).1.unwrap());
    for name in ["m", "kg", "km²", "°C", "mm/year"] {
        profile.assumptions[0].chosen = Choice::new(format!("unit:{name}"), name);
        raster::apply_raster_choices(r, &mut profile, &[]).unwrap();
        assert_eq!(profile.bands[0].unit.value.as_deref(), Some(name));
        profile.assumptions[0].chosen = Choice::new("unknown", "Unknown");
        raster::apply_raster_choices(r, &mut profile, &[]).unwrap();
        assert_eq!(profile.bands[0].unit.value, None);
    }
}

// dfebcdf. Within geographic bounds GeoJSON's CRS is known from the format.
#[test]
fn history_geojson_locations_need_no_gps_guess() {
    for x in (-170..=170).step_by(34) {
        for y in [-70, 0, 70] {
            let point = serde_json::json!({"type":"Point","coordinates":[x,y]});
            let l = import_text("position.geojson", &point.to_string());
            assert_eq!(l.profile.crs.value, lm_core::model::Crs::Wgs84);
            assert!(!has(&l, AssumptionKind::NoCrsLonLat));
        }
    }
}

// 9e237e7. Vary the distance between the sniffed prefix and the first GBK byte.
#[test]
fn history_ascii_prefix_does_not_hide_late_gbk() {
    let dir = std::env::temp_dir().join(format!("lm-late-gbk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("tail.csv");
    for extra in [0, 1, 17, 4096, 65536] {
        let csv = format!("name,lon,lat\n{},120,31\n人民广场,121,31\n", "a".repeat(65536 + extra));
        let bytes = encoding_rs::GBK.encode(&csv).0;
        std::fs::write(&p, &bytes).unwrap();
        let l = import_path(&p, &Ctx::detached(Ticket::default())).unwrap().remove(0);
        assert_eq!(column(&l, "name")[1], rustgis_engine::data::Value::Text("人民广场".into()));
        assert_eq!(std::fs::read(&p).unwrap(), bytes.as_ref());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

// 88620f7. Corrupt each shape in turn, using the .shx offsets. No DBF record may move.
#[test]
fn history_bad_shape_is_reported_at_its_own_row() {
    let dir = std::env::temp_dir().join(format!("lm-shapes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for ext in ["shx", "dbf", "cpg"] {
        std::fs::copy(fixtures().join(format!("V3/sites.{ext}")), dir.join(format!("sites.{ext}"))).unwrap();
    }
    let clean = open("V3/sites.shp").unwrap().remove(0);
    let LayerData::Vector(good) = clean.data else { panic!() };
    let index = std::fs::read(dir.join("sites.shx")).unwrap();
    let bytes = std::fs::read(fixtures().join("V3/sites.shp")).unwrap();
    let p = dir.join("sites.shp");
    for i in 0..good.features.len() {
        let offset = 100 + 8 * i;
        let start = 2 * u32::from_be_bytes(index[offset..offset + 4].try_into().unwrap()) as usize + 8;
        let mut corrupted = bytes.clone();
        corrupted[start..start + 4].copy_from_slice(&99i32.to_le_bytes());
        std::fs::write(&p, &corrupted).unwrap();
        let layer = import_path(&p, &Ctx::detached(Ticket::default())).unwrap().remove(0);
        let LayerData::Vector(bad) = layer.data else { panic!() };
        assert!(layer.profile.exclusions.iter().any(|e| e.row == i as u64 + 1 && e.reason.contains("couldn't be read")), "row {}", i + 1);
        assert_eq!(bad.features.len(), good.features.len());
        for (j, (a, b)) in good.features.iter().zip(&bad.features).enumerate() {
            assert_eq!(a.attrs, b.attrs);
            if i == j {
                assert!(b.geometry.is_none());
            } else {
                assert_eq!(a.geometry, b.geometry);
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

// PR 80 (055f8f5). A single sample has the same layout in either planar configuration.
// The text before the projection in the citation has no geographic meaning.
#[test]
fn history_single_band_layout_and_citation_preserve_the_map() {
    for name in ["raster_uint32_229kb.tif", "raster_float32_315kb.tif", "raster_uint32_774kb.tif"] {
        let original = std::fs::read(fixtures().join("S1").join(name)).unwrap();
        let path = PathBuf::from("history").join(name);
        let mut reference = None;
        for layout in [1, 2] {
            for prefix in ["ESRI PE String = ", "Projection: ", ""] {
                let mut bytes = original.clone();
                // The S1 files are little-endian classic TIFFs. Change only the inline SHORT
                // value of PlanarConfiguration (284) and the fixed-width citation prefix.
                let tag = [28, 1, 3, 0, 1, 0, 0, 0, 2, 0, 0, 0];
                let pos = bytes.windows(tag.len()).position(|w| w == tag).unwrap();
                bytes[pos + 8] = layout;
                let label = b"ESRI PE String = ";
                let start = bytes.windows(label.len()).position(|w| w == label).unwrap();
                bytes[start..start + label.len()].fill(b' ');
                bytes[start..start + prefix.len()].copy_from_slice(prefix.as_bytes());
                crate::vfs::put(&path, bytes);
                let result = import_path(&path, &Ctx::detached(Ticket::default()));
                crate::vfs::remove(&path);
                let mut layers = result.unwrap();
                assert_eq!(layers.len(), 1);
                let layer = layers.remove(0);
                let e = layer.profile.extent_wgs84.unwrap();
                assert!(e.min_x < -73.58 && e.max_x > -74.35 && e.min_y < 41.00 && e.max_y > 40.42);
                assert_eq!(layer.profile.bands.len(), 1);
                let band = &layer.profile.bands[0];
                let observed = (e, band.min, band.max, band.nodata.value, layer.profile.count);
                assert_eq!(observed, *reference.get_or_insert(observed), "{name}, {layout}, {prefix}");
            }
        }
    }
}
