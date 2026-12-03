//! Writes one InfluxDB point per finished Frigate bird event: species + camera + time.
use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde_json::Value;
use std::{env, time::Duration};

/// InfluxDB line-protocol point for a finished bird event, or None for anything else.
/// shortcut: no dedup on event id; a repeated "end" would write a second point, upgrade if seen.
fn line_for_ended_bird(payload: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(payload).ok()?;
    let a = &v["after"];
    if v["type"] != "end" || a["label"] != "bird" {
        return None;
    }
    // Frigate sends sub_label as a string or as [name, score].
    let sub = &a["sub_label"];
    let species = sub.as_str().or_else(|| sub[0].as_str()).unwrap_or("unknown");
    let score = sub[1].as_f64().unwrap_or(0.0);
    let esc = |s: &str| s.replace(',', "\\,").replace(' ', "\\ ").replace('=', "\\=");
    let ts_ns = a["end_time"].as_f64().map(|t| (t * 1e9) as i64);
    Some(format!(
        "bird_visit,species={},camera={} score={score},event_id=\"{}\"{}",
        esc(species),
        esc(a["camera"].as_str().unwrap_or("unknown")),
        a["id"].as_str().unwrap_or("").replace('"', ""),
        ts_ns.map(|t| format!(" {t}")).unwrap_or_default(),
    ))
}

fn write_influx(line: String) {
    let url = env::var("INFLUX_URL").unwrap_or_else(|_| "http://influxdb.influxdb.svc.cluster.local:8086".into());
    let res = ureq::post(&format!("{url}/api/v2/write"))
        .query("org", &env::var("INFLUX_ORG").unwrap_or_else(|_| "homelab".into()))
        .query("bucket", &env::var("INFLUX_BUCKET").unwrap_or_else(|_| "birds".into()))
        .query("precision", "ns")
        .set("Authorization", &format!("Token {}", env::var("INFLUX_TOKEN").unwrap_or_default()))
        .send_string(&line);
    if let Err(e) = res {
        eprintln!("influx: {e}");
    }
}

#[tokio::main]
async fn main() {
    let host = env::var("MQTT_HOST").unwrap_or_else(|_| "mqtt.default.svc.cluster.local".into());
    let mut opts = MqttOptions::new("bird-counter", host, 1883);
    opts.set_keep_alive(Duration::from_secs(30));
    if let (Ok(u), Ok(p)) = (env::var("MQTT_USER"), env::var("MQTT_PASSWORD")) {
        opts.set_credentials(u, p);
    }
    let (client, mut eventloop) = AsyncClient::new(opts, 32);

    loop {
        match eventloop.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(_))) => {
                client.subscribe("frigate/events", QoS::AtLeastOnce).await.unwrap();
            }
            Ok(Event::Incoming(Packet::Publish(p))) => {
                if let Some(line) = line_for_ended_bird(&p.payload) {
                    let _ = tokio::task::spawn_blocking(move || write_influx(line)).await;
                }
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("mqtt: {e}");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_only_ended_birds() {
        let ev = |t: &str, l: &str, s: &str| {
            format!(r#"{{"type":"{t}","after":{{"id":"e1","camera":"feeder","end_time":1700000000.5,"label":"{l}","sub_label":{s}}}}}"#)
        };
        assert_eq!(
            line_for_ended_bird(ev("end", "bird", r#"["Great tit",0.9]"#).as_bytes()).unwrap(),
            r#"bird_visit,species=Great\ tit,camera=feeder score=0.9,event_id="e1" 1700000000500000000"#
        );
        assert!(line_for_ended_bird(ev("end", "bird", "null").as_bytes()).unwrap().contains("species=unknown"));
        assert!(line_for_ended_bird(ev("update", "bird", "null").as_bytes()).is_none());
        assert!(line_for_ended_bird(ev("end", "cat", "null").as_bytes()).is_none());
    }
}
