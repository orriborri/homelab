//! Identification pages: one unknown crop at a time (`/`), and crops grouped by bird with bulk
//! actions (`/ryhmat`). Both save answers the same way (`apply`).
use crate::{influx_delete, influx_write, names, nas, store, Shared};
use axum::{
    body::Bytes,
    extract::{Form, Path, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use chrono::Utc;
use chrono_tz::Europe::Helsinki;
use serde::Deserialize;
use std::collections::BTreeMap;
use store::{Answer, Visit};

/// Crops shown per group before "näytä kaikki".
const GROUP_LIMIT: usize = 60;
/// Unknown crops start ticked in the group view when the model is at least this sure.
const PRETICK: f64 = 0.5;

pub fn router(app: Shared) -> Router {
    Router::new()
        .route("/", get(next))
        .route("/visit/{id}", get(one))
        .route("/crop/{id}", get(crop))
        .route("/identify/{id}", post(identify))
        .route("/ryhmat", get(groups))
        .route("/bulk", post(bulk))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(app)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn url_enc(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn pct(p: f64) -> String {
    if p < 0.005 {
        "<1 %".into()
    } else {
        format!("{:.0} %", p * 100.0)
    }
}

// ---------- answering (shared by the single page and bulk) ----------

enum Rejected {
    /// Free text matched no Finnish species; HTML message, possibly with a "Tarkoititko" hint.
    UnknownName(String),
    Bad,
}

/// Turns a button value (`sp:<fi>`, `not_a_bird`, `unidentifiable`, `text`) into an answer.
async fn resolve(app: &Shared, value: &str, text: Option<String>) -> Result<Answer, Rejected> {
    match value {
        "not_a_bird" => Ok(Answer::NotABird),
        "unidentifiable" => Ok(Answer::Unidentifiable),
        "text" => {
            let typed = text.unwrap_or_default().trim().to_lowercase();
            if typed.is_empty() {
                return Err(Rejected::Bad);
            }
            let st = app.state.lock().await;
            match st.names.as_ref() {
                // Still loading after a start: don't let a typo through unchecked.
                None if !st.names_failed => Err(Rejected::UnknownName("Lajilista latautuu vielä, yritä hetken päästä.".into())),
                // BirdLife unreachable: accept as typed rather than block identifying.
                None => Ok(Answer::Species { finnish: typed, scientific: None }),
                Some(list) => match list.get(&typed) {
                    Some(sci) => Ok(Answer::Species { finnish: typed.clone(), scientific: Some(sci.clone()) }),
                    None => Err(Rejected::UnknownName(match names::closest(list, &typed) {
                        Some(h) => format!("Ei löytynyt lajia “{}”. Tarkoititko <button name=answer value=\"sp:{}\">{}</button>?", esc(&typed), esc(h), esc(h)),
                        None => format!("Ei löytynyt lajia “{}” Suomen lintulistasta.", esc(&typed)),
                    })),
                },
            }
        }
        sp if sp.starts_with("sp:") => {
            let fi = sp[3..].to_string();
            let sci = match names::MENU.iter().find(|(f, _)| *f == fi) {
                Some((_, s)) => Some(s.to_string()),
                None => app.state.lock().await.names.as_ref().and_then(|l| l.get(&fi).cloned()),
            };
            Ok(Answer::Species { finnish: fi, scientific: sci })
        }
        _ => Err(Rejected::Bad),
    }
}

/// Records an answer for one visit: JSON on the NAS first (the record), then InfluxDB.
async fn apply(app: &Shared, id: &str, answer: Answer) -> Result<(), String> {
    let Some(mut v) = app.state.lock().await.index.get(id).cloned() else {
        return Err(format!("{id}: ei löydy"));
    };
    v.identify(answer, Utc::now());
    let (dir, saved) = (app.cfg.data.clone(), v.clone());
    if let Err(e) = nas(move || store::save(&dir, &saved, None)).await {
        app.state.lock().await.nas_ok = false;
        return Err(format!("NAS ei vastaa, vastausta ei tallennettu: {e}"));
    }
    let influx = match v.species_field() {
        Some(_) => influx_write(app, std::slice::from_ref(&v)).await,
        None => influx_delete(app, &v).await,
    };
    if let Err(e) = influx {
        eprintln!("influx after identifying {}: {e}", v.id); // the next restart rebuilds it from the JSON
    }
    app.state.lock().await.index.insert(v.id.clone(), v);
    Ok(())
}

// ---------- one at a time ----------

async fn next(State(app): State<Shared>) -> Html<String> {
    let newest_unknown = app.state.lock().await.index.values().filter(|v| v.identification.is_none()).max_by_key(|v| v.arrival).cloned();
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
    let answer = match resolve(&app, &c.answer, c.text).await {
        Ok(a) => a,
        Err(Rejected::Bad) => return (StatusCode::BAD_REQUEST, "tuntematon vastaus").into_response(),
        Err(Rejected::UnknownName(msg)) => {
            let v = app.state.lock().await.index.get(&id).cloned();
            return page(&app, v.as_ref(), Some(msg)).await.into_response();
        }
    };
    match apply(&app, &id, answer).await {
        Ok(()) => Redirect::to("/").into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e).into_response(),
    }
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
            format!("<button name=answer value=\"{value}\"{class}{key}>{}{} <span class=p>{}</span></button>", if i == 0 { "<kbd>⏎</kbd>" } else { "" }, esc(&g.finnish), pct(g.p))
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

/// Status line for the header, and the NAS-down banner.
async fn status(app: &Shared) -> (String, String) {
    let st = app.state.lock().await;
    let waiting = st.index.values().filter(|v| v.identification.is_none()).count();
    let list_note = if st.names.is_none() { " (lajilista ei ladattu: vapaata tekstiä ei tarkisteta)" } else { "" };
    let banner = if st.nas_ok { String::new() } else { "<div class=warn>NAS ei vastaa: uudet havainnot odottavat Frigatessa ja tallentuvat, kun NAS palaa.</div>".into() };
    (format!("{waiting} odottaa{list_note}"), banner)
}

async fn page(app: &Shared, v: Option<&Visit>, message: Option<String>) -> Html<String> {
    let recent: String = {
        let st = app.state.lock().await;
        let mut recent: Vec<&Visit> = st.index.values().filter(|v| v.identification.is_some()).collect();
        recent.sort_by_key(|v| std::cmp::Reverse(v.identification.as_ref().map(|i| i.at)));
        recent
            .iter()
            .take(8)
            .map(|r| format!("<a href=\"/visit/{0}\"><img src=\"/crop/{0}\" alt=\"\"><span>{1}</span></a>", esc(&r.id), esc(&answer_text(r))))
            .collect()
    };
    let (line, banner) = status(app).await;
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
    shell("tunnistus", &line, &format!("{banner}{main}<h3>Viimeisimmät vastaukset</h3><div class=recent>{recent}</div>"), true)
}

// ---------- grouped by bird, bulk ----------

#[derive(Deserialize)]
struct GroupQuery {
    tab: Option<String>,
    more: Option<String>,
    msg: Option<String>,
}

async fn groups(State(app): State<Shared>, Query(q): Query<GroupQuery>) -> Html<String> {
    let identified = q.tab.as_deref() == Some("tunnistetut");
    let tab = if identified { "tunnistetut" } else { "uudet" };
    let mut groups: BTreeMap<String, Vec<(Visit, f64)>> = BTreeMap::new();
    let (n_new, n_done) = {
        let st = app.state.lock().await;
        for v in st.index.values() {
            if v.identification.is_some() != identified {
                continue;
            }
            let top = v.suggestion.as_ref().and_then(|s| s.guesses.first());
            let key = if identified { answer_text(v) } else { top.map_or("ei ehdotusta".into(), |g| g.finnish.clone()) };
            groups.entry(key).or_default().push((v.clone(), top.map_or(0.0, |g| g.p)));
        }
        let new = st.index.values().filter(|v| v.identification.is_none()).count();
        (new, st.index.len() - new)
    };
    let mut groups: Vec<(String, Vec<(Visit, f64)>)> = groups.into_iter().collect();
    groups.sort_by_key(|(_, vs)| std::cmp::Reverse(vs.len()));

    let back = format!("/ryhmat?tab={tab}");
    let body: String = groups
        .iter_mut()
        .map(|(name, vs)| {
            if identified {
                vs.sort_by_key(|(v, _)| std::cmp::Reverse(v.arrival));
            } else {
                vs.sort_by(|a, b| b.1.total_cmp(&a.1));
            }
            let all = q.more.as_deref() == Some(name.as_str());
            let shown = if all { vs.len() } else { vs.len().min(GROUP_LIMIT) };
            let thumbs: String = vs[..shown]
                .iter()
                .map(|(v, p)| {
                    let (checked, label) = if identified {
                        ("", v.arrival.with_timezone(&Helsinki).format("%-d.%-m. %H.%M").to_string())
                    } else {
                        (if *p >= PRETICK { " checked" } else { "" }, if v.suggestion.is_some() { pct(*p) } else { "–".into() })
                    };
                    format!(
                        "<label class=thumb><input type=checkbox name=id value=\"{id}\"{checked}><img src=\"/crop/{id}\" loading=lazy alt=\"\"><span>{label}</span><a href=\"/visit/{id}\" title=\"avaa\">↗</a></label>",
                        id = esc(&v.id)
                    )
                })
                .collect();
            let more = if shown < vs.len() {
                format!("<p><a href=\"/ryhmat?tab={tab}&more={}#g-{}\">näytä kaikki {} kpl</a></p>", url_enc(name), url_enc(name), vs.len())
            } else {
                String::new()
            };
            let is_species = !identified && !["ei lintu", "ei ehdotusta"].contains(&name.as_str());
            let primary = if is_species { format!("<button name=answer value=\"sp:{n}\" class=top>{n}</button>", n = esc(name)) } else { String::new() };
            format!(
                r#"<form method=post action="/bulk" class=group id="g-{anchor}">
  <input type=hidden name=back value="{back}">
  <h2>{title} <span class=count>{count}</span> <label class=all><input type=checkbox class=toggle> valitse kaikki</label></h2>
  <div class=thumbs>{thumbs}</div>{more}
  <div class=actions>Merkitse valitut: {primary}
    <button name=answer value=not_a_bird>Ei lintu</button><button name=answer value=unidentifiable>Ei tunnistettava</button>
    <input name=text placeholder="toinen laji…" autocomplete=off><button name=answer value=text>Tallenna</button>
  </div>
</form>"#,
                anchor = url_enc(name),
                title = esc(name),
                count = vs.len(),
                back = esc(&back),
            )
        })
        .collect();
    let (line, banner) = status(&app).await;
    // `msg` comes from the URL: always escaped, never markup
    let msg = q.msg.map(|m| format!("<p class=hint>{}</p>", esc(&m))).unwrap_or_default();
    let tabs = format!(
        "<nav class=tabs><a href=\"/ryhmat?tab=uudet\"{}>Tunnistamattomat ({n_new})</a><a href=\"/ryhmat?tab=tunnistetut\"{}>Tunnistetut ({n_done})</a></nav>",
        if identified { "" } else { " class=on" },
        if identified { " class=on" } else { "" }
    );
    let hint = if identified { "Ryhmitelty oman vastauksen mukaan. Valitse väärät ja korjaa ne kerralla." } else { "Ryhmitelty mallin parhaan arvauksen mukaan, varmimmat ensin. Yli 50 %:n arvaukset on valittu valmiiksi." };
    let empty = if groups.is_empty() { "<p class=done>Ei mitään tässä.</p>" } else { "" };
    shell("ryhmät", &line, &format!("{banner}{tabs}<p class=meta>{hint}</p>{msg}{empty}{body}"), false)
}

/// Applies one answer to every ticked crop of a group. The form repeats `id`, so it is parsed by hand.
async fn bulk(State(app): State<Shared>, body: Bytes) -> Response {
    let (mut ids, mut value, mut text, mut back) = (Vec::new(), String::new(), None, "/ryhmat".to_string());
    for (k, v) in form_urlencoded::parse(&body) {
        match k.as_ref() {
            "id" => ids.push(v.into_owned()),
            "answer" => value = v.into_owned(),
            "text" => text = Some(v.into_owned()),
            "back" if v.starts_with("/ryhmat") => back = v.into_owned(), // only ever back to this page
            _ => {}
        }
    }
    let sep = if back.contains('?') { '&' } else { '?' };
    let to = |m: &str| Redirect::to(&format!("{back}{sep}msg={}", url_enc(m))).into_response();
    if ids.is_empty() {
        return to("Mitään ei ollut valittuna.");
    }
    let answer = match resolve(&app, &value, text).await {
        Ok(a) => a,
        Err(Rejected::Bad) => return to("Kirjoita laji tai valitse painike."),
        // the message travels in the URL and is shown as plain text, so drop its markup
        Err(Rejected::UnknownName(m)) => return to(&strip_tags(&m)),
    };
    let (mut ok, mut failed) = (0, Vec::new());
    for chunk in ids.chunks(8) {
        let mut set = tokio::task::JoinSet::new();
        for id in chunk {
            let (app, id, answer) = (app.clone(), id.clone(), answer.clone());
            set.spawn(async move { apply(&app, &id, answer).await });
        }
        while let Some(r) = set.join_next().await {
            match r {
                Ok(Ok(())) => ok += 1,
                Ok(Err(e)) => failed.push(e),
                Err(e) => failed.push(e.to_string()),
            }
        }
    }
    let msg = if failed.is_empty() { format!("Tallennettu {ok} kpl.") } else { format!("Tallennettu {ok} kpl, {} epäonnistui: {}", failed.len(), failed[0]) };
    to(&msg)
}

// ---------- layout ----------

fn shell(title: &str, status_line: &str, body: &str, single: bool) -> Html<String> {
    let (one, grouped) = if single { (" class=on", "") } else { ("", " class=on") };
    Html(format!(
        r#"<!doctype html><html lang=fi><head><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1">
<title>Lintulauta – {title}</title>
<style>
body{{font:15px/1.4 system-ui,sans-serif;margin:0;background:#f4f4f2;color:#191919}}
header{{padding:10px 16px;background:#fff;border-bottom:1px solid #e3e3e0;display:flex;justify-content:space-between;gap:16px;align-items:center}}
header nav a{{margin-right:14px;color:#666;text-decoration:none}} header nav a.on{{color:#191919;font-weight:600}}
main{{padding:16px;max-width:1100px;margin:auto}}
.warn{{background:#fff3e0;border:1px solid #b26b00;color:#7a4a00;padding:8px 12px;border-radius:8px;margin-bottom:12px}}
.visit{{display:grid;grid-template-columns:minmax(240px,420px) 1fr;gap:20px;align-items:start}}
@media (max-width:700px){{.visit{{grid-template-columns:1fr}}}}
.crop{{width:100%;border-radius:10px;background:#ddd}}
.species{{display:grid;grid-template-columns:repeat(auto-fill,minmax(140px,1fr));gap:6px}}
button{{font:inherit;padding:8px 10px;border:1px solid #cfcfca;border-radius:8px;background:#fff;cursor:pointer;text-align:left}}
button:hover{{border-color:#257de0}}
kbd{{font:11px monospace;color:#666;border:1px solid #ddd;border-radius:4px;padding:0 4px;margin-right:6px}}
.special,.other{{display:flex;gap:6px;margin-top:10px}} input[name=text]{{flex:1;min-width:140px;font:inherit;padding:8px;border:1px solid #cfcfca;border-radius:8px}}
.suggest{{margin:0 0 12px;display:flex;flex-wrap:wrap;gap:6px;align-items:center;color:#666}}
.top{{border:2px solid #257de0;font-weight:600}} .p{{color:#666;font-weight:400}} .unsure{{color:#b26b00;font-size:13px}}
.meta{{color:#666;margin:0 0 10px}} .hint{{background:#e8f1fc;padding:8px;border-radius:8px}} .done{{font-size:20px}}
.recent{{display:flex;gap:8px;overflow-x:auto;margin-top:24px;padding-top:12px;border-top:1px solid #e3e3e0}}
.recent a{{text-decoration:none;color:#191919;font-size:12px;text-align:center;width:90px;flex:none}}
.recent img{{width:90px;height:90px;object-fit:cover;border-radius:8px;display:block}}
.tabs{{display:flex;gap:8px;margin-bottom:10px}} .tabs a{{padding:6px 12px;border-radius:999px;border:1px solid #cfcfca;color:#191919;text-decoration:none;background:#fff}} .tabs a.on{{border-color:#257de0;font-weight:600}}
.group{{background:#fff;border:1px solid #e3e3e0;border-radius:10px;padding:12px 14px;margin:0 0 14px}}
.group h2{{font-size:17px;margin:0 0 10px;display:flex;gap:10px;align-items:baseline}} .count{{color:#666;font-weight:400}} .all{{margin-left:auto;font-size:13px;font-weight:400;color:#666}}
.thumbs{{display:grid;grid-template-columns:repeat(auto-fill,minmax(96px,1fr));gap:8px}}
.thumb{{position:relative;font-size:12px;color:#666;text-align:center;cursor:pointer}}
.thumb input{{position:absolute;left:6px;top:6px;width:18px;height:18px}}
.thumb img{{width:100%;aspect-ratio:1;object-fit:cover;border-radius:8px;display:block;opacity:.45;outline:3px solid transparent}}
.thumb input:checked ~ img{{opacity:1;outline-color:#257de0}}
.thumb a{{position:absolute;right:6px;top:4px;color:#fff;text-shadow:0 0 3px #000;text-decoration:none}}
.actions{{display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-top:10px;color:#666}}
</style></head><body>
<header><nav><a href="/"{one}>Yksi kerrallaan</a><a href="/ryhmat"{grouped}>Ryhmät</a></nav><span>{status_line}</span></header>
<main>{body}</main>
<script>
document.addEventListener("keydown", e => {{
  if (e.target.closest("input[name=text]")) {{
    // Enter in a text box saves that text, not the pre-selected suggestion
    if (e.key === "Enter") {{ e.preventDefault(); e.target.closest("form").querySelector('button[value="text"]').click(); }}
    return;
  }}
  if (e.target.closest("input")) return;
  const b = document.querySelector(`button[data-key="${{e.key}}"]`);
  if (b) {{ b.click(); }}
}});
document.querySelectorAll(".toggle").forEach(t => t.addEventListener("change", () =>
  t.closest("form").querySelectorAll("input[name=id]").forEach(c => c.checked = t.checked)));
</script></body></html>"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_messages_lose_their_markup() {
        assert_eq!(strip_tags("Tarkoititko <button name=answer value=\"sp:talitiainen\">talitiainen</button>?"), "Tarkoititko talitiainen?");
        assert_eq!(esc("<script>x</script>"), "&lt;script&gt;x&lt;/script&gt;");
    }
}
