//! Regression properties for the import reviews. Vary the evidence independently of the data.
use lm_core::model::{AssumptionKind, CellMeaning, Confidence, Crs, FieldRole, Known, MeasureKind, Treatment};
use lm_profile::{
    BandSample, CsvLocation, RawTable, TextEncoding, china_offset, csv_locate, parse_number, profile_band, profile_raw_table,
    raster_cell_meaning, raster_nodata, shapefile_encoding,
};

// 384ec8b. A single ambiguous group gives no evidence. A second group fixes the scale.
#[test]
fn history_comma_magnitude_requires_evidence() {
    for sign in ["", "-"] {
        for lead in 1..=999 {
            let group = (lead * 73) % 1000;
            let ambiguous = format!("{sign}{lead},{group:03}");
            assert_eq!(parse_number(&ambiguous), None, "{ambiguous}");
            let n = format!("{sign}{lead}{group:03}001").parse::<f64>().unwrap();
            assert_eq!(parse_number(&format!("{ambiguous},001")), Some(n));
        }
    }
}

#[test]
fn history_nodata_is_compared_at_storage_precision() {
    for i in 1..=128 {
        let declared = -f64::from(i) - 0.1;
        let v = i as f32;
        let mut values = [declared as f32, v, f32::NAN, v + 1.0];
        for _ in 0..values.len() {
            values.rotate_left(1);
            let sample = BandSample {
                index: 1,
                name: "",
                file_name: "dem.tif",
                width: 2,
                height: 2,
                values: &values,
                declared_nodata: Some(declared),
                scale: None,
                offset: None,
                unit: Some("m"),
                integer_type: false,
            };
            let (b, _) = profile_band(&sample);
            assert_eq!((b.min, b.max), (Some(f64::from(i)), Some(f64::from(i + 1))));
        }
    }
}

#[test]
fn history_declared_nan_precludes_edge_guessing() {
    for width in 3..=32 {
        for spike in [-9999.0, f32::MIN] {
            let mut grid = vec![spike; width * 3];
            grid[width + 1] = 1.0;
            let (nd, guess) = raster_nodata(&grid, width, 3, Some(f64::NAN), 1);
            assert_eq!((nd.confidence, nd.value, guess), (Confidence::Certain, None, None));
        }
    }
}

#[test]
fn history_western_names_do_not_silently_become_gbk() {
    for name in ["São Paulo", "Montréal", "Zürich", "Ñuñoa"] {
        let bytes = encoding_rs::WINDOWS_1252.encode(name).0;
        for pos in 0..=10 {
            let mut samples = vec![&b"site"[..]; 10];
            samples.insert(pos, &bytes);
            let (enc, line) = shapefile_encoding(&samples, None);
            assert_eq!(enc.value, TextEncoding::Windows1252, "{name}");
            assert_eq!(enc.value.decode(&bytes), name);
            assert_eq!(line.unwrap().treatment, Treatment::Visible);
        }
    }
}

#[test]
fn history_rare_gbk_needs_confirmation() {
    for n in 1..=16 {
        let text = "鑫淼焱".repeat(n);
        let bytes = encoding_rs::GBK.encode(&text).0;
        let (enc, line) = shapefile_encoding(&[&bytes], None);
        assert_eq!((enc.value, enc.confidence), (TextEncoding::Gbk, Confidence::Possible));
        assert_eq!(line.unwrap().treatment, Treatment::Visible);
    }
}

#[test]
fn history_embedded_map_names_are_not_offset_evidence() {
    let crs = Known::likely(Crs::Wgs84, "lon/lat");
    for token in ["baidu", "gcj", "amap", "gaode"] {
        for c in 'a'..='z' {
            let file = format!("{c}{token}{c}.csv");
            let a = china_offset(&[(121.47, 31.23)], &crs, &file, &[]).unwrap();
            assert_eq!(a.kind, AssumptionKind::ChinaOffsetPossible, "{file}");
        }
    }
}

#[test]
fn history_embedded_count_does_not_make_a_raster_additive() {
    let cells: Vec<_> = (0..100).map(f64::from).collect();
    for token in ["count", "pop"] {
        for suffix in 'a'..='z' {
            let name = format!("{token}{suffix}.tif");
            assert_eq!(raster_cell_meaning("", &name, &cells, 1).0.value == CellMeaning::Total, suffix == 's', "{name}");
        }
    }
}

// 2fc2b2b. "country" is not a count. Use sparse, unique values to avoid category and ID rules.
#[test]
fn history_count_requires_a_word_in_the_field_name() {
    let rows: Vec<_> = (0..25).map(|i| vec![(i * 100).to_string()]).collect();
    for suffix in 'a'..='z' {
        let headers = [format!("count{suffix}ry")];
        let raw = RawTable { headers: &headers, rows: &rows, delimiter: None };
        let (f, _) = profile_raw_table(raw, &[]);
        assert_eq!(f[0].role.value, FieldRole::Measure(MeasureKind::Unknown), "{headers:?}");
    }
}

// 895bcce. Header order and unrelated fields must not change where a pair lands.
#[test]
fn history_survey_coordinates_follow_their_headers() {
    for (x, y) in [("reclong", "reclat"), ("INTPTLON", "INTPTLAT"), ("decimalLongitude", "decimalLatitude"), ("MapX", "MapY")] {
        for xi in 0..4 {
            for yi in (0..4).filter(|i| *i != xi) {
                let mut headers = ["name", "country", "code", "site"];
                headers[xi] = x;
                headers[yi] = y;
                let mut row = ["site"; 4];
                row[xi] = "121.5";
                row[yi] = "31.2";
                let rows = vec![row.map(str::to_owned).to_vec(); 20];
                let location = csv_locate(&headers.map(str::to_owned), &rows, "places.csv");
                let CsvLocation::Located { pair, .. } = location else { panic!("{headers:?} -> {location:?}") };
                assert_eq!((pair.x_index, pair.y_index, pair.rows_in_range), (xi, yi, 20));
            }
        }
    }
}

// 91f1f12. The unnumbered fix wins at 98% completeness. A strictly larger gap reverses that.
#[test]
fn history_plain_fix_preference_has_a_boundary() {
    let headers = ["location-long", "location-lat", "argos:lon1", "argos:lat1"].map(str::to_owned);
    for n in [50, 100, 150, 200] {
        for missing in 0..=n / 50 + 1 {
            let mut rows = vec![["120", "31", "121", "32"].map(str::to_owned).to_vec(); n];
            for row in &mut rows[..missing] {
                row[0].clear();
                row[1].clear();
            }
            let CsvLocation::Ambiguous { candidates, recommended, .. } = csv_locate(&headers, &rows, "fix.csv") else { panic!() };
            assert_eq!(candidates[recommended].x_index, if 50 * missing <= n { 0 } else { 2 }, "{n} {missing}");
        }
    }
}
