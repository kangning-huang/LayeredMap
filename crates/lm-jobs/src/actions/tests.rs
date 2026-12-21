use std::path::{Path, PathBuf};

use lm_core::document::{DocLayer, Style};
use lm_core::model::LayerId;
use lm_core::recipe::Answer;

use super::*;
use crate::import::{Ctx, import_path};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn input(rel: &str, id: u64) -> PlanInput {
    let path = fixtures().join(rel);
    let mut layers = import_path(&path, &Ctx::detached(Default::default())).unwrap_or_default();
    assert!(!layers.is_empty(), "{rel} did not open");
    let l = layers.remove(0);
    let style = Style::for_profile(&l.profile, [0, 0, 0, 255]);
    PlanInput { layer: DocLayer::new(LayerId(id), l.name.clone(), l.profile.clone(), style), data: l.data, rows: None, path: Some(path) }
}

fn plan(action: &str, inputs: Vec<PlanInput>, params: &[(&str, &str)]) -> Plan {
    Plan {
        action: action.into(),
        inputs,
        params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        method: "test method".into(),
        computed_at: 1_797_206_400,
        software: "NimbleMap 0.4.0".into(),
    }
}

fn csv(rel: &str) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(fixtures().join(rel)).unwrap_or_default();
    text.lines().skip(1).map(|l| l.split(',').map(str::to_string).collect()).collect()
}

fn new_layer(r: &ActionResult) -> &ImportedLayer {
    match &r.output {
        ActionOutput::NewLayer { layer, .. } => layer,
        _ => panic!("expected a new layer"),
    }
}

fn int_column(ds: &Dataset, key: &str, value: &str) -> Vec<(String, i64)> {
    let (k, v) = (ds.field_index(key).unwrap_or(0), ds.field_index(value).unwrap_or(0));
    ds.features.iter().map(|f| (f.attrs[k].to_string(), f.attrs[v].as_f64().unwrap_or(-1.0) as i64)).collect()
}

/// N1: the counts match GeoPandas exactly, the overlap is reported, and the recipe says so.
#[test]
fn n1_counts_match_the_reference_and_explain_the_overlap() {
    let r = run(&plan("count_in", vec![input("N1/points.geojson", 1), input("N1/areas.geojson", 2)], &[]), &Control::none()).unwrap();
    let LayerData::Vector(ds) = &new_layer(&r).data else { panic!("vector") };
    let got = int_column(ds, "area_id", "points");
    let want: Vec<(String, i64)> =
        csv("N1/expected_count_in_areas.csv").into_iter().map(|r| (r[0].clone(), r[1].parse().unwrap_or(-1))).collect();
    assert_eq!(got, want);
    assert!(r.card.notices.iter().any(|n| n.contains("more than one")), "{:?}", r.card.notices);
    assert!(r.recipe.text().contains("Decision: overlapping areas each count their points"), "{}", r.recipe.text());
    assert_eq!(r.card.title, "Points in each area");
    let ActionOutput::NewLayer { color_by, .. } = &r.output else { panic!() };
    assert_eq!(color_by.as_deref(), Some("points"));
    match &r.card.answer {
        Answer::Ranking { rows, .. } => {
            assert_eq!(rows.len(), 4);
            assert_eq!(rows[0].value, Some(10.0));
            assert_eq!(rows[3].value, Some(0.0));
        }
        other => panic!("{other:?}"),
    }
}

/// T1 schools in V1 districts: all 17 rows as GeoPandas counts them.
#[test]
fn t1_schools_in_v1_districts() {
    let r = run(&plan("count_in", vec![input("T1/schools.csv", 1), input("V1/districts.geojson", 2)], &[]), &Control::none()).unwrap();
    let LayerData::Vector(ds) = &new_layer(&r).data else { panic!("vector") };
    let want = csv("T1/expected_count_in_areas.csv");
    assert_eq!(ds.features.len(), want.len());
    let id_field = ds.fields.iter().position(|f| {
        ds.features.iter().zip(&want).all(|(ft, w)| {
            ft.attrs.get(ds.fields.iter().position(|g| g.name == f.name).unwrap_or(0)).is_some_and(|v| v.to_string() == w[0])
        })
    });
    let k_id = id_field.expect("an id field matching the reference");
    let k = ds.field_index("schools").expect("count field");
    for (f, w) in ds.features.iter().zip(&want) {
        assert_eq!(f.attrs[k_id].to_string(), w[0]);
        assert_eq!(f.attrs[k].as_f64(), w[1].parse::<f64>().ok(), "{}", w[0]);
    }
    // The excluded schools (no usable location) are in the recipe.
    assert!(r.recipe.excluded.iter().any(|e| e.contains("no usable location")), "{:?}", r.recipe.excluded);
}

/// A point on a shared boundary lists both areas.
#[test]
fn which_area_lists_both_sides_of_a_boundary() {
    let mut pts = input("N1/points.geojson", 1);
    let LayerData::Vector(ds) = &pts.data else { panic!() };
    let k = ds.field_index("point_id").unwrap_or(0);
    let row = ds.features.iter().position(|f| f.attrs[k].to_string() == "P04").expect("P04");
    pts.rows = Some(vec![row]);
    let r = run(&plan("which_container", vec![pts, input("N1/areas.geojson", 2)], &[]), &Control::none()).unwrap();
    match &r.card.answer {
        Answer::List { heading, items } => {
            assert_eq!(heading, "In 2 areas");
            assert_eq!(items.len(), 2);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(r.highlight.as_ref().map(|h| h.1.len()), Some(2));
}

/// A 1 km buffer of one point is a geodesic circle: π km² within 0.1%.
#[test]
fn a_point_buffer_has_the_area_of_its_circle() {
    let mut pts = input("N1/points.geojson", 1);
    pts.rows = Some(vec![0]);
    let r = run(&plan("buffer", vec![pts], &[("distance", "1 km")]), &Control::none()).unwrap();
    let Answer::Number { value, unit, .. } = &r.card.answer else { panic!() };
    assert_eq!(unit, "km²");
    assert!((value / std::f64::consts::PI - 1.0).abs() < 1e-3, "{value}");
    assert!(r.card.title.starts_with("Within 1 km of "), "{}", r.card.title);
    assert!(r.recipe.text().contains("straight-line"));
}

/// R6: the values added to each point are rasterio's, and a blank stays blank.
#[test]
fn r6_values_added_to_points_match_rasterio() {
    let r = run(&plan("add_raster_values", vec![input("R6/scaled.tif", 1), input("R6/points.csv", 2)], &[]), &Control::none()).unwrap();
    let ActionOutput::NewFields { data, fields, .. } = &r.output else { panic!("new fields") };
    let k = data.field_index(&fields[0]).expect("field");
    let id = data.field_index("point_id").expect("point_id");
    for w in csv("R6/expected_raster_sample.csv") {
        let f = data.features.iter().find(|f| f.attrs[id].to_string() == w[0]).expect("point");
        match w[4].parse::<f64>() {
            Ok(v) => assert!((f.attrs[k].as_f64().unwrap_or(f64::NAN) - v).abs() < 1e-9, "{}", w[0]),
            Err(_) => assert!(f.attrs[k].as_f64().is_none(), "{} should be blank", w[0]),
        }
    }
}

#[test]
fn areas_are_measured_on_the_ellipsoid_and_ranked() {
    let mut areas = input("N1/areas.geojson", 2);
    areas.rows = Some(vec![0]);
    let r = run(&plan("measure_area", vec![areas], &[]), &Control::none()).unwrap();
    let Answer::Number { value, unit, detail } = &r.card.answer else { panic!() };
    assert_eq!(unit, "km²");
    assert!(*value > 1.0 && detail.starts_with("perimeter"), "{value} {detail}");

    let r = run(&plan("rank_by_value", vec![input("V1/districts.geojson", 3)], &[("field", "population")]), &Control::none()).unwrap();
    let Answer::Ranking { rows, .. } = &r.card.answer else { panic!() };
    assert_eq!(rows.len(), 17);
    assert!(rows.windows(2).all(|w| w[0].value >= w[1].value));
}

/// "Total area of the districts inside one district": the count, the geodesic total of the whole
/// shapes (neighbours touching the boundary count whole) and each numeric field's total.
#[test]
fn summarize_data_here_totals_area_and_numeric_fields() {
    let mut one = input("V1/districts.geojson", 1);
    one.rows = Some(vec![0]);
    let own = run(&plan("measure_area", vec![one.clone()], &[]), &Control::none()).unwrap();
    let Answer::Number { value: own_km2, .. } = own.card.answer else { panic!() };
    let r = run(&plan("summarize_data_here", vec![one.clone(), input("V1/districts.geojson", 2)], &[]), &Control::none()).unwrap();
    let Answer::Number { value, unit, detail } = &r.card.answer else { panic!("{:?}", r.card.answer) };
    assert_eq!(unit, "km²");
    assert!(*value > own_km2, "{value} vs {own_km2}");
    assert!(detail.starts_with("Total area of "), "{detail}");
    assert!(detail.contains("population: total "), "{detail}");
    assert!(r.card.summary.contains("km²"), "{}", r.card.summary);
    let (_, rows) = r.highlight.as_ref().unwrap();
    assert!(rows.contains(&0) && rows.len() > 1, "{rows:?}");

    // Points have no area: the headline is how many there are.
    let r = run(&plan("summarize_data_here", vec![one, input("T1/schools.csv", 3)], &[]), &Control::none()).unwrap();
    let Answer::Number { value, unit, .. } = &r.card.answer else { panic!() };
    assert_eq!(*value, r.highlight.as_ref().unwrap().1.len() as f64);
    assert_eq!(unit, "schools");
}

/// "The hottest heatwave day in Shanghai": the example heatwave file (92 days) at a Shanghai
/// district (area average) and a Shanghai school (the cell under it), ranked hottest first.
#[test]
fn summarize_over_time_ranks_every_day_at_one_place() {
    let heat = input("../assets/examples/heatwaves summer 2023.nc", 1);
    let steps = heat.layer.profile.grid.as_ref().unwrap().steps();
    assert_eq!(steps, 92);
    let mut district = input("V1/districts.geojson", 2);
    district.rows = Some(vec![0]);
    let r = run(&plan("summarize_over_time", vec![heat.clone(), district], &[]), &Control::none()).unwrap();
    let Answer::Ranking { rows, unit } = &r.card.answer else { panic!("{:?}", r.card.answer) };
    assert_eq!(rows.len(), 92);
    assert!(unit.contains("°C"), "{unit}");
    let vals: Vec<f64> = rows.iter().filter_map(|r| r.value).collect();
    assert!(vals.windows(2).all(|w| w[0] >= w[1]), "hottest first");
    assert!(rows.iter().skip(vals.len()).all(|r| r.value.is_none()), "blank days last");
    assert!(r.card.summary.starts_with("Highest "), "{}", r.card.summary);
    assert!(r.card.title.contains("averaged over"), "{}", r.card.title);

    let mut school = input("T1/schools.csv", 3);
    school.rows = Some(vec![0]);
    let r = run(&plan("summarize_over_time", vec![heat, school], &[("order", "lowest")]), &Control::none()).unwrap();
    let Answer::Ranking { rows, .. } = &r.card.answer else { panic!() };
    assert_eq!(rows.len(), 92);
    let vals: Vec<f64> = rows.iter().filter_map(|r| r.value).collect();
    assert!(vals.windows(2).all(|w| w[0] <= w[1]), "lowest first");
    assert!(r.card.title.contains(" at "), "{}", r.card.title);
    eprintln!("district/school: {}", r.card.summary);
}

#[test]
fn summarize_over_time_needs_a_time_slider() {
    let mut district = input("V1/districts.geojson", 2);
    district.rows = Some(vec![0]);
    let r = run(&plan("summarize_over_time", vec![input("V1/districts.geojson", 1), district], &[]), &Control::none());
    assert!(r.is_err());
}

#[test]
fn totals_skip_identifiers_and_coordinates() {
    for n in ["id", "FID", "objectid", "area_code", "lat", "Longitude", "year", "osm_id"] {
        assert!(totals_skip(n), "{n}");
    }
    for n in ["area_km2", "population", "beds", "idle_hours"] {
        assert!(!totals_skip(n), "{n}");
    }
}

#[test]
fn a_cancelled_run_returns_nothing() {
    let ctl = Control::none();
    ctl.cancel();
    let r = run(&plan("count_in", vec![input("N1/points.geojson", 1), input("N1/areas.geojson", 2)], &[]), &ctl);
    assert!(matches!(r, Err(ActionError::Cancelled)));
}

#[test]
fn wrong_inputs_say_what_would_work() {
    let r = run(&plan("measure_area", vec![input("N1/points.geojson", 1)], &[]), &Control::none());
    assert!(matches!(r, Err(ActionError::Input(m)) if m.contains("area")));
    let r = run(&plan("buffer", vec![input("N1/points.geojson", 1)], &[("distance", "far")]), &Control::none());
    assert!(matches!(r, Err(ActionError::Input(m)) if m.contains("distance")));
}

#[test]
fn words() {
    assert_eq!(singular("districts"), "district");
    assert_eq!(singular("cities"), "city");
    assert_eq!(singular("Area 1"), "Area 1");
    assert_eq!(plural("school"), "schools");
    assert_eq!(plural("schools"), "schools");
    assert_eq!(plural("city"), "cities");
    assert_eq!(parse_distance("500 m").map(|d| d.0), Some(500.0));
    assert_eq!(parse_distance("1.5km").map(|d| d.1), Some("1.5 km".to_string()));
    assert_eq!(parse_distance("-1 km"), None);
    assert_eq!(number(1234567.0), "1,234,567");
    assert_eq!(number(1.23456), "1.23");
    assert_eq!(number(0.123456), "0.123");
    assert_eq!(number(21.26), "21.3");
}

/// Count with a statistic: T1 schools' students in V1 districts, against GeoPandas
/// (`reference/stats_in_areas.py`).
#[test]
fn t1_students_per_district_match_geopandas_for_every_statistic() {
    let want = csv("T1/expected_stats_in_areas.csv");
    for (k, stat) in [(2, "sum"), (3, "mean"), (4, "median"), (5, "min"), (6, "max")] {
        let r = run(
            &plan("count_in", vec![input("T1/schools.csv", 1), input("V1/districts.geojson", 2)], &[("stat", stat), ("field", "students")]),
            &Control::none(),
        )
        .unwrap();
        let LayerData::Vector(ds) = &new_layer(&r).data else { panic!("vector") };
        let id = ds.field_index("district_id").expect("district_id");
        let label = POINT_STATS.iter().find(|(s, _)| *s == stat).map(|(_, l)| l.to_lowercase()).unwrap();
        let f = ds.field_index(&format!("{label} students")).unwrap_or_else(|| panic!("{label} students"));
        for w in &want {
            let row = ds.features.iter().find(|ft| ft.attrs[id].to_string() == w[0]).expect("district");
            let got = row.attrs[f].as_f64();
            match w[k].parse::<f64>() {
                Ok(v) => assert!((got.unwrap_or(f64::NAN) - v).abs() < 1e-6 * v.abs().max(1.0), "{stat} {}: {got:?} vs {v}", w[0]),
                Err(_) => assert!(got.is_none(), "{stat} {} should be blank", w[0]),
            }
        }
        let ActionOutput::NewLayer { color_by, .. } = &r.output else { panic!() };
        assert_eq!(color_by.as_deref(), Some(format!("{label} students").as_str()));
        assert!(r.card.title.contains("students"), "{}", r.card.title);
    }
    // A statistic without a value asks for one.
    let e =
        run(&plan("count_in", vec![input("T1/schools.csv", 1), input("V1/districts.geojson", 2)], &[("stat", "sum")]), &Control::none());
    assert!(matches!(e, Err(ActionError::Input(_))));
}

/// Names that aren't nouns ("GUB_Global_2018") use the kind's noun; snake_case reads as words.
#[test]
fn layer_names_read_as_words_or_fall_back_to_the_kind() {
    let mut pts = input("N1/points.geojson", 1);
    pts.layer.display_name = "populated_places".into();
    let mut areas = input("N1/areas.geojson", 2);
    areas.layer.display_name = "GUB_Global_2018".into();
    let r = run(&plan("count_in", vec![pts, areas], &[]), &Control::none()).unwrap();
    assert_eq!(r.card.title, "Populated places in each area of GUB_Global_2018");
    assert!(r.card.summary.starts_with("4 areas · "), "{}", r.card.summary);

    // A year at the end of a spaced name is the edition, not part of the noun.
    let mut pts = input("N1/points.geojson", 1);
    pts.layer.display_name = "walled cities 1866".into();
    let r = run(&plan("count_in", vec![pts, input("N1/areas.geojson", 2)], &[]), &Control::none()).unwrap();
    assert!(r.card.title.starts_with("Walled cities in each "), "{}", r.card.title);
}

/// A field from two others: districts' people per km², blanks stay blank.
#[test]
fn calculated_fields_divide_and_keep_blanks_blank() {
    let r = run(
        &plan(
            "calculate_field",
            vec![input("V1/districts.geojson", 1)],
            &[("a", "population"), ("op", "divide"), ("b", "area_km2"), ("name", "density")],
        ),
        &Control::none(),
    )
    .unwrap();
    let ActionOutput::NewFields { data, fields, .. } = &r.output else { panic!() };
    assert_eq!(fields, &vec!["density".to_string()]);
    let (k, p, a) = (data.field_index("density").unwrap(), data.field_index("population").unwrap(), data.field_index("area_km2").unwrap());
    for f in &data.features {
        match f.attrs[p].as_f64() {
            Some(pop) => {
                let want = pop / f.attrs[a].as_f64().unwrap();
                assert!((f.attrs[k].as_f64().unwrap() - want).abs() < 1e-9 * want);
            }
            // V1 has one district with a blank population: its density is blank, not 0.
            None => assert!(f.attrs[k].as_f64().is_none()),
        }
    }
    assert!(r.card.notices.iter().any(|n| n.contains("blank")), "{:?}", r.card.notices);
    let r = run(
        &plan("calculate_field", vec![input("V1/districts.geojson", 1)], &[("a", "population"), ("op", "divide"), ("b", "0")]),
        &Control::none(),
    )
    .unwrap();
    assert!(r.card.notices.iter().any(|n| n.contains("divide by zero")));
    let e =
        run(&plan("calculate_field", vec![input("V1/districts.geojson", 1)], &[("a", "population"), ("b", "nonsense")]), &Control::none());
    assert!(matches!(e, Err(ActionError::Input(_))));
}

/// Splitting N2's multipolygon areas gives one feature per part, holes kept with their part.
#[test]
fn multipart_areas_split_into_parts() {
    let areas = input("N2/areas.geojson", 1);
    let LayerData::Vector(ds) = &areas.data else { panic!() };
    let parts: usize = ds
        .features
        .iter()
        .map(|f| match &f.geometry {
            Some(Geometry::Polygon(p)) => p.len(),
            _ => 1,
        })
        .sum();
    let r = run(&plan("split_parts", vec![areas.clone()], &[]), &Control::none()).unwrap();
    let out = match &new_layer(&r).data {
        LayerData::Vector(d) => d.clone(),
        _ => panic!(),
    };
    assert_eq!(out.features.len(), parts);
    assert!(out.features.iter().all(|f| matches!(&f.geometry, Some(Geometry::Polygon(p)) if p.len() == 1)));
    assert!(out.field_index("part").is_some());
}

fn assets(rel: &str, id: u64) -> PlanInput {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples").join(rel);
    let mut layers = import_path(&path, &Ctx::detached(Default::default())).unwrap_or_default();
    let l = layers.remove(0);
    let style = Style::for_profile(&l.profile, [0, 0, 0, 255]);
    PlanInput { layer: DocLayer::new(LayerId(id), l.name.clone(), l.profile.clone(), style), data: l.data, rows: None, path: Some(path) }
}

/// "Find areas where elevation is at least 3,000 m": areas appear, largest first, with their
/// area on the ellipsoid; a looser condition finds more cells; nonsense conditions are refused.
#[test]
fn find_where_turns_raster_conditions_into_areas() {
    let run_with = |c: &str| run(&plan("find_where", vec![assets("elevation.tif", 1)], &[("conditions", c)]), &Control::none());
    let high = run_with("0|at_least|3000").unwrap();
    let LayerData::Vector(ds) = &new_layer(&high).data else { panic!() };
    assert!(!ds.features.is_empty());
    let k = ds.field_index("area_km2").unwrap();
    let areas: Vec<f64> = ds.features.iter().map(|f| f.attrs[k].as_f64().unwrap()).collect();
    assert!(areas.windows(2).all(|w| w[0] >= w[1]), "largest first");
    assert!(high.card.title.contains("at least 3,000"), "{}", high.card.title);
    let low = run_with("0|at_least|1000").unwrap();
    let LayerData::Vector(ds2) = &new_layer(&low).data else { panic!() };
    let total = |d: &Dataset| d.features.iter().map(|f| f.attrs[k].as_f64().unwrap()).sum::<f64>();
    assert!(total(ds2) > total(ds));
    let between = run_with("0|between|1000|3000").unwrap();
    assert!(matches!(between.output, ActionOutput::NewLayer { .. }));
    assert!(matches!(run_with("0|above|3"), Err(ActionError::Input(_))));
    assert!(matches!(run_with(""), Err(ActionError::Input(_))));
    assert_eq!(parse_conditions("1|any_of|1,2,3").unwrap()[0].input, 1);
}

/// Keep / remove the part inside: through the runner, on the clip fixture.
#[test]
fn keep_and_remove_inside_split_a_layer_between_them() {
    let dir = fixtures().join("N12");
    let files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".geojson") && !n.starts_with("._"))
        .collect();
    let mask_name = files.iter().find(|n| n.contains("mask")).expect("a mask file in N12").clone();
    let layer_name = files.iter().find(|n| !n.contains("mask") && !n.contains("expected")).expect("a layer in N12").clone();
    let keep = run(
        &plan("keep_inside", vec![input(&format!("N12/{layer_name}"), 1), input(&format!("N12/{mask_name}"), 2)], &[]),
        &Control::none(),
    )
    .unwrap();
    let remove = run(
        &plan("remove_inside", vec![input(&format!("N12/{layer_name}"), 1), input(&format!("N12/{mask_name}"), 2)], &[]),
        &Control::none(),
    )
    .unwrap();
    for r in [&keep, &remove] {
        assert!(matches!(r.output, ActionOutput::NewLayer { .. }));
    }
    assert!(keep.card.title.contains("inside") && remove.card.title.contains("outside"));
}

/// Distances to the nearest other point (N9-style isolation) and to another layer; every
/// feature gets a distance and a name, and the distances are positive and sorted on the card.
#[test]
fn nearest_distances_become_fields() {
    let r = run(&plan("nearest_other", vec![input("N1/points.geojson", 1)], &[]), &Control::none()).unwrap();
    let ActionOutput::NewFields { data, fields, .. } = &r.output else { panic!() };
    assert_eq!(fields.len(), 2);
    let k = data.field_index(&fields[0]).unwrap();
    assert!(data.features.iter().all(|f| f.attrs[k].as_f64().is_some_and(|d| d >= 0.0)));
    let r =
        run(&plan("nearest_distance", vec![input("N1/points.geojson", 1), input("N1/areas.geojson", 2)], &[]), &Control::none()).unwrap();
    let ActionOutput::NewFields { data, fields, .. } = &r.output else { panic!() };
    let k = data.field_index(&fields[0]).unwrap();
    // Points inside an area are 0 km from it.
    assert!(data.features.iter().any(|f| f.attrs[k].as_f64() == Some(0.0)));
    let Answer::Ranking { rows, .. } = &r.card.answer else { panic!() };
    assert!(rows.windows(2).all(|w| w[0].value >= w[1].value));
}

/// Area details by location: N1 points take their area's id; points in no area get blanks.
#[test]
fn points_take_the_details_of_their_area() {
    let r = run(
        &plan("join_by_location", vec![input("N1/points.geojson", 1), input("N1/areas.geojson", 2)], &[("fields", "area_id")]),
        &Control::none(),
    )
    .unwrap();
    let ActionOutput::NewFields { data, fields, .. } = &r.output else { panic!() };
    assert_eq!(fields, &vec!["area_id".to_string()]);
    let k = data.field_index("area_id").unwrap();
    // P17 and P18 lie outside every area but within 25 km of one: they take the nearest area,
    // and the card says so (owner's decision, 2026-10-17).
    assert!(data.features.iter().all(|f| !matches!(f.attrs[k], Value::Null)));
    assert!(r.card.notices.iter().any(|n| n.contains("just outside")), "{:?}", r.card.notices);
}

/// Measurements: areas get area, perimeter and coordinates; points just coordinates.
#[test]
fn measurements_become_fields() {
    let r = run(&plan("add_measurements", vec![input("V1/districts.geojson", 1)], &[]), &Control::none()).unwrap();
    let ActionOutput::NewFields { fields, .. } = &r.output else { panic!() };
    // V1 already has area_km2: it is overwritten, and the card says so.
    assert_eq!(fields, &vec!["area_km2".to_string(), "perimeter_km".to_string(), "longitude".to_string(), "latitude".to_string()]);
    assert!(r.card.notices.iter().any(|n| n.contains("Replaced the existing area_km2")), "{:?}", r.card.notices);
    let r = run(&plan("add_measurements", vec![input("N1/points.geojson", 1)], &[]), &Control::none()).unwrap();
    let ActionOutput::NewFields { fields, .. } = &r.output else { panic!() };
    assert_eq!(fields, &vec!["longitude".to_string(), "latitude".to_string()]);
}

/// Points just outside every area take the nearest one within 25 km; farther ones stay blank.
#[test]
fn points_just_outside_take_the_nearest_area_within_25_km() {
    use rustgis_engine::data::GeometryType;
    let areas = input("N1/areas.geojson", 2);
    let LayerData::Vector(a) = &areas.data else { panic!() };
    // Two points east of the areas' eastern edge: ~5 km and ~100 km out.
    let east = a
        .features
        .iter()
        .filter_map(|f| f.geometry.as_ref())
        .flat_map(|g| match g {
            Geometry::Polygon(p) => p.iter().flatten().flatten().map(|c| c.x).collect::<Vec<_>>(),
            _ => vec![],
        })
        .fold(f64::MIN, f64::max);
    let lat = 31.2;
    let mut ds = Dataset::new("near", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ds.push_next(Some(Geometry::Point(Coord::new(east + 0.05, lat))), vec![Value::Int(1)]);
    ds.push_next(Some(Geometry::Point(Coord::new(east + 1.0, lat))), vec![Value::Int(2)]);
    let pts = PlanInput { layer: areas.layer.clone(), data: LayerData::Vector(Arc::new(ds)), rows: None, path: None };
    let mut pts = pts;
    pts.layer.id = LayerId(9);
    pts.layer.display_name = "near".into();
    let r = run(&plan("join_by_location", vec![pts, areas], &[("fields", "area_id")]), &Control::none()).unwrap();
    let ActionOutput::NewFields { data, .. } = &r.output else { panic!() };
    let k = data.field_index("area_id").unwrap();
    assert!(!matches!(data.features[0].attrs[k], Value::Null), "5 km out takes the nearest area");
    assert!(matches!(data.features[1].attrs[k], Value::Null), "100 km out stays blank");
    assert!(r.card.notices.iter().any(|n| n.contains("just outside")), "{:?}", r.card.notices);
}

/// Areas are counted by a point inside each (owner's test: islands within 100 km of each city):
/// every V1 district's label point lies in that district, so counting the districts in
/// themselves gives each district exactly 1, and the recipe says how areas were counted.
#[test]
fn areas_are_counted_by_a_point_inside_each() {
    let r =
        run(&plan("count_in", vec![input("V1/districts.geojson", 1), input("V1/districts.geojson", 2)], &[]), &Control::none()).unwrap();
    let LayerData::Vector(ds) = &new_layer(&r).data else { panic!("vector") };
    let k = ds.fields.len() - 1; // the count, added last
    assert!(
        ds.features.iter().all(|f| f.attrs[k].as_f64() == Some(1.0)),
        "{:?}",
        ds.features.iter().map(|f| f.attrs[k].to_string()).collect::<Vec<_>>()
    );
    assert!(r.recipe.text().contains("by one point inside it"), "{}", r.recipe.text());
}

/// "Which district has the fewest people?": order lowest ranks lowest first (owner's test:
/// "cities with the lowest July temperature" came back hottest first).
#[test]
fn a_ranking_can_put_the_lowest_first() {
    let high = run(&plan("rank_by_value", vec![input("V1/districts.geojson", 3)], &[("field", "population")]), &Control::none()).unwrap();
    let low = run(
        &plan("rank_by_value", vec![input("V1/districts.geojson", 3)], &[("field", "population"), ("order", "lowest")]),
        &Control::none(),
    )
    .unwrap();
    let (Answer::Ranking { rows: h, .. }, Answer::Ranking { rows: l, .. }) = (&high.card.answer, &low.card.answer) else {
        panic!("rankings")
    };
    let values = |r: &[lm_core::recipe::RankRow]| r.iter().filter_map(|x| x.value).collect::<Vec<f64>>();
    let (vh, vl) = (values(h), values(l));
    assert!(vl.windows(2).all(|w| w[0] <= w[1]), "{vl:?}");
    assert_eq!(vl.first(), vh.last());
    assert!(low.card.title.ends_with("lowest first"), "{}", low.card.title);
    assert!(low.card.summary.starts_with("Lowest:"), "{}", low.card.summary);
}

/// Small values keep three significant digits (owner's test: plants per person showed as "0").
#[test]
fn small_numbers_are_not_rounded_to_zero() {
    assert_eq!(number(0.000123), "0.000123");
    assert_eq!(number(0.0412), "0.0412");
    assert_eq!(number(0.5), "0.5");
    assert_eq!(number(0.0), "0");
    assert_eq!(number(1234.6), "1,235");
}

/// WP6.4: "Match a table to a layer" as an action, against pandas `merge` (J6,
/// `tools/lm/reference_tests/join_validate.py`), with both key columns named, including the
/// pairing whose columns have different names (`ward_code` ↔ `ward`). Every record's value
/// exactly; the card and the recipe name both columns.
#[test]
fn match_table_matches_pandas_with_named_columns() {
    let rows = csv("J6/expected_join.csv");
    let values = csv("J6/expected_join_values.csv");
    let mut compared = 0;
    for w in &rows {
        let (layer, table, lk, tk) = (&w[0], &w[1], &w[2], &w[3]);
        let p = plan(
            "match_table",
            vec![input(&format!("J6/{layer}.geojson"), 1), input(&format!("J6/{table}.csv"), 2)],
            &[("layer_field", lk), ("table_field", tk)],
        );
        let r = run(&p, &Control::none()).unwrap();
        let ActionOutput::NewFields { layer: id, data, fields } = &r.output else { panic!("expected new fields") };
        assert_eq!(*id, LayerId(1));
        assert!(!fields.contains(tk), "{table}: the key isn't added again");
        let keys = format!("{tk} ↔ {lk}");
        assert!(r.card.title.contains(&keys) && r.card.summary.contains(&keys), "{}", r.card.title);
        assert!(r.recipe.decisions.iter().any(|d| d.contains(&keys)), "{:?}", r.recipe.decisions);
        assert_eq!((r.recipe.params.get("layer_field"), r.recipe.params.get("table_field")), (Some(lk), Some(tk)));
        let card = w[4].replace('_', "-");
        assert!(r.card.notices[0].to_lowercase().starts_with(&card), "{table}: {:?}", r.card.notices);
        for v in values.iter().filter(|v| &v[0] == layer && &v[1] == table) {
            let k = data.field_index(&v[4]).unwrap();
            let row = v[2].parse::<usize>().unwrap() - 1;
            let want = if v[5].is_empty() { Value::Null } else { Value::Int(v[5].parse().unwrap()) };
            assert_eq!(data.features[row].attrs[k], want, "{layer} × {table}: row {}", row + 1);
            compared += 1;
        }
    }
    assert_eq!(compared, 64);
    // Left out, the columns are found as the automatic join finds them; a wrong column says so.
    let auto =
        run(&plan("match_table", vec![input("J6/wards.geojson", 1), input("J6/ward_people.csv", 2)], &[]), &Control::none()).unwrap();
    assert!(auto.card.title.contains("ward ↔ ward_code"), "{}", auto.card.title);
    let bad = run(
        &plan("match_table", vec![input("J6/wards.geojson", 1), input("J6/ward_people.csv", 2)], &[("table_field", "nope")]),
        &Control::none(),
    );
    assert!(matches!(bad, Err(ActionError::Input(ref m)) if m.contains("nope")));
    // Repeats: combine instead of the latest year.
    let r = run(
        &plan(
            "match_table",
            vec![input("J6/wards.geojson", 1), input("J6/ward_population_by_year.csv", 2)],
            &[("table_field", "ward_code"), ("layer_field", "ward_code"), ("repeats", "combine")],
        ),
        &Control::none(),
    )
    .unwrap();
    assert!(r.card.notices.iter().any(|n| n.contains("counts are summed")), "{:?}", r.card.notices);
}

// 4991c75. Cover three significant digits down to the card's 12-decimal ceiling.
#[test]
fn history_small_rates_round_trip_at_three_significant_digits() {
    for exponent in 3..=12 {
        for digits in 100..=999 {
            for sign in [-1, 1] {
                let v = f64::from(sign * digits) / 10f64.powi(exponent);
                assert_eq!(number(v).parse::<f64>(), Ok(v), "value {v}");
            }
        }
    }
}

// d3782d7. Merged and per-object buffers must describe the same scope.
#[test]
fn history_buffer_captions_preserve_distance_and_name() {
    for place in ["Tokyo", "浦东", "West (district)", "A (west) village"] {
        assert_eq!(area_phrase(place), format!("in {place}"));
        for n in [1, 25, 100, 500] {
            for unit in ["m", "km", "mi"] {
                let expected = format!("within {n} {unit} of {place}");
                assert_eq!(area_phrase(&format!("Within {n} {unit} of {place}")), expected);
                assert_eq!(area_phrase(&format!("{place} (within {n} {unit})")), expected);
            }
        }
    }
}
