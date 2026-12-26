//! Hourly weather from FMI (Finnish Meteorological Institute open data) into InfluxDB, measurement
//! `weather`, so the dashboard can show it next to the visits. No API key is needed.
//! The station is the nearest full FMI weather station to the feeder (Porvoo Harabacka, 101028).
use crate::{influx_lines, Shared};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use chrono_tz::Europe::Helsinki;
use std::collections::BTreeMap;

/// FMI parameter names, stored under the same names: temperature °C, wind and gust m/s, wind direction °,
/// humidity %, precipitation mm/h, snow depth cm, sea-level pressure hPa, cloud cover in eighths,
/// visibility m, present-weather code (WaWa).
/// Hourly values per time, kept for the Tilastot page.
pub type Hours = BTreeMap<DateTime<Utc>, Vec<(String, f64)>>;

const PARAMS: &str = "t2m,ws_10min,wg_10min,wd_10min,rh,r_1h,snow_aws,p_sea,n_man,vis,wawa";

pub async fn weather_loop(app: Shared) {
    let station = crate::env("FMI_FMISID", "101028");
    // first pass fills in everything since FMI_SINCE (a rewrite of the same points is harmless), then hourly
    let mut since: DateTime<Utc> = crate::env("FMI_SINCE", "2026-12-01T00:00:00Z").parse().unwrap_or_else(|_| Utc::now() - Duration::days(30));
    loop {
        let now = Utc::now();
        let mut ok = true;
        while since < now {
            // FMI serves at most 168 hours per request
            let until = (since + Duration::days(7)).min(now);
            match fetch(&app, &station, since, until).await {
                Ok(n) => println!("weather: {n} hours {since} – {until}"),
                Err(e) => {
                    eprintln!("weather: {e}");
                    ok = false;
                    break;
                }
            }
            since = until;
        }
        // the next pass repeats the last 3 hours: FMI fills in late values
        if ok {
            since = Utc::now() - Duration::hours(3);
        }
        tokio::time::sleep(std::time::Duration::from_secs(if ok { 3600 } else { 600 })).await;
    }
}

async fn fetch(app: &Shared, station: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> anyhow::Result<usize> {
    let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:00:00Z").to_string();
    let xml = app
        .http
        .get("https://opendata.fmi.fi/wfs")
        .query(&[
            ("service", "WFS"),
            ("version", "2.0.0"),
            ("request", "getFeature"),
            ("storedquery_id", "fmi::observations::weather::simple"),
            ("fmisid", station),
            ("timestep", "60"),
            ("parameters", PARAMS),
            ("starttime", &fmt(from)),
            ("endtime", &fmt(to)),
        ])
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    if xml.contains("ExceptionReport") {
        anyhow::bail!("FMI refused the query: {}", xml.chars().take(300).collect::<String>());
    }
    let hours = parse(&xml);
    let lines = lines(station, &hours);
    // the page gets the hours even while InfluxDB is down
    app.state.lock().await.weather.extend(hours);
    influx_lines(app, &lines).await?;
    Ok(lines.len())
}

/// `(time, parameter, value)` from FMI's "simple" observation format; missing values (`NaN`) are dropped.
fn parse(xml: &str) -> Hours {
    let tag = |s: &str, name: &str| -> Option<String> {
        let open = format!("<BsWfs:{name}>");
        let start = s.find(&open)? + open.len();
        let end = s[start..].find(&format!("</BsWfs:{name}>"))? + start;
        Some(s[start..end].trim().to_string())
    };
    let mut out: BTreeMap<DateTime<Utc>, Vec<(String, f64)>> = BTreeMap::new();
    for element in xml.split("<BsWfs:BsWfsElement").skip(1) {
        let (Some(time), Some(name), Some(value)) = (tag(element, "Time"), tag(element, "ParameterName"), tag(element, "ParameterValue")) else { continue };
        let (Ok(time), Ok(value)) = (time.parse::<DateTime<Utc>>(), value.parse::<f64>()) else { continue };
        if value.is_finite() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            out.entry(time).or_default().push((name, value));
        }
    }
    out
}

/// One local day's weather: lowest and highest temperature, rain summed over the hours that report it,
/// and the day's latest snow depth.
#[derive(Debug, Default, PartialEq)]
pub struct Day {
    pub t_min: Option<f64>,
    pub t_max: Option<f64>,
    pub rain: Option<f64>,
    pub snow: Option<f64>,
}

pub fn days(hours: &Hours) -> BTreeMap<NaiveDate, Day> {
    let mut out: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    for (t, values) in hours {
        let day = out.entry(t.with_timezone(&Helsinki).date_naive()).or_default();
        for (k, x) in values {
            match k.as_str() {
                "t2m" => {
                    day.t_min = Some(day.t_min.map_or(*x, |m| m.min(*x)));
                    day.t_max = Some(day.t_max.map_or(*x, |m| m.max(*x)));
                }
                "r_1h" => day.rain = Some(day.rain.unwrap_or(0.0) + x.max(0.0)),
                "snow_aws" => day.snow = Some(*x),
                _ => {}
            }
        }
    }
    out
}

/// One line per hour: `weather,station=<fmisid> t2m=-3.2,ws_10min=4.1 <ns>`.
fn lines(station: &str, hours: &Hours) -> Vec<String> {
    hours
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .filter_map(|(t, v)| {
            let fields: Vec<String> = v.iter().map(|(k, x)| format!("{k}={x}")).collect();
            Some(format!("weather,station={station} {} {}", fields.join(","), t.timestamp_nanos_opt()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<wfs:FeatureCollection><wfs:member><BsWfs:BsWfsElement gml:id="a">
<BsWfs:Location><gml:Point><gml:pos>60.39 25.60 </gml:pos></gml:Point></BsWfs:Location>
<BsWfs:Time>2026-12-12T09:00:00Z</BsWfs:Time><BsWfs:ParameterName>t2m</BsWfs:ParameterName>
<BsWfs:ParameterValue>-3.2</BsWfs:ParameterValue></BsWfs:BsWfsElement></wfs:member>
<wfs:member><BsWfs:BsWfsElement gml:id="b"><BsWfs:Time>2026-12-12T09:00:00Z</BsWfs:Time>
<BsWfs:ParameterName>r_1h</BsWfs:ParameterName><BsWfs:ParameterValue>NaN</BsWfs:ParameterValue></BsWfs:BsWfsElement></wfs:member>
<wfs:member><BsWfs:BsWfsElement gml:id="c"><BsWfs:Time>2026-12-12T09:00:00Z</BsWfs:Time>
<BsWfs:ParameterName>ws_10min</BsWfs:ParameterName><BsWfs:ParameterValue>4.1</BsWfs:ParameterValue></BsWfs:BsWfsElement></wfs:member>
<wfs:member><BsWfs:BsWfsElement gml:id="d"><BsWfs:Time>2026-12-12T10:00:00Z</BsWfs:Time>
<BsWfs:ParameterName>t2m</BsWfs:ParameterName><BsWfs:ParameterValue>-2.9</BsWfs:ParameterValue></BsWfs:BsWfsElement></wfs:member>
</wfs:FeatureCollection>"#;

    #[test]
    fn fmi_hours_become_one_line_each_without_missing_values() {
        let l = lines("101028", &parse(SAMPLE));
        assert_eq!(l, ["weather,station=101028 t2m=-3.2,ws_10min=4.1 1797066000000000000", "weather,station=101028 t2m=-2.9 1797069600000000000"]);
    }

    #[test]
    fn a_day_is_split_at_helsinki_midnight() {
        let mut h = parse(SAMPLE);
        // 22:30Z is 00:30 the next day in Helsinki
        h.insert("2026-12-12T22:00:00Z".parse().unwrap(), vec![("t2m".into(), -9.0), ("r_1h".into(), 0.4)]);
        h.insert("2026-12-12T11:00:00Z".parse().unwrap(), vec![("r_1h".into(), 1.2), ("snow_aws".into(), 12.0)]);
        h.insert("2026-12-12T12:00:00Z".parse().unwrap(), vec![("snow_aws".into(), 11.0)]);
        let d = days(&h);
        let day = |s: &str| &d[&s.parse::<NaiveDate>().unwrap()];
        assert_eq!(day("2026-12-12"), &Day { t_min: Some(-3.2), t_max: Some(-2.9), rain: Some(1.2), snow: Some(11.0) });
        assert_eq!(day("2026-12-13"), &Day { t_min: Some(-9.0), t_max: Some(-9.0), rain: Some(0.4), snow: None });
    }
}
