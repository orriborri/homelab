//! The identification page: one unknown crop at a time, species buttons, free-text fallback.
use crate::{influx_delete, influx_write, names, nas, store, Shared};
use axum::{
    extract::{Form, Path, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use chrono::Utc;
use chrono_tz::Europe::Helsinki;
use serde::Deserialize;
use store::{Answer, Visit};

pub fn router(app: Shared) -> Router {
    Router::new()
        .route("/", get(next))
        .route("/visit/{id}", get(one))
        .route("/crop/{id}", get(crop))
        .route("/identify/{id}", post(identify))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(app)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

async fn next(State(app): State<Shared>) -> Html<String> {
    let st = app.state.lock().await;
    let newest_unknown = st.index.values().filter(|v| v.identification.is_none()).max_by_key(|v| v.arrival).cloned();
    drop(st);
    page(&app, newest_unknown.as_ref(), None).await
}

async fn one(State(app): State<Shared>, Path(id): Path<String>) -> Response {
    let v = app.state.lock().await.index.get(&id).cloned();
    match v {
        Some(v) => page(&app, Some(&v), None).await.into_response(),
        None => (StatusCode::NOT_FOUND, "ei löydy").into_response(),
    }
}

async fn crop(State(app): State<Shared>, Path(id): Path<String>) -> Response {
    let Some(v) = app.state.lock().await.index.get(&id).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let path = store::crop_path(&app.cfg.data, &v);
    match nas(move || Ok(std::fs::read(path)?)).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "max-age=86400")], bytes).into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[derive(Deserialize)]
struct Choice {
    answer: String,
    text: Option<String>,
}

async fn identify(State(app): State<Shared>, Path(id): Path<String>, Form(c): Form<Choice>) -> Response {
    let Some(mut v) = app.state.lock().await.index.get(&id).cloned() else {
        return (StatusCode::NOT_FOUND, "ei löydy").into_response();
    };
    let answer = match c.answer.as_str() {
        "not_a_bird" => Answer::NotABird,
        "unidentifiable" => Answer::Unidentifiable,
        "text" => {
            let typed = c.text.unwrap_or_default().trim().to_lowercase();
            let st = app.state.lock().await;
            match st.names.as_ref() {
                // List unavailable (BirdLife down): accept as typed rather than block identifying.
                None => Answer::Species { finnish: typed, scientific: None },
                Some(list) => match list.get(&typed) {
                    Some(sci) => Answer::Species { finnish: typed.clone(), scientific: Some(sci.clone()) },
                    None => {
                        let hint = names::closest(list, &typed).map(str::to_string);
                        drop(st);
                        let msg = match hint {
                            Some(h) => format!("Ei löytynyt lajia “{}”. Tarkoititko <button name=answer value=\"sp:{}\">{}</button>?", esc(&typed), esc(&h), esc(&h)),
                            None => format!("Ei löytynyt lajia “{}” Suomen lintulistasta.", esc(&typed)),
                        };
                        return page(&app, Some(&v), Some(msg)).await.into_response();
                    }
                },
            }
        }
        sp if sp.starts_with("sp:") => {
            let fi = sp[3..].to_string();
            let sci = names::MENU.iter().find(|(f, _)| *f == fi).map(|(_, s)| s.to_string());
            let sci = match sci {
                Some(s) => Some(s),
                None => app.state.lock().await.names.as_ref().and_then(|l| l.get(&fi).cloned()),
            };
            Answer::Species { finnish: fi, scientific: sci }
        }
        _ => return (StatusCode::BAD_REQUEST, "tuntematon vastaus").into_response(),
    };
    v.identify(answer, Utc::now());
    let (dir, saved) = (app.cfg.data.clone(), v.clone());
    if let Err(e) = nas(move || store::save(&dir, &saved, None)).await {
        app.state.lock().await.nas_ok = false;
        return (StatusCode::SERVICE_UNAVAILABLE, format!("NAS ei vastaa, vastausta ei tallennettu: {e}")).into_response();
    }
    let influx = match v.species_field() {
        Some(_) => influx_write(&app, std::slice::from_ref(&v)).await,
        None => influx_delete(&app, &v).await,
    };
    if let Err(e) = influx {
        eprintln!("influx after identifying {}: {e}", v.id); // the next restart rebuilds it from the JSON
    }
    app.state.lock().await.index.insert(v.id.clone(), v);
    Redirect::to("/").into_response()
}

/// The model's top 3 with its own probability; the first is pre-selected (Enter accepts it).
fn suggestion_html(v: &Visit) -> String {
    let Some(s) = v.suggestion.as_ref().filter(|s| !s.guesses.is_empty()) else {
        return "<p class=suggest>Ei ehdotusta vielä.</p>".into();
    };
    let buttons: String = s
        .guesses
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let value = if g.finnish == crate::model::NOT_A_BIRD { "not_a_bird".to_string() } else { format!("sp:{}", esc(&g.finnish)) };
            let (class, key) = if i == 0 { (" class=top", " data-key=Enter") } else { ("", "") };
            let pct = if g.p < 0.005 { "<1 %".to_string() } else { format!("{:.0} %", g.p * 100.0) };
            format!("<button name=answer value=\"{value}\"{class}{key}>{}{} <span class=p>{pct}</span></button>", if i == 0 { "<kbd>⏎</kbd>" } else { "" }, esc(&g.finnish))
        })
        .collect();
    let unsure = if s.guesses[0].p < 0.3 { "<span class=unsure>malli on epävarma</span>" } else { "" };
    format!("<div class=suggest>Mallin ehdotus: {buttons} {unsure}</div>")
}

fn answer_text(v: &Visit) -> String {
    match v.identification.as_ref().map(|i| &i.answer) {
        None => "tuntematon".into(),
        Some(Answer::NotABird) => "ei lintu".into(),
        Some(Answer::Unidentifiable) => "ei tunnistettava".into(),
        Some(Answer::Species { finnish, .. }) => finnish.clone(),
    }
}

async fn page(app: &Shared, v: Option<&Visit>, message: Option<String>) -> Html<String> {
    let st = app.state.lock().await;
    let waiting = st.index.values().filter(|v| v.identification.is_none()).count();
    let mut recent: Vec<&Visit> = st.index.values().filter(|v| v.identification.is_some()).collect();
    recent.sort_by_key(|v| std::cmp::Reverse(v.identification.as_ref().map(|i| i.at)));
    let recent: String = recent
        .iter()
        .take(8)
        .map(|r| format!("<a href=\"/visit/{0}\"><img src=\"/crop/{0}\" alt=\"\"><span>{1}</span></a>", esc(&r.id), esc(&answer_text(r))))
        .collect();
    let banner = if st.nas_ok { String::new() } else { "<div class=warn>NAS ei vastaa: uudet havainnot odottavat Frigatessa ja tallentuvat, kun NAS palaa.</div>".into() };
    let list_note = if st.names.is_none() { " (lajilista ei ladattu: vapaata tekstiä ei tarkisteta)" } else { "" };
    drop(st);

    let main = match v {
        None => "<p class=done>Kaikki havainnot tunnistettu. 🎉</p>".to_string(),
        Some(v) => {
            let when = v.arrival.with_timezone(&Helsinki).format("%-d.%-m. klo %H.%M.%S");
            let stay = v.departure.map(|d| format!(", {} s", (d - v.arrival).num_seconds())).unwrap_or_default();
            let buttons: String = names::MENU
                .iter()
                .enumerate()
                .map(|(i, (fi, _))| {
                    let key = if i < 9 { format!("<kbd>{}</kbd>", i + 1) } else { String::new() };
                    format!("<button name=answer value=\"sp:{fi}\" data-key=\"{}\">{key}{fi}</button>", if i < 9 { (i + 1).to_string() } else { String::new() })
                })
                .collect();
            format!(
                r#"<div class=visit>
  <img class=crop src="/crop/{id}" alt="lintu">
  <form method=post action="/identify/{id}">
    <p class=meta>{when}{stay} · nykyinen vastaus: <b>{current}</b></p>
    {msg}
    {suggest}
    <div class=species>{buttons}</div>
    <div class=special>
      <button name=answer value=not_a_bird data-key=x><kbd>x</kbd>Ei lintu</button>
      <button name=answer value=unidentifiable data-key=u><kbd>u</kbd>Ei tunnistettava</button>
    </div>
    <div class=other><input name=text placeholder="Muu laji…" autocomplete=off><button name=answer value=text>Tallenna</button></div>
  </form>
</div>"#,
                id = esc(&v.id),
                current = esc(&answer_text(v)),
                msg = message.map(|m| format!("<p class=hint>{m}</p>")).unwrap_or_default(),
                suggest = suggestion_html(v),
            )
        }
    };
    Html(format!(
        r#"<!doctype html><html lang=fi><head><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1">
<title>Lintulauta – tunnistus ({waiting})</title>
<style>
body{{font:15px/1.4 system-ui,sans-serif;margin:0;background:#f4f4f2;color:#191919}}
header{{padding:10px 16px;background:#fff;border-bottom:1px solid #e3e3e0;display:flex;justify-content:space-between}}
main{{padding:16px;max-width:1100px;margin:auto}}
.warn{{background:#fff3e0;border:1px solid #b26b00;color:#7a4a00;padding:8px 12px;border-radius:8px;margin-bottom:12px}}
.visit{{display:grid;grid-template-columns:minmax(240px,420px) 1fr;gap:20px;align-items:start}}
@media (max-width:700px){{.visit{{grid-template-columns:1fr}}}}
.crop{{width:100%;border-radius:10px;background:#ddd}}
.species{{display:grid;grid-template-columns:repeat(auto-fill,minmax(140px,1fr));gap:6px}}
button{{font:inherit;padding:8px 10px;border:1px solid #cfcfca;border-radius:8px;background:#fff;cursor:pointer;text-align:left}}
button:hover{{border-color:#257de0}}
kbd{{font:11px monospace;color:#666;border:1px solid #ddd;border-radius:4px;padding:0 4px;margin-right:6px}}
.special,.other{{display:flex;gap:6px;margin-top:10px}} .other input{{flex:1;font:inherit;padding:8px;border:1px solid #cfcfca;border-radius:8px}}
.suggest{{margin:0 0 12px;display:flex;flex-wrap:wrap;gap:6px;align-items:center;color:#666}}
.suggest .top{{border:2px solid #257de0;font-weight:600}} .p{{color:#666;font-weight:400}} .unsure{{color:#b26b00;font-size:13px}}
.meta{{color:#666;margin:0 0 10px}} .hint{{background:#e8f1fc;padding:8px;border-radius:8px}} .done{{font-size:20px}}
.recent{{display:flex;gap:8px;overflow-x:auto;margin-top:24px;padding-top:12px;border-top:1px solid #e3e3e0}}
.recent a{{text-decoration:none;color:#191919;font-size:12px;text-align:center;width:90px;flex:none}}
.recent img{{width:90px;height:90px;object-fit:cover;border-radius:8px;display:block}}
</style></head><body>
<header><b>Lintulauta – tunnistus</b><span>{waiting} odottaa{list_note}</span></header>
<main>{banner}{main}<h3>Viimeisimmät vastaukset</h3><div class=recent>{recent}</div></main>
<script>
document.addEventListener("keydown", e => {{
  if (e.target.closest("input")) {{
    // Enter in the text box saves the text, not the pre-selected suggestion
    if (e.key === "Enter") {{ e.preventDefault(); document.querySelector('button[value="text"]').click(); }}
    return;
  }}
  const b = document.querySelector(`button[data-key="${{e.key}}"]`);
  if (b) {{ b.click(); }}
}});
</script></body></html>"#
    ))
}
