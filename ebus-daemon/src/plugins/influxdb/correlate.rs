//! Finding the meaning of unknown values by correlating them with known
//! measurements (temperature sensors, weather, power meter, decoded eBUS
//! values).

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use super::write::{Endpoint, Target};

/// A known measurement to compare with (`references.toml`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub name: String,
    pub database: String,
    pub measurement: String,
    pub field: String,
    /// InfluxQL condition, e.g. `id = '28-000000000001'`.
    #[serde(rename = "where")]
    pub condition: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReferenceFile {
    reference: Vec<Reference>,
}

pub fn load_references(path: &Path) -> Result<Vec<Reference>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let file: ReferenceFile =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(file.reference)
}

/// A time series of bucket means, by bucket start (ms).
pub type Series = HashMap<i64, f64>;

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Mean values per bucket.
pub async fn fetch(
    endpoint: &Endpoint,
    database: &str,
    measurement: &str,
    field: &str,
    condition: Option<&str>,
    (from, to): (i64, i64),
    bucket_ms: i64,
) -> Result<Series> {
    let condition = condition.map(|c| format!("({c}) AND ")).unwrap_or_default();
    let q = format!(
        "SELECT mean({}) FROM {} WHERE {condition}time >= {from}ms AND time < {to}ms \
         GROUP BY time({bucket_ms}ms) fill(none)",
        quote(field),
        quote(measurement)
    );
    let result = endpoint.query(Some(database), &q).await?;
    let mut series = Series::new();
    if let Some(rows) = result["series"][0]["values"].as_array() {
        for row in rows {
            if let (Some(t), Some(v)) = (row[0].as_i64(), row[1].as_f64()) {
                series.insert(t, v);
            }
        }
    }
    Ok(series)
}

/// Result of comparing an unknown series `x` with a reference `y`.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    /// Pearson correlation.
    pub r: f64,
    /// `y ≈ factor · x + offset`
    pub factor: f64,
    pub offset: f64,
    /// Points compared.
    pub n: usize,
    /// The reference lags behind `x` by this many buckets (negative: ahead).
    pub lag: i64,
}

/// Compares `x` with `y` shifted by `lag` buckets.
pub fn fit(x: &Series, y: &Series, bucket_ms: i64, lag: i64) -> Option<Fit> {
    let pairs: Vec<(f64, f64)> = x
        .iter()
        .filter_map(|(t, &xv)| Some((xv, *y.get(&(t + lag * bucket_ms))?)))
        .collect();
    let n = pairs.len();
    if n < 30 {
        return None;
    }
    let nf = n as f64;
    let (mx, my) = pairs
        .iter()
        .fold((0.0, 0.0), |(a, b), (x, y)| (a + x / nf, b + y / nf));
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for (x, y) in &pairs {
        sxx += (x - mx) * (x - mx);
        syy += (y - my) * (y - my);
        sxy += (x - mx) * (y - my);
    }
    if sxx <= f64::EPSILON || syy <= f64::EPSILON {
        return None;
    }
    let factor = sxy / sxx;
    Some(Fit {
        r: sxy / (sxx * syy).sqrt(),
        factor,
        offset: my - factor * mx,
        n,
        lag,
    })
}

/// The best fit over lags `-max_lag..=max_lag` (by |r|).
pub fn best_fit(x: &Series, y: &Series, bucket_ms: i64, max_lag: i64) -> Option<Fit> {
    (-max_lag..=max_lag)
        .filter_map(|lag| fit(x, y, bucket_ms, lag))
        .max_by(|a, b| a.r.abs().total_cmp(&b.r.abs()))
}

/// The fields of the main database: (measurement, field).
pub async fn fields(endpoint: &Endpoint) -> Result<Vec<(String, String)>> {
    let db = endpoint.database(Target::Main).to_string();
    let result = endpoint.query(Some(&db), "SHOW FIELD KEYS").await?;
    let mut out = Vec::new();
    for series in result["series"].as_array().into_iter().flatten() {
        let Some(m) = series["name"].as_str() else {
            continue;
        };
        for row in series["values"].as_array().into_iter().flatten() {
            if row[1].as_str() == Some("float")
                && let Some(f) = row[0].as_str()
            {
                out.push((m.to_string(), f.to_string()));
            }
        }
    }
    Ok(out)
}

/// Short description of the series: range and number of distinct values.
pub fn summary(x: &Series) -> String {
    let mut values: Vec<f64> = x.values().copied().collect();
    values.sort_by(f64::total_cmp);
    values.dedup();
    match (values.first(), values.last()) {
        (Some(lo), Some(hi)) => {
            let (lo, hi) = (
                (lo * 1000.0).round() / 1000.0,
                (hi * 1000.0).round() / 1000.0,
            );
            format!(
                "{} points, {lo} .. {hi}, {} distinct",
                x.len(),
                values.len()
            )
        }
        _ => "no data".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(f: impl Fn(i64) -> f64) -> Series {
        (0..200).map(|i| (i * 1000, f(i))).collect()
    }

    #[test]
    fn finds_factor_offset_and_lag() {
        let x = series(|i| ((i as f64) / 10.0).sin() * 100.0 + 400.0); // e.g. raw 1/10 °C
        // reference: x / 10 - 2, delayed by 3 buckets
        let y = series(|i| ((i - 3) as f64 / 10.0).sin() * 10.0 + 40.0 - 2.0);
        let f = best_fit(&x, &y, 1000, 5).unwrap();
        assert_eq!(f.lag, 3);
        assert!(f.r > 0.999, "{f:?}");
        assert!((f.factor - 0.1).abs() < 1e-9, "{f:?}");
        assert!((f.offset + 2.0).abs() < 1e-6, "{f:?}");
    }

    #[test]
    fn constant_or_short_series() {
        let x = series(|_| 5.0);
        let y = series(|i| i as f64);
        assert_eq!(fit(&x, &y, 1000, 0), None);
        let short: Series = (0..10).map(|i| (i * 1000, i as f64)).collect();
        assert_eq!(fit(&short, &short, 1000, 0), None);
    }
}
