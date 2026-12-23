//! Hourly PBE consumption -> InfluxDB. Config comes from the environment; secrets never reach logs.
mod hourly;
mod pbe;
mod srp;

use chrono::{Duration, NaiveDate, Utc};
use chrono_tz::Europe::Helsinki;
use reqwest::blocking::Client;
use std::env;

fn var(k: &str) -> Result<String, String> {
    env::var(k).map_err(|_| format!("missing_env_{k}"))
}

fn product_for(periods: &[(String, NaiveDate, Option<NaiveDate>)], day: NaiveDate) -> Result<&str, String> {
    let mut m: Vec<_> = periods.iter().filter(|p| p.1 <= day && p.2.is_none_or(|e| day <= e)).collect();
    m.sort_by_key(|p| p.1);
    let ids: std::collections::BTreeSet<_> = m.iter().map(|p| &p.0).collect();
    match (ids.len(), m.last()) {
        (1, Some(p)) => Ok(&p.0),
        (0, _) => Err("no_product_for_period".into()),
        _ => Err("ambiguous_product_period".into()),
    }
}

fn run() -> Result<(), String> {
    // PBE corrects readings for about 11 days, so every run rewrites that window.
    let days: i64 = env::var("DAYS").ok().map_or(Ok(11), |d| d.parse()).map_err(|_| "bad_DAYS")?;
    let client = Client::builder().timeout(std::time::Duration::from_secs(60)).build().map_err(|_| "client")?;
    let api = pbe::Api { token: pbe::login(&client, &var("PBE_USERNAME")?, &var("PBE_PASSWORD")?)?, client: &client };
    let (tenant, customer, meter) = api.meter()?;
    let periods = api.products(&tenant, &customer, &meter)?;
    let today = Utc::now().with_timezone(&Helsinki).date_naive();
    let mut lines = vec![];
    let mut day = today - Duration::days(days);
    while day <= today {
        let data = api.day(&tenant, &customer, &meter, product_for(&periods, day)?, day)?;
        lines.extend(hourly::parse(&data, &meter)?.iter().map(hourly::line));
        day += Duration::days(1);
    }
    if lines.is_empty() {
        return Err("no_complete_hours".into());
    }
    let r = client
        .post(format!("{}/api/v2/write", var("INFLUX_URL")?))
        .query(&[("org", var("INFLUX_ORG")?), ("bucket", var("INFLUX_BUCKET")?), ("precision", "s".into())])
        .header("Authorization", format!("Token {}", var("INFLUX_TOKEN")?))
        .body(lines.join("\n"))
        .send()
        .map_err(|_| "influx_unreachable")?;
    if !r.status().is_success() {
        return Err(format!("influx_rejected_{}", r.status().as_u16()));
    }
    println!("wrote {} hours", lines.len());
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
