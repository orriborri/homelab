//! Bird service: copies every bird Frigate crops onto the NAS (crop + JSON), serves a page to
//! identify them by hand, and mirrors visits into InfluxDB. See docs/adr/0002 and map #625.
mod model;
mod names;
mod store;
mod train;
mod weather;
mod web;

use chrono::{DateTime, TimeZone, Utc};
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc, time::Duration};
use store::{Index, Visit};
use tokio::sync::Mutex;

pub struct Config {
    frigate: String,
    data: PathBuf,
    influx: String,
    influx_org: String,
    influx_bucket: String,
    influx_token: String,
}

pub struct State {
    pub index: Index,
    pub nas_ok: bool,
    /// Frigate answered the last sync. Separate from `nas_ok`: a Frigate outage stops new birds, not answers.
    pub frigate_ok: bool,
    pub names: Option<names::Names>,
    /// The last attempt to download the species list failed (vs. still loading after a start).
    pub names_failed: bool,
    /// Answers to put back on visits the sync fetches again (see `store::load`, `influx_answers`).
    pub restore: store::Restore,
    /// The retrained head suggestions come from; None means the iNat model's own guesses.
    pub live: Option<Arc<train::Head>>,
    pub runs: Vec<train::Run>,
    /// FMI hours fetched since start (the weather loop refills from FMI_SINCE after every restart).
    pub weather: weather::Hours,
}

pub struct App {
    pub cfg: Config,
    pub http: reqwest::Client,
    pub state: Mutex<State>,
    /// None when the model files are missing; the page then shows no suggestions.
    pub classifier: Option<Arc<model::Classifier>>,
    /// Held while a visit is read, changed and saved, so an answer and a suggestion saved at the
    /// same time can't overwrite each other with a stale copy.
    pub write: Mutex<()>,
}

pub type Shared = Arc<App>;

fn env(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.into())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cfg = Config {
        frigate: env("FRIGATE_URL", "http://frigate.default.svc.cluster.local"),
        data: env("DATA_DIR", "/data").into(),
        influx: env("INFLUX_URL", "http://influxdb.influxdb.svc.cluster.local:8086"),
        influx_org: env("INFLUX_ORG", "homelab"),
        influx_bucket: env("INFLUX_BUCKET", "birds"),
        influx_token: env("INFLUX_TOKEN", ""),
    };
    let data = cfg.data.clone();
    let (index, restore, nas_ok) = match nas(move || store::load(&data)).await {
        Ok((i, r)) => (i, r, true),
        Err(e) => {
            eprintln!("NAS not readable at start: {e}");
            (Index::new(), store::Restore::new(), false)
        }
    };
    println!("loaded {} visits", index.len());
    let data = cfg.data.clone();
    let (live, runs) = nas(move || store::load_models(&data)).await.unwrap_or_else(|e| {
        eprintln!("models not readable, suggesting with iNat: {e}");
        (None, vec![])
    });
    let classifier = match model::Classifier::load(&env("MODEL", "/model/bird_float.onnx"), &env("MODEL_LABELS", "/model/inat_bird_labels.txt")) {
        Ok(c) => Some(Arc::new(c)),
        Err(e) => {
            eprintln!("no suggestions, model not loaded: {e}");
            None
        }
    };
    let app: Shared = Arc::new(App {
        cfg,
        http: reqwest::Client::builder().timeout(Duration::from_secs(30)).build()?,
        state: Mutex::new(State { index, nas_ok, frigate_ok: true, names: None, names_failed: false, restore: store::Restore::new(), live: live.map(Arc::new), runs, weather: Default::default() }),
        classifier,
        write: Mutex::new(()),
    });

    // Answers for visits missing from the NAS: InfluxDB still has the species of every visit that
    // was answered; a damaged visit's own JSON (kept in `restore`) wins over it.
    let mut answers = match influx_answers(&app).await {
        Ok(a) => a,
        Err(e) => {
            eprintln!("influx answers: {e}");
            store::Restore::new()
        }
    };
    {
        let mut st = app.state.lock().await;
        answers.retain(|id, _| !st.index.contains_key(id));
        answers.extend(restore);
        println!("{} answers to restore on re-fetched visits", answers.len());
        st.restore = answers;
    }

    // InfluxDB is derived data: rewrite every stored visit at start (same series + time overwrite).
    let all: Vec<Visit> = app.state.lock().await.index.values().cloned().collect();
    if let Err(e) = influx_write(&app, &all).await {
        eprintln!("influx rebuild: {e}");
    }

    tokio::spawn(sync_loop(app.clone()));
    tokio::spawn(names_loop(app.clone()));
    tokio::spawn(suggest_loop(app.clone()));
    tokio::spawn(train_loop(app.clone()));
    tokio::spawn(weather::weather_loop(app.clone()));
    let listener = tokio::net::TcpListener::bind(env("LISTEN", "0.0.0.0:8080")).await?;
    axum::serve(listener, web::router(app)).await?;
    Ok(())
}

/// Runs a blocking NAS operation with a deadline, so a stuck NFS mount can't hang the service.
pub async fn nas<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    tokio::time::timeout(Duration::from_secs(30), tokio::task::spawn_blocking(f))
        .await
        .map_err(|_| anyhow::anyhow!("NAS timed out"))??
}

async fn names_loop(app: Shared) {
    loop {
        match names::fetch(&app.http).await {
            Ok(n) => {
                println!("species list: {} names", n.len());
                app.state.lock().await.names = Some(n);
                tokio::time::sleep(Duration::from_secs(7 * 24 * 3600)).await;
            }
            Err(e) => {
                eprintln!("species list: {e}");
                app.state.lock().await.names_failed = true;
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        }
    }
}

/// Adds model suggestions to every visit that lacks one (new ones and, after a first start, old ones).
async fn suggest_loop(app: Shared) {
    let Some(classifier) = app.classifier.clone() else { return };
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let (todo, names, head) = {
            let st = app.state.lock().await;
            let Some(names) = st.names.clone() else { continue }; // needs BirdLife's list to name species
            let todo: Vec<Visit> = st.index.values().filter(|v| v.suggestion.is_none()).take(200).cloned().collect();
            (todo, names, st.live.clone())
        };
        let model = head.as_ref().map_or(train::INAT.to_string(), |h| h.name.clone());
        for v in todo {
            let (dir, crop_of) = (app.cfg.data.clone(), v.clone());
            let Ok(jpg) = nas(move || Ok(std::fs::read(store::crop_path(&dir, &crop_of))?)).await else { break };
            let (c, n, h) = (classifier.clone(), names.clone(), head.clone());
            let guesses = match tokio::task::spawn_blocking(move || c.suggest(&jpg, &n, h.as_deref())).await {
                Ok(Ok(g)) => g,
                other => {
                    eprintln!("suggest {}: {:?}", v.id, other.err());
                    continue;
                }
            };
            let _w = app.write.lock().await;
            // the current visit, not the copy taken before the slow part: an answer may have come in
            let Some(mut cur) = app.state.lock().await.index.get(&v.id).cloned() else { continue };
            cur.suggestion = Some(store::Suggestion { model: model.clone(), at: Utc::now(), guesses });
            let (dir, saved) = (app.cfg.data.clone(), cur.clone());
            if nas(move || store::save(&dir, &saved, None)).await.is_err() {
                break;
            }
            let _ = influx_write(&app, std::slice::from_ref(&cur)).await;
            app.state.lock().await.index.insert(cur.id.clone(), cur);
        }
    }
}

/// Retrains once a night (from 03:00 Helsinki time, or at start if tonight's run is missing).
async fn train_loop(app: Shared) {
    let Some(classifier) = app.classifier.clone() else { return };
    loop {
        tokio::time::sleep(Duration::from_secs(600)).await;
        let now = Utc::now().with_timezone(&chrono_tz::Europe::Helsinki);
        let last = app.state.lock().await.runs.last().map(|r| r.at.with_timezone(&chrono_tz::Europe::Helsinki).date_naive());
        if chrono::Timelike::hour(&now) < 3 || last == Some(now.date_naive()) {
            continue;
        }
        if let Err(e) = train_once(&app, &classifier).await {
            eprintln!("training: {e}");
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    }
}

async fn train_once(app: &Shared, classifier: &Arc<model::Classifier>) -> anyhow::Result<()> {
    let (answered, names, live) = {
        let st = app.state.lock().await;
        let names = st.names.clone().ok_or_else(|| anyhow::anyhow!("species list not loaded yet"))?;
        let answered: Vec<Visit> = st.index.values().filter(|v| v.answer_name().is_some()).cloned().collect();
        (answered, names, st.live.clone())
    };
    // shortcut: re-reads and re-runs every answered crop each night (~1 min per 1000); cache features when it gets slow
    let mut samples = vec![];
    for v in answered {
        let (dir, of) = (app.cfg.data.clone(), v.clone());
        let jpg = nas(move || Ok(std::fs::read(store::crop_path(&dir, &of))?)).await?;
        let (c, n) = (classifier.clone(), names.clone());
        let (inat, x) = tokio::task::spawn_blocking(move || c.run(&jpg, &n)).await??;
        let id = v.identification.as_ref().unwrap();
        let answer = match &id.answer {
            store::Answer::Species { finnish, scientific } => (finnish.clone(), scientific.clone().unwrap_or_default()),
            _ => (model::NOT_A_BIRD.to_string(), String::new()),
        };
        let day = v.stem().parent().unwrap().to_string_lossy().into_owned();
        samples.push(train::Sample { x, inat, answer, day, answered: id.at });
    }
    let current = live.clone();
    let (run, pick) = tokio::task::spawn_blocking(move || train::nightly(&samples, current.as_deref(), Utc::now())).await?;
    println!("training: {} answers, {} tested, {:?}, using {}", run.answers, run.tested, run.scores, run.chosen);
    let live = match pick {
        train::Pick::Keep => live,
        train::Pick::Inat => None,
        train::Pick::New(h) => Some(Arc::new(h)),
    };
    let mut runs = app.state.lock().await.runs.clone();
    runs.push(run);
    let (dir, l, r) = (app.cfg.data.clone(), live.clone(), runs.clone());
    nas(move || store::save_models(&dir, l.as_deref(), &r)).await?;
    let mut st = app.state.lock().await;
    let changed = st.live.as_ref().map(|h| &h.name) != live.as_ref().map(|h| &h.name);
    st.live = live;
    st.runs = runs;
    if changed {
        // waiting visits get the new model's guesses; answered ones keep theirs for the accuracy panel
        st.index.values_mut().filter(|v| v.identification.is_none()).for_each(|v| v.suggestion = None);
    }
    Ok(())
}

#[derive(Deserialize)]
struct FrigateEvent {
    id: String,
    camera: String,
    start_time: f64,
    end_time: Option<f64>,
    data: Option<FrigateData>,
}

#[derive(Deserialize)]
struct FrigateData {
    #[serde(rename = "box")]
    bbox: Option<Vec<f64>>,
    top_score: Option<f64>,
}

fn ts(secs: f64) -> DateTime<Utc> {
    Utc.timestamp_nanos((secs * 1e9) as i64)
}

/// Polls Frigate for finished bird events and stores any the NAS doesn't have yet. Polling
/// (not MQTT) means restarts and NAS outages just catch up from Frigate's 30-day snapshots.
async fn sync_loop(app: Shared) {
    let mut full = true; // the first pass after a start re-checks Frigate's whole 30 days
    loop {
        let r = sync_once(&app, full).await;
        full = r.is_err() && full;
        match r {
            Ok(()) => {
                let mut st = app.state.lock().await;
                (st.nas_ok, st.frigate_ok) = (true, true);
            }
            Err(SyncError::Frigate(e)) => {
                eprintln!("sync, Frigate: {e}");
                app.state.lock().await.frigate_ok = false;
            }
            Err(SyncError::Nas(e)) => {
                eprintln!("sync, NAS: {e}");
                let mut st = app.state.lock().await;
                (st.nas_ok, st.frigate_ok) = (false, true);
            }
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

/// Which side a sync failed on: the banner and the bulk save treat them differently.
enum SyncError {
    Frigate(anyhow::Error),
    Nas(anyhow::Error),
}

async fn sync_once(app: &Shared, full: bool) -> Result<(), SyncError> {
    let after = if full {
        Utc::now().timestamp() - 30 * 24 * 3600
    } else {
        let st = app.state.lock().await;
        // 1 h overlap catches birds that arrived earlier but left later than the newest stored one.
        st.index.values().map(|v| v.arrival.timestamp() - 3600).max().unwrap_or(Utc::now().timestamp() - 30 * 24 * 3600)
    };
    // Frigate returns the newest events first, at most `limit` per call: page backwards until done.
    let (mut events, mut before) = (Vec::<FrigateEvent>::new(), Utc::now().timestamp() + 60);
    loop {
        let page: Vec<FrigateEvent> = async {
            anyhow::Ok(
                app.http
                    .get(format!("{}/api/events", app.cfg.frigate))
                    .query(&[("labels", "bird"), ("in_progress", "0"), ("has_snapshot", "1"), ("limit", "500")])
                    .query(&[("after", after), ("before", before)])
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?,
            )
        }
        .await
        .map_err(SyncError::Frigate)?;
        let full = page.len() == 500;
        // +1 s: events sharing the boundary second are fetched again and skipped as already stored
        before = page.iter().map(|e| e.start_time as i64 + 1).min().unwrap_or(before);
        events.extend(page);
        if !full {
            break;
        }
    }
    for ev in events {
        if app.state.lock().await.index.contains_key(&ev.id) {
            continue;
        }
        let crop = async {
            anyhow::Ok(
                app.http
                    .get(format!("{}/api/events/{}/snapshot.jpg", app.cfg.frigate, ev.id))
                    .query(&[("crop", "1"), ("bbox", "0")])
                    .send()
                    .await?
                    .error_for_status()?
                    .bytes()
                    .await?,
            )
        }
        .await
        .map_err(SyncError::Frigate)?;
        let data = ev.data.unwrap_or(FrigateData { bbox: None, top_score: None });
        let mut visit = Visit {
            id: ev.id,
            camera: ev.camera,
            arrival: ts(ev.start_time),
            departure: ev.end_time.map(ts),
            score: data.top_score,
            bbox: data.bbox,
            identification: None,
            history: vec![],
            suggestion: None,
        };
        if let Some(answer) = app.state.lock().await.restore.remove(&visit.id) {
            visit.identify(answer, Utc::now());
        }
        let (dir, v) = (app.cfg.data.clone(), visit.clone());
        nas(move || store::save(&dir, &v, Some(&crop))).await.map_err(SyncError::Nas)?;
        if let Err(e) = influx_write(app, std::slice::from_ref(&visit)).await {
            eprintln!("influx: {e}");
        }
        app.state.lock().await.index.insert(visit.id.clone(), visit);
    }
    Ok(())
}

fn esc_tag(s: &str) -> String {
    s.replace(',', "\\,").replace(' ', "\\ ").replace('=', "\\=")
}

fn esc_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `visit,camera=<c> species="<fi>",visit_id="<id>" <arrival ns>`; None for rejected detections.
pub fn line(v: &Visit) -> Option<String> {
    let species = v.species_field()?;
    Some(format!(
        "visit,camera={} species=\"{}\",visit_id=\"{}\" {}",
        esc_tag(&v.camera),
        esc_str(&species),
        esc_str(&v.id),
        v.arrival.timestamp_nanos_opt()?
    ))
}

/// How a suggestion fared against the person's answer, for the accuracy panel; written once both exist.
/// `suggestion,camera=<c> top="<fi>",answer="<fi>",p=<0..1>,correct=<0|1>i <arrival ns>`
pub fn suggestion_line(v: &Visit) -> Option<String> {
    let top = v.suggestion.as_ref()?.guesses.first()?;
    let answer = v.answer_name()?;
    Some(format!(
        "suggestion,camera={} top=\"{}\",answer=\"{}\",p={},correct={}i {}",
        esc_tag(&v.camera),
        esc_str(&top.finnish),
        esc_str(answer),
        top.p,
        i32::from(top.finnish == answer),
        v.arrival.timestamp_nanos_opt()?
    ))
}

pub async fn influx_write(app: &App, visits: &[Visit]) -> anyhow::Result<()> {
    let lines: Vec<String> = visits.iter().flat_map(|v| [line(v), suggestion_line(v)]).flatten().collect();
    influx_lines(app, &lines).await
}

/// Writes line-protocol lines to the birds bucket, 5000 at a time.
pub async fn influx_lines(app: &App, lines: &[String]) -> anyhow::Result<()> {
    for chunk in lines.chunks(5000) {
        app.http
            .post(format!("{}/api/v2/write", app.cfg.influx))
            .query(&[("org", app.cfg.influx_org.as_str()), ("bucket", &app.cfg.influx_bucket), ("precision", "ns")])
            .header("Authorization", format!("Token {}", app.cfg.influx_token))
            .body(chunk.join("\n"))
            .send()
            .await?
            .error_for_status()?;
    }
    Ok(())
}

/// The latest answer InfluxDB holds per visit id (only answered ones; "tuntematon" is skipped).
async fn influx_answers(app: &App) -> anyhow::Result<store::Restore> {
    let flux = r#"from(bucket: "birds") |> range(start: -400d)
  |> filter(fn: (r) => r._measurement == "visit")
  |> pivot(rowKey: ["_time"], columnKey: ["_field"], valueColumn: "_value")
  |> filter(fn: (r) => r.species != "tuntematon")
  |> keep(columns: ["visit_id", "species"])"#;
    let csv = app
        .http
        .post(format!("{}/api/v2/query", app.cfg.influx))
        .query(&[("org", &app.cfg.influx_org)])
        .header("Authorization", format!("Token {}", app.cfg.influx_token))
        .header("Content-Type", "application/vnd.flux")
        .header("Accept", "application/csv")
        .body(flux)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    Ok(parse_answers(&csv))
}

/// Reads `visit_id` and `species` columns out of InfluxDB's annotated-less CSV response.
fn parse_answers(csv: &str) -> store::Restore {
    let mut out = store::Restore::new();
    let (mut id_col, mut sp_col) = (None, None);
    for line in csv.lines().map(str::trim_end).filter(|l| !l.is_empty()) {
        let cells: Vec<&str> = line.split(',').collect();
        if cells.contains(&"visit_id") && cells.contains(&"species") {
            id_col = cells.iter().position(|c| *c == "visit_id");
            sp_col = cells.iter().position(|c| *c == "species");
            continue;
        }
        let (Some(i), Some(s)) = (id_col, sp_col) else { continue };
        let (Some(id), Some(sp)) = (cells.get(i), cells.get(s)) else { continue };
        let answer = match *sp {
            "tuntematon" | "" => continue,
            "ei tunnistettava" => store::Answer::Unidentifiable,
            fi => store::Answer::Species {
                finnish: fi.to_string(),
                scientific: names::MENU.iter().find(|(f, _)| *f == fi).map(|(_, s)| s.to_string()),
            },
        };
        out.insert(id.to_string(), answer);
    }
    out
}

/// Removes a rejected detection's point (same camera, exactly its arrival time).
pub async fn influx_delete(app: &App, v: &Visit) -> anyhow::Result<()> {
    let start = v.arrival;
    let stop = start + chrono::Duration::nanoseconds(1);
    app.http
        .post(format!("{}/api/v2/delete", app.cfg.influx))
        .query(&[("org", &app.cfg.influx_org), ("bucket", &app.cfg.influx_bucket)])
        .header("Authorization", format!("Token {}", app.cfg.influx_token))
        .json(&serde_json::json!({
            "start": start.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "stop": stop.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "predicate": format!("_measurement=\"visit\" AND camera=\"{}\"", v.camera),
        }))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::Answer;

    #[test]
    fn line_protocol_per_answer() {
        let mut v = Visit {
            id: "1.5-ab".into(),
            camera: "feeder".into(),
            arrival: ts(1700000000.5),
            departure: None,
            score: None,
            bbox: None,
            identification: None,
            history: vec![],
            suggestion: None,
        };
        assert_eq!(line(&v).unwrap(), r#"visit,camera=feeder species="tuntematon",visit_id="1.5-ab" 1700000000500000000"#);
        v.identify(Answer::Species { finnish: "talitiainen".into(), scientific: None }, Utc::now());
        assert!(line(&v).unwrap().contains(r#"species="talitiainen""#));
        v.identify(Answer::NotABird, Utc::now());
        assert_eq!(line(&v), None);
    }

    #[test]
    fn reads_answers_from_influx_csv() {
        let csv = ",result,table,species,visit_id\r\n,_result,0,talitiainen,1.5-ab\r\n,_result,0,ei tunnistettava,2.5-cd\r\n,_result,0,tuntematon,3.5-ef\r\n\r\n";
        let a = parse_answers(csv);
        assert_eq!(a.len(), 2);
        assert_eq!(a["1.5-ab"], Answer::Species { finnish: "talitiainen".into(), scientific: Some("Parus major".into()) });
        assert_eq!(a["2.5-cd"], Answer::Unidentifiable);
    }

    #[test]
    fn suggestion_line_scores_the_top_guess_against_the_answer() {
        let mut v = Visit {
            id: "x".into(),
            camera: "feeder".into(),
            arrival: ts(1700000000.0),
            departure: None,
            score: None,
            bbox: None,
            identification: None,
            history: vec![],
            suggestion: Some(store::Suggestion {
                model: "m".into(),
                at: Utc::now(),
                guesses: vec![store::Guess { finnish: "talitiainen".into(), scientific: "Parus major".into(), p: 0.71 }],
            }),
        };
        assert_eq!(suggestion_line(&v), None, "no answer yet, nothing to score");
        v.identify(Answer::Species { finnish: "talitiainen".into(), scientific: None }, Utc::now());
        assert_eq!(suggestion_line(&v).unwrap(), r#"suggestion,camera=feeder top="talitiainen",answer="talitiainen",p=0.71,correct=1i 1700000000000000000"#);
        v.identify(Answer::Species { finnish: "sinitiainen".into(), scientific: None }, Utc::now());
        assert!(suggestion_line(&v).unwrap().contains("correct=0i"));
        v.identify(Answer::Unidentifiable, Utc::now());
        assert_eq!(suggestion_line(&v), None, "unidentifiable has no truth to score against");
    }
}
