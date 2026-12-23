//! Turn PBE quarter-hour readings into complete hourly kWh totals.
//!
//! Rules mirror p-e-ha: a reading's point time is its interval start, an hour needs
//! four count-one quarters inside the availability window, and anything else is
//! missing (never zero).
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;

pub const OK_STATUS: i64 = 136;

#[derive(Debug, PartialEq)]
pub struct Hour {
    pub start: DateTime<Utc>,
    pub kwh: f64,
    pub settled: bool,
}

fn time(v: &Value) -> Result<DateTime<Utc>, String> {
    let s = v.as_str().ok_or("invalid_timestamp")?;
    Ok(DateTime::parse_from_rfc3339(s).map_err(|_| "invalid_timestamp")?.with_timezone(&Utc))
}

fn rows<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    v.get(key).and_then(Value::as_array).ok_or_else(|| "invalid_rows".to_string())
}

/// `data` is the GraphQL `data` object of the consumption query.
pub fn parse(data: &Value, meter: &str) -> Result<Vec<Hour>, String> {
    let c = data.get("consumption").ok_or("missing_field")?;
    let range = c.get("range").ok_or("missing_field")?;
    let series = c.get("sumTimeSeries").ok_or("missing_field")?;
    if series["meteringPointIdentifier"] != meter {
        return Err("source_mismatch".into());
    }
    if series["measurementType"] != "ActivePower" || series["resolution"] != "PT15M" || series["timeSeriesUnit"] != "KWh" {
        return Err("unsupported_series".into());
    }
    let last = match range.get("lastAvailable") {
        Some(Value::Null) | None => None,
        Some(v) => Some(time(v)?),
    };
    let mut values = BTreeMap::new();
    for r in rows(series, "sumValues")? {
        let (start, stop) = (time(&r["start"])?, time(&r["stop"])?);
        if start != stop || values.insert(start, r).is_some() {
            return Err("invalid_point".into());
        }
    }
    let mut quarters: BTreeMap<DateTime<Utc>, (f64, Option<i64>)> = BTreeMap::new();
    for item in rows(range, "items")? {
        let p = time(&item["startTime"])?;
        let v = values.get(&p).ok_or("mismatched_points")?;
        if item["unit"] != "KWh" || p.timestamp() % 900 != 0 {
            return Err("unsupported_unit".into());
        }
        let kwh = item["sum"].as_f64().filter(|x| x.is_finite() && *x >= 0.0).ok_or("invalid_energy")?;
        if v["value"].as_f64() != Some(kwh) {
            return Err("conflicting_energy".into());
        }
        let count = v["valueCount"].as_i64().ok_or("invalid_count")?;
        // Beyond availability or without exactly one reading: missing, not zero.
        if count != 1 || last.is_none_or(|l| p > l) {
            continue;
        }
        if quarters.insert(p, (kwh, item["status"].as_i64())).is_some() {
            return Err("duplicate_point".into());
        }
    }
    let mut hours: BTreeMap<i64, Vec<(f64, Option<i64>)>> = BTreeMap::new();
    for (p, q) in quarters {
        hours.entry(p.timestamp() - p.timestamp() % 3600).or_default().push(q);
    }
    Ok(hours
        .into_iter()
        .filter(|(_, q)| q.len() == 4)
        .map(|(h, q)| Hour {
            start: DateTime::from_timestamp(h, 0).expect("hour"),
            kwh: q.iter().map(|x| x.0).sum(),
            settled: q.iter().all(|x| x.1 == Some(OK_STATUS)),
        })
        .collect())
}

/// InfluxDB line protocol, second precision; rewriting an hour replaces it.
pub fn line(h: &Hour) -> String {
    format!("pbe_consumption kwh={},settled={} {}", h.kwh, h.settled, h.start.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(points: &[(&str, f64, i64)], last: &str) -> Value {
        let items: Vec<_> = points
            .iter()
            .map(|(t, v, _)| json!({"startTime": t, "endTime": t, "sum": v, "status": 136, "unit": "KWh"}))
            .collect();
        let vals: Vec<_> = points
            .iter()
            .map(|(t, v, c)| json!({"start": t, "stop": t, "value": v, "valueCount": c}))
            .collect();
        json!({"consumption": {"range": {"items": items, "lastAvailable": last},
          "sumTimeSeries": {"meteringPointIdentifier": "m1", "measurementType": "ActivePower",
            "resolution": "PT15M", "timeSeriesUnit": "KWh", "sumValues": vals}}})
    }

    const LAST: &str = "2026-11-28T23:45:00Z";

    #[test]
    fn complete_hour_is_summed() {
        let d = data(&[("2026-11-28T10:00:00Z", 0.25, 1), ("2026-11-28T10:15:00Z", 0.5, 1), ("2026-11-28T10:30:00Z", 0.25, 1), ("2026-11-28T10:45:00Z", 1.0, 1)], LAST);
        let h = parse(&d, "m1").unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].kwh, 2.0);
        assert!(h[0].settled);
        assert_eq!(line(&h[0]), "pbe_consumption kwh=2,settled=true 1795860000");
    }

    #[test]
    fn missing_quarter_or_placeholder_is_skipped_not_zero() {
        let d = data(&[("2026-11-28T10:00:00Z", 1.0, 1), ("2026-11-28T10:15:00Z", 1.0, 1), ("2026-11-28T10:30:00Z", 1.0, 1), ("2026-11-28T10:45:00Z", 0.0, 0)], LAST);
        assert!(parse(&d, "m1").unwrap().is_empty());
    }

    #[test]
    fn beyond_last_available_is_skipped() {
        let d = data(&[("2026-11-29T00:00:00Z", 1.0, 1), ("2026-11-29T00:15:00Z", 1.0, 1), ("2026-11-29T00:30:00Z", 1.0, 1), ("2026-11-29T00:45:00Z", 1.0, 1)], LAST);
        assert!(parse(&d, "m1").unwrap().is_empty());
    }

    #[test]
    fn wrong_meter_and_conflicting_values_are_rejected() {
        let d = data(&[("2026-11-28T10:00:00Z", 1.0, 1)], LAST);
        assert_eq!(parse(&d, "other").unwrap_err(), "source_mismatch");
        let mut bad = d.clone();
        bad["consumption"]["sumTimeSeries"]["sumValues"][0]["value"] = json!(2.0);
        assert_eq!(parse(&bad, "m1").unwrap_err(), "conflicting_energy");
    }
}
