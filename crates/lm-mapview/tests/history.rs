use lm_mapview::camera::{clamp, res_of, zoom_about, zoom_of};
use lm_mapview::hit::{Hit, HitIndex, HitLayer, HitSymbol, hit_test, raster_values};
use rustgis_geom::Coord;
use rustgis_map::{RasterLayer, camera::Camera};
use rustgis_render::rustgis_data::{
    Dataset, Geometry, GeometryType,
    raster::{ColorHint, Crs, GeoTransform, Raster},
};

// ac76faa. At the lower zoom limit, wheel movement cannot induce a sideways pan.
#[test]
fn history_world_view_is_stationary_for_every_anchor() {
    for h in [256.0, 600.0, 720.0, 1024.0, 2160.0] {
        let w = h * 1.7;
        let mut world = Camera { center: Coord::new(1e6, 0.0), res: res_of(-2.0) };
        clamp(&mut world, w, h);
        for i in 0..=32 {
            for step in [0.01, 0.5, 1.0, 5.0] {
                let mut cam = world;
                zoom_about(&mut cam, zoom_of(world.res) - step, w * f64::from(i) / 32.0, h / 4.0, w, h);
                clamp(&mut cam, w, h);
                assert!((cam.center.x - world.center.x).abs() < 1e-6, "{cam:?} vs {world:?}");
            }
        }
    }
}

// d6eb8b8. Translate the click by whole worlds on unwrapped, horizontal storm tracks.
#[test]
fn history_track_hits_are_periodic_and_unique() {
    for lat in (-80..=80).step_by(10).map(f64::from) {
        let mut data = Dataset::new("track", GeometryType::Polyline, vec![]);
        data.push(Some(Geometry::Line(vec![vec![Coord::new(177.0, lat), Coord::new(184.0, lat)]])), vec![]);
        let index = HitIndex::build(&data);
        let layers = [HitLayer { id: 1, index: &index, data: &data, symbol: HitSymbol::default() }];
        for k in -2..=2 {
            for lon in 177..=184 {
                let p = Coord::new(f64::from(lon + 360 * k), lat);
                assert_eq!(hit_test(&layers, p, 100.0), [Hit { layer: 1, row: 0 }], "{p:?}");
            }
        }
    }
}

// f0f19e3. Include the column straddling 180 degrees and a missing cell.
#[test]
fn history_copies_identify_the_same_raster_cell() {
    for width in [4, 8, 16, 32] {
        let dx = 360.0 / width as f64;
        let gt = GeoTransform { origin_x: -180.0 - dx / 2.0, origin_y: 1.0, pixel_width: dx, pixel_height: -1.0 };
        let values: Vec<_> = (0..width).map(|i| i as f32).collect();
        let r = Raster::new("grid", width, 1, vec![values], gt, Crs::LonLat, Some(1.0), ColorHint::Gray, "Float32").unwrap();
        let layer = RasterLayer::from_path(r, "grid.nc");
        for i in 0..width {
            for k in -2..=2 {
                for frac in [-0.25, 0.25] {
                    let p = Coord::new(-180.0 + (i as f64 + frac) * dx + 360.0 * f64::from(k), 0.5);
                    assert_eq!(raster_values(&layer, p), (i != 1).then(|| vec![Some(i as f32)]), "{p:?}");
                }
            }
        }
    }
}

// 135c414. Keep a scale bar on US-sized maps, up to the width and latitude limits.
#[test]
fn history_country_scale_survives_up_to_the_latitude_limit() {
    use lm_mapview::export::auto_furniture;
    for width in (5500..=7500).step_by(25) {
        for tenths in 240..=300 {
            let f = auto_furniture(f64::from(width), f64::from(tenths) / 10.0);
            assert!(f.labels && !f.north_arrow);
            assert_eq!(f.scale_bar, width <= 7000 && tenths < 280, "{width} km, {tenths}/10 degrees");
        }
    }
}

// 135c414. A full world has six intervals, independent of the central meridian.
#[test]
fn history_world_frame_ticks_stay_sixty_degrees_apart() {
    use lm_mapview::export::{graticule_step, ticks};
    for center in -180..=180 {
        let (lo, hi) = (f64::from(center - 180), f64::from(center + 180));
        let lines = ticks(lo, hi, graticule_step(lo, hi));
        assert_eq!(lines.len(), if center % 60 == 0 { 7 } else { 6 });
        assert!(lines.windows(2).all(|p| p[1] - p[0] == 60.0));
    }
}
