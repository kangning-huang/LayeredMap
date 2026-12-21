//! Run with `cargo bench -p lm-profile --bench desktop_paths`. No time thresholds.
use lm_core::filter::{Cell, Test};
use lm_core::places::PlaceIndex;
use lm_profile::{RawTable, profile_fields};
use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
use std::hint::black_box;
use web_time::Instant;

fn measure<T>(label: &str, mut run: impl FnMut() -> T) {
    black_box(run());
    let mut samples = [0.0; 11];
    for ms in &mut samples {
        let start = Instant::now();
        black_box(run());
        *ms = start.elapsed().as_secs_f64() * 1000.0;
    }
    samples.sort_by(f64::total_cmp);
    println!("{label}: {:.3} ms (min {:.3}, max {:.3})", samples[5], samples[0], samples[10]);
}

fn main() -> Result<(), String> {
    let tsv = include_str!("../../../assets/geonames/cities.tsv");
    let index = PlaceIndex::parse(tsv)?;
    println!("{} places", index.len());
    measure("parse index + drop", || PlaceIndex::parse(black_box(tsv)));
    // The same keystrokes and result limit as lm-core's search_is_fast.
    let queries = ["s", "sh", "sha", "shan", "shang", "shangh", "shangha", "shanghai", "lisb", "成都", "sao pa", "barcelnoa"];
    measure("120 searches", || {
        for q in queries.iter().cycle().take(120) {
            black_box(index.search(black_box(q), 8));
        }
    });
    let filter = Test::Is("us".into());
    measure("country filter x 10", || {
        for _ in 0..10 {
            black_box(index.places().iter().filter(|p| filter.matches(Cell::Text(&p.country_code))).count());
        }
    });

    let fields = [
        ("id", FieldType::Integer),
        ("lon", FieldType::Double),
        ("lat", FieldType::Double),
        ("population", FieldType::Integer),
        ("name", FieldType::Text),
        ("country", FieldType::Text),
    ];
    let headers = fields.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>();
    let mut data = Dataset::new("cities", GeometryType::None, fields.map(|(n, t)| Field::new(n, t)).to_vec());
    let mut rows = Vec::new();
    for p in index.places() {
        rows.push(vec![
            p.id.to_string(),
            p.lon.to_string(),
            p.lat.to_string(),
            p.population.to_string(),
            p.name.clone(),
            p.country.clone(),
        ]);
        data.push_next(
            None,
            vec![
                Value::Int(p.id as i64),
                Value::Float(p.lon),
                Value::Float(p.lat),
                Value::Int(p.population as i64),
                Value::Text(p.name.clone()),
                Value::Text(p.country.clone()),
            ],
        );
    }
    let table = RawTable { headers: &headers, rows: &rows, delimiter: Some('\t') };
    measure("profile typed", || profile_fields(black_box(&data), None, &[]));
    measure("profile with raw rows", || profile_fields(black_box(&data), Some(table), &[]));
    Ok(())
}
