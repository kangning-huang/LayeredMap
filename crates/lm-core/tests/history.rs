use lm_core::filter::{Condition, Test};
use lm_core::places::{MatchKind, PlaceIndex};

// 7b4fe8d (PR 31). Both the query and the index may use either script independently.
#[test]
fn history_chinese_search_is_script_independent() {
    for (traditional, simplified) in [('紐', '纽'), ('約', '约'), ('東', '东'), ('達', '达'), ('爾', '尔'), ('諾', '诺')] {
        for prefix in ["", "北", "南京"] {
            for suffix in ["城", "山", "津"] {
                let variants = [traditional, simplified].map(|c| format!("{prefix}{c}{suffix}"));
                for stored in &variants {
                    let index = PlaceIndex::parse(&format!("1\tCity\tCity\t{stored}\tR\tC\tXX\t1\t2\t100\tPPL")).unwrap();
                    for query in &variants {
                        let hits = index.search(query, 1);
                        assert_eq!(hits.first().map(|h| h.kind), Some(MatchKind::Exact), "{stored} / {query}");
                        assert_eq!(hits[0].place.zh, *stored);
                    }
                }
            }
        }
    }
}

// d6eb8b8. Check the actual chip, including the field name passed down to its formatter.
#[test]
fn history_year_filter_chips_never_group_digits() {
    for year in 1000..=2100 {
        for field in ["year", "gdp_year", "SEASON", "fiscal_yr", "建成年份"] {
            let condition = Condition { field: field.into(), test: Test::Above(f64::from(year)) };
            assert_eq!(condition.chip(), format!("{field} above {year}"));
        }
    }
}
