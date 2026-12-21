//! Field roles and statistics, and the catalog rows "Field looks like an identifier" and
//! "Numeric field with 12 or fewer distinct values".

use crate::csv::{NumberStyle, number_style, parse_number_with};
use crate::{lines, make, tokens};
use lm_core::model::{
    Assumption, AssumptionKind, Choice, Confidence, Consequence, DataType, FieldProfile, FieldRole, FieldStats, Known, MeasureKind,
    Subject, Treatment,
};
use rustgis_data::{Dataset, FieldType, Value};
use std::collections::{HashMap, HashSet};

/// At most this many distinct numeric values are colored as categories.
const FEW_VALUES: usize = 12;

/// Raw cell strings as written in the file (CSV, a sheet), kept beside the typed dataset so that
/// leading zeros, decimal commas and dates are judged as written.
#[derive(Clone, Copy, Debug)]
pub struct RawTable<'a> {
    pub headers: &'a [String],
    /// Data rows in file order, each split into cells.
    pub rows: &'a [Vec<String>],
    /// The delimiter of a delimited file (`Some(';')` makes `12,500` a decimal comma, see
    /// [`crate::number_style`]); `None` for a sheet.
    pub delimiter: Option<char>,
}

/// A column that locates the records (from [`crate::CsvLocation::coordinate_columns`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinateColumn {
    pub name: String,
    pub confidence: Confidence,
}

/// One cell as the profiler sees it.
#[derive(Clone, Debug, PartialEq)]
enum Cell<'a> {
    Null,
    Number {
        value: f64,
        integer: bool,
    },
    /// Text; `digits_with_leading_zero` for codes like "001234".
    Text(&'a str),
    Bool(bool),
}

fn cell_from_raw(s: &str, style: NumberStyle) -> Cell<'_> {
    let t = s.trim();
    if t.is_empty() {
        return Cell::Null;
    }
    // Codes keep their leading zeros: "001234" is text, "0" and "0.5" are numbers.
    let digits = t.trim_start_matches('-');
    if digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.") && !digits.starts_with("0,") {
        return Cell::Text(t);
    }
    let decimal_mark = if style == NumberStyle::DecimalComma { ',' } else { '.' };
    match parse_number_with(t, style) {
        Some(v) => Cell::Number { value: v, integer: v.fract() == 0.0 && !t.contains([decimal_mark, 'e', 'E']) },
        None => Cell::Text(t),
    }
}

/// A raw column's cells in its number style, and a note for the evidence when its commas could
/// not be read (kept as text).
fn raw_cells(rows: &[Vec<String>], j: usize, delimiter: Option<char>) -> (Vec<Cell<'_>>, Option<String>) {
    fn cell(row: &[String], j: usize) -> &str {
        row.get(j).map(String::as_str).unwrap_or("")
    }
    let style = number_style(rows.iter().map(|r| cell(r, j)), delimiter);
    let note = (style.confidence == lm_core::model::Confidence::Unknown).then(|| style.evidence.0.clone());
    (rows.iter().map(|row| cell_from_raw(cell(row, j), style.value)).collect(), note)
}

fn cell_from_value(v: &Value, ty: FieldType) -> Cell<'_> {
    match v {
        Value::Null => Cell::Null,
        Value::Int(i) => Cell::Number { value: *i as f64, integer: true },
        Value::Float(f) if f.is_finite() => Cell::Number { value: *f, integer: ty == FieldType::Integer && f.fract() == 0.0 },
        Value::Float(_) => Cell::Null,
        Value::Bool(b) => Cell::Bool(*b),
        Value::Text(s) if s.trim().is_empty() => Cell::Null,
        Value::Text(s) => Cell::Text(s),
    }
}

/// A date as written: `YYYY-MM-DD`, `YYYY/MM/DD`, `YYYY.MM.DD`, optionally followed by a time.
fn is_date(s: &str) -> bool {
    let d = s.trim().split([' ', 'T']).next().unwrap_or("");
    let mut parts = d.split(['-', '/', '.']);
    let (Some(y), Some(m), Some(day), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return false };
    let num = |p: &str, len: std::ops::RangeInclusive<usize>| len.contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit());
    if !(num(y, 4..=4) && num(m, 1..=2) && num(day, 1..=2)) {
        return false;
    }
    let (m, day): (u32, u32) = (m.parse().unwrap_or(0), day.parse().unwrap_or(0));
    (1..=12).contains(&m) && (1..=31).contains(&day)
}

/// The name ends in id / code / adcode / fips (as a word, or after a lower-case letter in
/// camelCase: "district_id", "DistrictID", "adcode", "FIPS", "编码").
fn id_like_name(name: &str) -> bool {
    let toks = tokens(name);
    let Some(last) = toks.last() else { return false };
    let words = ["id", "code", "adcode", "fips", "fid", "gid", "oid", "objectid", "uid", "geoid", "编码", "代码", "编号"];
    if words.contains(&last.as_str()) || ["编码", "代码", "编号"].iter().any(|w| last.ends_with(w)) {
        return true;
    }
    // camelCase: "DistrictID", "zipCode", "countyFips".
    let trimmed = name.trim();
    ["ID", "Id", "Code", "CODE", "Fips", "FIPS"]
        .iter()
        .any(|suffix| trimmed.strip_suffix(suffix).and_then(|head| head.chars().last()).is_some_and(|c| c.is_lowercase()))
}

/// A name/title column: "name", "NAME", "name_en", "school_name", "名称", "名字", "地名".
fn name_like(name: &str) -> bool {
    let toks = tokens(name);
    toks.first().is_some_and(|t| t == "name")
        || toks.last().is_some_and(|t| t == "name")
        || ["名称", "名字", "地名"].iter().any(|w| name.contains(w))
}

fn measure_kind(name: &str, integers: bool) -> MeasureKind {
    let l = name.to_lowercase();
    // Latin hints match whole words ("country" is not a count); Chinese hints match anywhere.
    let tokens = crate::words(name);
    let word = |ws: &[&str]| tokens.iter().any(|t| ws.iter().any(|w| t == w || (*w == "pop" && t.ends_with("pop"))));
    let han = |ws: &[&str]| ws.iter().any(|w| l.contains(w));
    if word(&["density"]) || han(&["per_km", "per km", "/km", "密度"]) {
        MeasureKind::Density
    } else if integers
        && (word(&["pop", "population", "count", "counts", "number", "total", "students", "n"]) || han(&["人口", "数量", "人数"]))
    {
        MeasureKind::Count
    } else if word(&["temp", "temperature", "rate", "pct", "percent", "ratio", "mean", "avg", "average"]) || han(&["率", "温度"]) {
        MeasureKind::Intensive
    } else {
        MeasureKind::Unknown
    }
}

/// A unit read from the name: `area_km2` → km², `share_pct` → %, `height (m)` → m.
fn unit_from_name(name: &str) -> Option<String> {
    let t = name.trim();
    if let (Some(open), Some(close)) = (t.rfind(['(', '[']), t.rfind([')', ']']))
        && close > open + 1
    {
        return t.get(open + 1..close).map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
    }
    let last = tokens(t).pop()?;
    Some(
        match last.as_str() {
            "km2" | "sqkm" => "km²",
            "m2" | "sqm" => "m²",
            "ha" => "ha",
            "pct" | "percent" => "%",
            "km" => "km",
            _ => return None,
        }
        .to_string(),
    )
}

fn median(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    let mid = n / 2;
    if n % 2 == 1 { sorted.get(mid).copied() } else { Some((sorted.get(mid - 1)? + sorted.get(mid)?) / 2.0) }
}

/// What the profiler found for one column.
struct Column<'a> {
    name: &'a str,
    cells: Vec<Cell<'a>>,
    declared: Option<FieldType>,
    /// Why some cells that look numeric were kept as text (their commas are ambiguous).
    note: Option<String>,
}

fn profile_column(col: &Column, coords: &[CoordinateColumn], name_taken: &mut bool) -> (FieldProfile, Vec<Assumption>) {
    let n_rows = col.cells.len();
    let mut sorted = Vec::new();
    let mut texts = Vec::new();
    let mut booleans = [false; 2];
    let mut nulls = 0;
    let mut integers = true;
    for cell in &col.cells {
        match *cell {
            Cell::Null => nulls += 1,
            Cell::Number { value, integer } => {
                sorted.push(value);
                integers &= integer;
            }
            Cell::Text(text) => texts.push(text),
            Cell::Bool(value) => booleans[usize::from(value)] = true,
        }
    }
    let count = n_rows - nulls;
    let all_numeric = count > 0 && sorted.len() == count;
    let all_integers = all_numeric && integers;
    let dates = texts.iter().filter(|t| is_date(t)).count();
    let all_dates = count > 0 && texts.len() == count && dates as f64 >= 0.95 * count as f64;

    // The three types occupy separate namespaces, even for "1" and 1 in the same column.
    // Numbers are finite. The median sort groups equal values while preserving the old
    // distinction between the display strings "-0" and "0".
    sorted.sort_unstable_by(f64::total_cmp);
    let distinct = sorted.chunk_by(|a, b| a.to_bits() == b.to_bits()).count()
        + texts.iter().map(|t| t.trim()).collect::<HashSet<_>>().len()
        + booleans.into_iter().filter(|seen| *seen).count();
    let stats = FieldStats {
        min: if all_numeric { sorted.first().copied() } else { None },
        max: if all_numeric { sorted.last().copied() } else { None },
        median: if all_numeric { median(&sorted) } else { None },
        distinct: distinct as u64,
        nulls: nulls as u64,
    };
    let dtype = match col.declared {
        Some(FieldType::Boolean) => DataType::Boolean,
        _ if count > 0 && texts.is_empty() && sorted.is_empty() => DataType::Boolean,
        _ if all_dates => DataType::Date,
        _ if all_integers => DataType::Integer,
        _ if all_numeric => DataType::Float,
        Some(FieldType::Integer) if count == 0 => DataType::Integer,
        Some(FieldType::Double) if count == 0 => DataType::Float,
        _ => DataType::Text,
    };

    let leading_zeros = !texts.is_empty()
        && texts.iter().all(|t| t.chars().all(|c| c.is_ascii_digit()))
        && texts.iter().any(|t| t.len() > 1 && t.starts_with('0'));
    let unique = n_rows >= 2 && nulls == 0 && distinct == count;
    // Integers count as ID evidence only when they are dense (1, 2, 3… or 1001, 1002…): unique
    // totals such as populations are measures, not IDs.
    let dense_integers = all_integers && sorted.first().zip(sorted.last()).is_some_and(|(lo, hi)| hi - lo + 1.0 <= 2.0 * count as f64);
    let id_name = id_like_name(col.name);

    let mut assumptions = Vec::new();
    let subject = Subject::Field(col.name.to_string());
    let (role, evidence): (Known<FieldRole>, String);
    if let Some(c) = coords.iter().find(|c| c.name == col.name) {
        evidence = "Locates the records.".into();
        role = Known { value: FieldRole::Coordinate, confidence: c.confidence, evidence: Default::default() };
    } else if unique && (id_name || leading_zeros || dense_integers) {
        let why = [
            (id_name, "the name ends in id/code"),
            (leading_zeros, "values have leading zeros"),
            (dense_integers, "values are consecutive whole numbers"),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, w)| *w)
        .collect::<Vec<_>>()
        .join(", ");
        evidence = format!("Unique in every row; {why}.");
        role = Known::likely(FieldRole::Identifier, "");
        assumptions.push(make(
            AssumptionKind::IdentifierField,
            subject.clone(),
            Choice::new("id", "An ID"),
            vec![Choice::new("id", "An ID"), Choice::new("value", "A value")],
            Confidence::Likely,
            Consequence::DisplayOnly,
            Treatment::Silent,
            lines::IDENTIFIER,
        ));
    } else if count == 0 {
        evidence = "No values.".into();
        role = Known::unknown(FieldRole::Unknown, "");
    } else if dtype == DataType::Date {
        evidence = format!("{dates} of {count} values are dates.");
        role = Known::likely(FieldRole::Date, "");
    } else if dtype == DataType::Boolean {
        evidence = "Yes/no values.".into();
        role = Known::likely(FieldRole::Category, "");
    } else if all_numeric {
        // Few distinct whole numbers that repeat: categories (codes, ratings).
        if all_integers && distinct <= FEW_VALUES && distinct * 2 <= count {
            evidence = format!("{distinct} distinct whole numbers in {count} values.");
            role = Known::likely(FieldRole::Category, "");
            assumptions.push(make(
                AssumptionKind::FewValuesCategorical,
                subject.clone(),
                Choice::new("categories", "Categories"),
                vec![Choice::new("categories", "Categories"), Choice::new("numbers", "A range of numbers")],
                Confidence::Likely,
                Consequence::DisplayOnly,
                Treatment::Silent,
                lines::FEW_VALUES,
            ));
        } else {
            evidence = format!("Numbers ({distinct} distinct).");
            role = Known::likely(FieldRole::Measure(measure_kind(col.name, all_integers)), "");
        }
    } else if name_like(col.name) {
        let first = !*name_taken;
        *name_taken = true;
        evidence = if first { "Named like a name.".into() } else { "Named like a name (another name column comes first).".into() };
        role = Known::likely(FieldRole::Name, "");
    } else if distinct <= 2 || (distinct < count && (distinct <= FEW_VALUES || distinct * 2 <= count)) {
        evidence = format!("{distinct} distinct values in {count} rows.");
        role = Known::likely(FieldRole::Category, "");
    } else {
        evidence = format!("Text with {distinct} distinct values.");
        role = Known::likely(FieldRole::Text, "");
    }
    let evidence = match &col.note {
        Some(n) => format!("{evidence} {n}"),
        None => evidence,
    };
    let role = Known { evidence: lm_core::model::Evidence(evidence), ..role };
    let unit = match unit_from_name(col.name) {
        Some(u) => Known::likely(Some(u), "From the field name."),
        None => Known::unknown(None, "No unit in the file."),
    };
    (FieldProfile { name: col.name.to_string(), dtype, role, unit, stats: Some(stats) }, assumptions)
}

// Consume one column at a time so the scratch space is independent of the table width.
fn profile_columns<'a>(
    cols: impl ExactSizeIterator<Item = Column<'a>>,
    coords: &[CoordinateColumn],
) -> (Vec<FieldProfile>, Vec<Assumption>) {
    let mut name_taken = false;
    let mut fields = Vec::with_capacity(cols.len());
    let mut assumptions = Vec::new();
    for c in cols {
        let (f, a) = profile_column(&c, coords, &mut name_taken);
        fields.push(f);
        assumptions.extend(a);
    }
    (fields, assumptions)
}

/// Profiles every field of a dataset: role (with confidence and evidence), storage type, a unit
/// read from the name, and statistics (min, max, median, distinct count, null count).
///
/// - `raw`: the file's raw cell strings (CSV, sheets). A field whose name is a header there is
///   judged on its raw strings, so codes keep leading zeros ("001234" is text), numbers parse
///   in their column's [`crate::number_style`] (a column whose commas can't be told apart stays
///   text, and its role evidence says so), and dates are recognised as written. Other fields use the dataset's typed values.
/// - `coordinates`: columns that locate the records ([`crate::CsvLocation::coordinate_columns`]).
///
/// Roles, in order of precedence:
/// 1. **Coordinate**: listed in `coordinates`.
/// 2. **Identifier** (silent [`AssumptionKind::IdentifierField`]): no blanks, unique in every
///    row, and a name ending in id/code/adcode/fips, or leading zeros, or consecutive whole
///    numbers (unique but sparse integers, like populations, are measures).
/// 3. **Date**: at least 95% of the text values are dates as written.
/// 4. **Category** for numbers (silent [`AssumptionKind::FewValuesCategorical`]): whole numbers
///    with at most 12 distinct values, each appearing twice on average.
/// 5. **Measure**: other numbers; the [`MeasureKind`] from the name (pop/count → Count…).
/// 6. **Name**: text named name / NAME / name_en / 名称 (every such column; the first is the
///    object title).
/// 7. **Category** for text: repeating values (at most 12 distinct, or each twice on average).
/// 8. **Text** otherwise.
///
/// Returns the field profiles in dataset order and the assumptions (silent ones, for Details).
pub fn profile_fields(ds: &Dataset, raw: Option<RawTable>, coordinates: &[CoordinateColumn]) -> (Vec<FieldProfile>, Vec<Assumption>) {
    // Each raw header's first column, looked up by name: searching the headers for every field
    // was quadratic in the columns (fuzz finding `csv/timeout-5530a57f`: 6,247 columns).
    let mut header_index: HashMap<&str, usize> = HashMap::new();
    for (j, h) in raw.map_or(&[][..], |r| r.headers).iter().enumerate() {
        header_index.entry(h.trim()).or_insert(j);
    }
    let cols = ds.fields.iter().enumerate().map(|(i, f)| {
        let raw_col = raw.and_then(|r| header_index.get(f.name.trim()).map(|j| (r, *j)));
        let (cells, note) = match raw_col {
            Some((r, j)) => raw_cells(r.rows, j, r.delimiter),
            None => ((0..ds.features.len()).map(|row| cell_from_value(ds.value(row, i), f.ty)).collect(), None),
        };
        Column { name: &f.name, cells, declared: if raw_col.is_some() { None } else { Some(f.ty) }, note }
    });
    profile_columns(cols, coordinates)
}

/// [`profile_fields`] for a table known only by its raw strings (a CSV or sheet sample).
pub fn profile_raw_table(raw: RawTable, coordinates: &[CoordinateColumn]) -> (Vec<FieldProfile>, Vec<Assumption>) {
    let cols = raw.headers.iter().enumerate().map(|(j, h)| {
        let (cells, note) = raw_cells(raw.rows, j, raw.delimiter);
        Column { name: h.as_str(), cells, declared: None, note }
    });
    profile_columns(cols, coordinates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Field, GeometryType};

    fn ds(fields: &[(&str, FieldType)], rows: Vec<Vec<Value>>) -> Dataset {
        let mut d = Dataset::new("t", GeometryType::None, fields.iter().map(|(n, t)| Field::new(*n, *t)).collect());
        for r in rows {
            d.push_next(None, r);
        }
        d
    }
    fn role(fields: &[FieldProfile], name: &str) -> FieldRole {
        fields.iter().find(|f| f.name == name).map(|f| f.role.value).unwrap_or(FieldRole::Unknown)
    }
    fn kinds(a: &[Assumption]) -> Vec<(AssumptionKind, Subject)> {
        a.iter().map(|a| (a.kind, a.subject.clone())).collect()
    }

    #[test]
    fn identifier_matches_unique_ids() {
        let d = ds(
            &[("district_id", FieldType::Text), ("seq", FieldType::Integer), ("FIPS", FieldType::Integer), ("DistrictID", FieldType::Text)],
            (1..=20)
                .map(|i| vec![Value::Text(format!("D{i:02}")), Value::Int(i), Value::Int(i * 1000 + 7), Value::Text(format!("X{i}"))])
                .collect(),
        );
        let (f, a) = profile_fields(&d, None, &[]);
        for n in ["district_id", "seq", "FIPS", "DistrictID"] {
            assert_eq!(role(&f, n), FieldRole::Identifier, "{n}");
        }
        assert!(
            a.iter()
                .all(|a| a.kind == AssumptionKind::IdentifierField && a.treatment == Treatment::Silent && a.line == "Treated as an ID.")
        );
        assert_eq!(a.len(), 4);
        // Leading zeros, from raw strings.
        let headers = vec!["编码".to_string()];
        let rows: Vec<Vec<String>> = ["001234", "000056", "120001"].iter().map(|s| vec![s.to_string()]).collect();
        let (f, a) = profile_raw_table(RawTable { headers: &headers, rows: &rows, delimiter: None }, &[]);
        assert_eq!(f[0].role.value, FieldRole::Identifier);
        assert_eq!(f[0].dtype, DataType::Text);
        assert_eq!(kinds(&a), vec![(AssumptionKind::IdentifierField, Subject::Field("编码".into()))]);
    }

    #[test]
    fn identifier_does_not_match_repeats_blanks_or_sparse_integers() {
        let d = ds(
            &[("code", FieldType::Text), ("population", FieldType::Integer), ("paid", FieldType::Integer), ("valid", FieldType::Text)],
            (1..=20)
                .map(|i| {
                    vec![
                        Value::Text(format!("C{}", i % 5)),
                        Value::Int(i * 7919 + 100_000),
                        if i == 3 { Value::Null } else { Value::Int(i) },
                        Value::Text(format!("v{i}")),
                    ]
                })
                .collect(),
        );
        let (f, a) = profile_fields(&d, None, &[]);
        assert_ne!(role(&f, "code"), FieldRole::Identifier);
        assert_eq!(role(&f, "population"), FieldRole::Measure(MeasureKind::Count));
        assert_ne!(role(&f, "paid"), FieldRole::Identifier);
        assert_ne!(role(&f, "valid"), FieldRole::Identifier);
        assert!(a.iter().all(|a| a.kind != AssumptionKind::IdentifierField));
    }

    #[test]
    fn few_values_categorical_matches_repeating_small_integers() {
        let d = ds(&[("rating", FieldType::Integer)], (0..40).map(|i| vec![Value::Int(i % 5 + 1)]).collect());
        let (f, a) = profile_fields(&d, None, &[]);
        assert_eq!(f[0].role.value, FieldRole::Category);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].kind, AssumptionKind::FewValuesCategorical);
        assert_eq!(a[0].treatment, Treatment::Silent);
        assert_eq!(a[0].line, "Colored as categories.");
    }

    #[test]
    fn few_values_categorical_does_not_match_many_values_or_decimals() {
        let d = ds(
            &[("students", FieldType::Integer), ("amount", FieldType::Double)],
            (0..40).map(|i| vec![Value::Int(100 + i * 3), Value::Float(1.5 + (i % 4) as f64)]).collect(),
        );
        let (f, a) = profile_fields(&d, None, &[]);
        assert_eq!(f[0].role.value, FieldRole::Measure(MeasureKind::Count));
        assert!(matches!(f[1].role.value, FieldRole::Measure(_)));
        assert!(a.iter().all(|a| a.kind != AssumptionKind::FewValuesCategorical));
        // Ten distinct values in ten rows (T4's amounts) are a measure, not categories.
        let d = ds(&[("金额", FieldType::Integer)], (0..10).map(|i| vec![Value::Int(i * 37 + 5)]).collect());
        let (f, _) = profile_fields(&d, None, &[]);
        assert!(matches!(f[0].role.value, FieldRole::Measure(_)));
    }

    #[test]
    fn roles_names_categories_dates_coordinates_and_stats() {
        let headers: Vec<String> = ["name", "type", "日期", "lon", "lat", "note", "名称"].iter().map(|s| s.to_string()).collect();
        let rows: Vec<Vec<String>> = (0..12)
            .map(|i| {
                vec![
                    format!("School {i}"),
                    ["Primary", "Middle", "High"][i % 3].to_string(),
                    format!("2024-03-{:02}", i + 1),
                    format!("121.{i}"),
                    format!("31.{i}"),
                    if i == 4 { String::new() } else { format!("free text number {i}") },
                    format!("站{i}"),
                ]
            })
            .collect();
        let coords = vec![
            CoordinateColumn { name: "lon".into(), confidence: Confidence::Likely },
            CoordinateColumn { name: "lat".into(), confidence: Confidence::Likely },
        ];
        let (f, a) = profile_raw_table(RawTable { headers: &headers, rows: &rows, delimiter: None }, &coords);
        assert_eq!(role(&f, "name"), FieldRole::Name);
        assert_eq!(role(&f, "名称"), FieldRole::Name);
        assert_eq!(role(&f, "type"), FieldRole::Category);
        assert_eq!(role(&f, "日期"), FieldRole::Date);
        assert_eq!(f[2].dtype, DataType::Date);
        assert_eq!(role(&f, "lon"), FieldRole::Coordinate);
        assert_eq!(role(&f, "note"), FieldRole::Text);
        assert!(a.is_empty());
        let lon = f.iter().find(|f| f.name == "lon").and_then(|f| f.stats.clone()).unwrap();
        assert_eq!((lon.min, lon.max, lon.distinct, lon.nulls), (Some(121.0), Some(121.9), 11, 0));
        // "121.10" and "121.1" are the same number: 11 distinct values in 12 rows.
        let note = f.iter().find(|f| f.name == "note").and_then(|f| f.stats.clone()).unwrap();
        assert_eq!(note.nulls, 1);
    }

    // Distinct values drive the ID and category decisions. Compare against the old tagged
    // display strings on every ordered triple, including mixed types and both signs of zero.
    #[test]
    fn distinct_and_null_counts_match_the_display_key_rule() {
        let cases = [
            Value::Null,
            Value::Float(f64::NAN),
            Value::Float(f64::INFINITY),
            Value::Int(0),
            Value::Float(-0.0),
            Value::Int(1),
            Value::Float(1.0),
            Value::Float(1.0_f64.next_up()),
            Value::Float(f64::MAX),
            Value::Bool(true),
            Value::Bool(false),
            Value::Text("true".into()),
            Value::Text(" 1 ".into()),
            Value::Text("1".into()),
            Value::Text(" ".into()),
        ];
        for a in &cases {
            for b in &cases {
                for c in &cases {
                    let rows = [a, b, c];
                    let keys: Vec<_> = rows
                        .iter()
                        .filter_map(|v| match v {
                            Value::Int(n) => Some(format!("n{}", *n as f64)),
                            Value::Float(n) if n.is_finite() => Some(format!("n{n}")),
                            Value::Bool(b) => Some(format!("b{b}")),
                            Value::Text(t) if !t.trim().is_empty() => Some(format!("t{}", t.trim())),
                            _ => None,
                        })
                        .collect();
                    let d = ds(&[("value", FieldType::Text)], rows.iter().map(|v| vec![(*v).clone()]).collect());
                    let (fields, _) = profile_fields(&d, None, &[]);
                    let stats = fields[0].stats.as_ref().unwrap();
                    assert_eq!(stats.nulls, 3 - keys.len() as u64, "{rows:?}");
                    assert_eq!(stats.distinct, keys.into_iter().collect::<HashSet<_>>().len() as u64, "{rows:?}");
                }
            }
        }
    }

    #[test]
    fn stats_median_and_units() {
        let d = ds(&[("area_km2", FieldType::Double)], [4.0, 1.0, 3.0, 2.0].iter().map(|v| vec![Value::Float(*v)]).collect());
        let (f, _) = profile_fields(&d, None, &[]);
        let s = f[0].stats.clone().unwrap();
        assert_eq!((s.min, s.max, s.median, s.distinct), (Some(1.0), Some(4.0), Some(2.5), 4));
        assert_eq!(f[0].unit.value.as_deref(), Some("km²"));
    }

    fn raw_col(header: &str, cells: &[&str]) -> (Vec<String>, Vec<Vec<String>>) {
        (vec![header.to_string()], cells.iter().map(|c| vec![c.to_string()]).collect())
    }

    #[test]
    fn thousands_separators_are_not_read_as_decimal_commas() {
        // Regression (S1): "12,500" was read as 12.5, a population 1,000× too small.
        let (h, r) = raw_col("population", &["12,500", "3,400", "1,250,000", "980"]);
        let (f, _) = profile_raw_table(RawTable { headers: &h, rows: &r, delimiter: None }, &[]);
        assert_eq!(f[0].dtype, DataType::Integer);
        let s = f[0].stats.clone().unwrap();
        assert_eq!((s.min, s.max), (Some(980.0), Some(1_250_000.0)));
        assert_eq!(f[0].role.value, FieldRole::Measure(MeasureKind::Count));
        // Grouped with decimals.
        let (h, r) = raw_col("income", &["12,500.50", "3,400.25"]);
        let (f, _) = profile_raw_table(RawTable { headers: &h, rows: &r, delimiter: None }, &[]);
        assert_eq!(f[0].stats.clone().and_then(|s| s.max), Some(12_500.5));
    }

    #[test]
    fn ambiguous_comma_columns_stay_text_with_evidence() {
        // Every comma value is d,ddd and nothing else tells: not guessed.
        let (h, r) = raw_col("population", &["12,500", "3,400", "7,125"]);
        let (f, _) = profile_raw_table(RawTable { headers: &h, rows: &r, delimiter: None }, &[]);
        assert_eq!(f[0].dtype, DataType::Text);
        assert_eq!(f[0].stats.clone().and_then(|s| s.max), None);
        assert!(f[0].role.evidence.0.contains("thousands"), "{}", f[0].role.evidence.0);
        // Decimal commas are told by digits after the comma other than three.
        let (h, r) = raw_col("amount", &["12,5", "3,400", "0,75"]);
        let (f, _) = profile_raw_table(RawTable { headers: &h, rows: &r, delimiter: None }, &[]);
        let s = f[0].stats.clone().unwrap();
        assert_eq!((s.min, s.max), (Some(0.75), Some(12.5)));
    }

    /// Fuzz finding (Gate 2, `csv/timeout-5530a57f`): a CSV row of 6,247 cells. Each field's raw
    /// column was found by searching the headers (quadratic); it is looked up, and still the
    /// first header with the field's name (trimmed).
    #[test]
    fn many_columns_are_profiled_quickly() {
        let n = 30_000;
        let headers: Vec<String> = (0..n).map(|j| format!("column {}", j + 1)).collect();
        let rows: Vec<Vec<String>> =
            (0..3).map(|i| (0..n).map(|j| if j % 7 == 0 { format!("{}", i + j) } else { String::new() }).collect()).collect();
        let fields: Vec<(String, FieldType)> = headers.iter().map(|h| (h.clone(), FieldType::Text)).collect();
        let field_refs: Vec<(&str, FieldType)> = fields.iter().map(|(h, t)| (h.as_str(), *t)).collect();
        let d = ds(&field_refs, (0..3).map(|_| vec![Value::Null; n]).collect());
        let t = std::time::Instant::now();
        let (f, _) = profile_fields(&d, Some(RawTable { headers: &headers, rows: &rows, delimiter: Some(',') }), &[]);
        assert!(t.elapsed().as_secs_f64() < 2.0, "{:?}", t.elapsed());
        assert_eq!(f.len(), n);
        // Judged on the raw strings (the typed values are all blank).
        assert_eq!((f[7].dtype, f[1].dtype), (DataType::Integer, DataType::Text));
        // A repeated header: both fields read the first column with that (trimmed) name.
        let headers = vec![" a ".to_string(), "a".to_string()];
        let rows = vec![vec!["1".to_string(), "x".to_string()], vec!["2".to_string(), "y".to_string()]];
        let d = ds(&[("a", FieldType::Text), ("a ", FieldType::Text)], vec![vec![Value::Null, Value::Null]; 2]);
        let (f, _) = profile_fields(&d, Some(RawTable { headers: &headers, rows: &rows, delimiter: Some(',') }), &[]);
        assert_eq!((f[0].dtype, f[1].dtype), (DataType::Integer, DataType::Integer));
    }

    #[test]
    fn dates_are_checked() {
        assert!(is_date("2024-02-29"));
        assert!(is_date("2024/3/5 10:00"));
        assert!(!is_date("2024-13-01"));
        assert!(!is_date("20240301"));
        assert!(!is_date("1.2.3"));
    }
}

#[cfg(test)]
mod measure_tests {
    use super::*;

    #[test]
    fn measure_hints_match_whole_words() {
        assert_eq!(measure_kind("country", true), MeasureKind::Unknown);
        assert_eq!(measure_kind("pop_2020", true), MeasureKind::Count);
        assert_eq!(measure_kind("student_count", true), MeasureKind::Count);
        assert_eq!(measure_kind("人口", true), MeasureKind::Count);
        assert_eq!(measure_kind("temperature", false), MeasureKind::Intensive);
        assert_eq!(measure_kind("pop_density", false), MeasureKind::Density);
    }
}
