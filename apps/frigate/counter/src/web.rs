//! Identification pages: one unknown crop at a time (`/`), and crops grouped by bird with bulk
//! actions (`/ryhmat`). Both save answers the same way (`apply`).
use crate::{influx_delete, influx_write, names, nas, store, Shared};
use axum::{
    body::Bytes,
    extract::{Form, Path, Query, RawQuery, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use chrono::{TimeZone, Utc};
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
        .route("/tilastot", get(stats))
        .route("/kuvat", get(gallery))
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
                Some((_, s)) => s.to_string(),
                // not on the buttons: it must be a name on BirdLife's list, never arbitrary text
                None => match app.state.lock().await.names.as_ref().and_then(|l| l.get(&fi).cloned()) {
                    Some(s) => s,
                    None => return Err(Rejected::Bad),
                },
            };
            Ok(Answer::Species { finnish: fi, scientific: Some(sci) })
        }
        _ => Err(Rejected::Bad),
    }
}

/// Records an answer for one visit: JSON on the NAS first (the record), then InfluxDB.
async fn apply(app: &Shared, id: &str, answer: Answer) -> Result<(), String> {
    let _w = app.write.lock().await; // see App::write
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

async fn next(State(app): State<Shared>, RawQuery(raw): RawQuery) -> Html<String> {
    // read leniently: a malformed query just shows no "saved" line instead of a 400
    let saved_id = raw.and_then(|r| form_urlencoded::parse(r.as_bytes()).find(|(k, _)| k == "saved").map(|(_, v)| v.into_owned()));
    let (newest_unknown, saved) = {
        let st = app.state.lock().await;
        (
            st.index.values().filter(|v| v.identification.is_none()).max_by_key(|v| v.arrival).cloned(),
            saved_id.as_ref().and_then(|id| st.index.get(id)).map(saved_note),
        )
    };
    page(&app, newest_unknown.as_ref(), saved, Ctx::default()).await
}

/// The line after a save: what was saved and a button back to that visit. Everything is escaped.
fn saved_note(v: &Visit) -> String {
    format!("<span class=ok>✓ Tallennettu:</span> <b>{}</b> <a class=fix href=\"/visit/{}\">korjaa</a>", esc(&answer_text(v)), url_enc(&v.id))
}

/// A return path to a list page, or None: only `/kuvat…` and `/ryhmat…` are accepted, never another host.
fn list_path(from: Option<&str>) -> Option<String> {
    from.filter(|f| (f.starts_with("/kuvat") || f.starts_with("/ryhmat")) && !f.contains("//") && !f.contains('\\')).map(str::to_string)
}

#[derive(Deserialize)]
struct FromQuery {
    from: Option<String>,
}

/// What a visit page shows besides the visit: the list it came from, and text typed before a rejected name.
#[derive(Default)]
struct Ctx {
    from: Option<String>,
    typed: Option<String>,
}

async fn one(State(app): State<Shared>, Path(id): Path<String>, Query(q): Query<FromQuery>) -> Response {
    let v = app.state.lock().await.index.get(&id).cloned();
    match v {
        Some(v) => page(&app, Some(&v), None, Ctx { from: list_path(q.from.as_deref()), typed: None }).await.into_response(),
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
    from: Option<String>,
}

async fn identify(State(app): State<Shared>, Path(id): Path<String>, Form(c): Form<Choice>) -> Response {
    let from = list_path(c.from.as_deref());
    let typed = c.text.clone().filter(|t| !t.trim().is_empty());
    let answer = match resolve(&app, &c.answer, c.text).await {
        Ok(a) => a,
        Err(Rejected::Bad) => return (StatusCode::BAD_REQUEST, "tuntematon vastaus").into_response(),
        Err(Rejected::UnknownName(msg)) => {
            let v = app.state.lock().await.index.get(&id).cloned();
            // the typed name stays in the box and the hint sits next to it
            return page(&app, v.as_ref(), Some(msg), Ctx { from, typed }).await.into_response();
        }
    };
    match apply(&app, &id, answer).await {
        // a correction made from a list goes back to that list, filters and all
        Ok(()) => match from {
            Some(f) => Redirect::to(&format!("{f}{}saved={}", if f.contains('?') { '&' } else { '?' }, url_enc(&id))).into_response(),
            None => Redirect::to(&format!("/?saved={}", url_enc(&id))).into_response(),
        },
        Err(e) => {
            let v = app.state.lock().await.index.get(&id).cloned();
            (StatusCode::SERVICE_UNAVAILABLE, page(&app, v.as_ref(), Some(format!("<span class=err>{}</span>", esc(&e))), Ctx { from, typed: None }).await).into_response()
        }
    }
}

/// Counts for the menu order: the 30 days before today (Helsinki time). Today's answers are left
/// out, so the order only changes at midnight and never moves while someone is labelling.
fn menu_counts<'a>(visits: impl Iterator<Item = &'a Visit>) -> BTreeMap<String, usize> {
    let midnight = Utc::now().with_timezone(&Helsinki).date_naive().and_hms_opt(0, 0, 0).expect("midnight exists");
    let today = Helsinki.from_local_datetime(&midnight).earliest().map_or_else(Utc::now, |t| t.with_timezone(&Utc));
    counts_since(visits.filter(|v| v.arrival < today), today - chrono::Duration::days(30))
}

/// The 24 menu birds, the most common in the last 30 days first; ties keep the fixed order.
/// The first nine get the 1-9 keys, so the keys follow the birds that actually visit.
fn menu_by_use(counts: &BTreeMap<String, usize>) -> Vec<(&'static str, &'static str)> {
    let mut menu = names::MENU.to_vec();
    menu.sort_by_key(|(fi, _)| std::cmp::Reverse(counts.get(*fi).copied().unwrap_or(0)));
    menu
}

/// The model's top 3 with its own probability; the first is pre-selected (Enter accepts it).
fn suggestion_html(v: &Visit) -> String {
    let Some(s) = v.suggestion.as_ref().filter(|s| !s.guesses.is_empty()) else {
        return "<p class=suggest>Ei ehdotusta vielä.</p>".into();
    };
    // only a guess worth trusting is highlighted and answered by Enter; a 6 % "not a bird" is not
    let strong = s.guesses[0].p >= 0.3;
    let buttons: String = s
        .guesses
        .iter()
        .enumerate()
        .filter(|(i, g)| g.finnish != crate::model::NOT_A_BIRD || (*i == 0 && strong))
        .map(|(i, g)| {
            let value = if g.finnish == crate::model::NOT_A_BIRD { "not_a_bird".to_string() } else { format!("sp:{}", esc(&g.finnish)) };
            let top = i == 0 && strong;
            let (class, key) = if top { (" class=top", " data-key=Enter") } else { ("", "") };
            let accept = if top && g.p >= 0.5 { " data-accept" } else { "" };
            format!("<button name=answer value=\"{value}\"{class}{key}{accept}>{}{} <span class=p>{}</span></button>", if top { "<kbd aria-hidden=true>⏎</kbd>" } else { "" }, esc(&g.finnish), pct(g.p))
        })
        .collect();
    let label = if strong { "<span>Mallin ehdotus:</span>" } else { "<span>Mallin ehdotus <span class=unsure>(epävarma)</span>:</span>" };
    format!("<div class=suggest>{label} {buttons}</div>")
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
    let banner = if !st.nas_ok {
        "<div class=warn>NAS ei vastaa: vastauksia ei voi tallentaa, ja uudet havainnot odottavat Frigatessa, kunnes NAS palaa.</div>".into()
    } else if !st.frigate_ok {
        "<div class=warn>Frigate ei vastaa: uusia havaintoja ei haeta ennen kuin se palaa. Odottavat linnut voi tunnistaa.</div>".into()
    } else {
        String::new()
    };
    (format!("{waiting} jonossa{list_note}"), banner)
}

async fn page(app: &Shared, v: Option<&Visit>, message: Option<String>, ctx: Ctx) -> Html<String> {
    let recent: String = {
        let st = app.state.lock().await;
        let mut recent: Vec<&Visit> = st.index.values().filter(|v| v.identification.is_some()).collect();
        recent.sort_by_key(|v| std::cmp::Reverse(v.identification.as_ref().map(|i| i.at)));
        recent
            .iter()
            .take(8)
            .map(|r| format!("<a href=\"/visit/{0}\"><img src=\"/crop/{0}\" alt=\"\"><span>{1}<br><small>{2}</small></span></a>", esc(&r.id), esc(&answer_text(r)), r.arrival.with_timezone(&Helsinki).format("%-d.%-m. %H.%M")))
            .collect()
    };
    let (line, banner) = status(app).await;
    let menu = {
        let st = app.state.lock().await;
        menu_by_use(&menu_counts(st.index.values()))
    };
    let note = message.unwrap_or_default();
    let datalist = match app.state.lock().await.names.as_ref() {
        Some(list) => format!("<datalist id=lajit>{}</datalist>", list.keys().map(|n| format!("<option value=\"{}\">", esc(n))).collect::<String>()),
        None => String::new(),
    };
    let main = match v {
        None => format!("{}<p class=done>Kaikki havainnot tunnistettu. 🎉</p>", if note.is_empty() { String::new() } else { format!("<div class=notice>{note}</div>") }),
        Some(v) => {
            let when = v.arrival.with_timezone(&Helsinki).format("%-d.%-m. klo %H.%M.%S");
            let stay = v.departure.map(|d| format!(", {} s", (d - v.arrival).num_seconds())).unwrap_or_default();
            let buttons: String = menu
                .iter()
                .enumerate()
                .map(|(i, (fi, _))| {
                    let key = if i < 9 { format!("<kbd aria-hidden=true>{}</kbd>", i + 1) } else { String::new() };
                    let cur = if v.answer_name() == Some(*fi) { " class=cur aria-pressed=true" } else { "" };
                    format!("<button name=answer value=\"sp:{fi}\" data-key=\"{}\"{cur}>{key}{fi}</button>", if i < 9 { (i + 1).to_string() } else { String::new() })
                })
                .collect();
            format!(
                r#"{back}<div class=visit>
  <img class=crop src="/crop/{id}" alt="Lintu ruokinnalla, {when}">
  <form method=post action="/identify/{id}">{from_field}
    <p class=meta>{when}{stay}{current}</p>
    <div class=notice>{msg}</div>
    <div class="recent mini">{recent}</div>
    {suggest}
    <div class=special>
      <button name=answer value=not_a_bird data-key=x class=neg><kbd aria-hidden=true>x</kbd>Ei lintu</button>
      <button name=answer value=unidentifiable data-key=u class=neg><kbd aria-hidden=true>u</kbd>Ei tunnistettava</button>
    </div>
    <div class=species>{buttons}</div>
    {field_note}<div class=other id=muu><input name=text list=lajit placeholder="Muu laji…" aria-label="Muu laji" autocomplete=off value="{typed}"><button name=answer value=text>Tallenna</button></div>{datalist}
  </form>
</div>"#,
                id = esc(&v.id),
                // only a visit that already has an answer shows it; an unanswered one is just new
                current = if v.identification.is_some() { format!(" · nykyinen vastaus: <b>{}</b>", esc(&answer_text(v))) } else { String::new() },
                msg = if ctx.typed.is_some() { String::new() } else { note.clone() },
                field_note = if ctx.typed.is_some() { format!("<p class=\"notice fieldnote\">{note}</p>") } else { String::new() },
                typed = esc(ctx.typed.as_deref().unwrap_or("")),
                back = match ctx.from.as_deref() {
                    Some(f) => format!("<a class=back href=\"{}\">← {}</a>", esc(f), if f.starts_with("/kuvat") { "Kuvat" } else { "Ryhmät" }),
                    None => String::new(),
                },
                from_field = ctx.from.as_deref().map(|f| format!("<input type=hidden name=from value=\"{}\">", esc(f))).unwrap_or_default(),
                recent = recent,
                datalist = datalist,
                suggest = suggestion_html(v),
            )
        }
    };
    let active = match ctx.from.as_deref() {
        Some(f) if f.starts_with("/kuvat") => "/kuvat",
        Some(_) => "/ryhmat",
        None => "/",
    };
    let skip = if v.is_some() { "<a class=skip href=\"#muu\">Muu laji</a>" } else { "" };
    shell("tunnistus", &line, &format!("{skip}{banner}{main}<h2 class=sub>Viimeisimmät vastaukset</h2><div class=\"recent full\">{recent}</div>"), active)
}

// ---------- grouped by bird, bulk ----------

#[derive(Deserialize)]
struct GroupQuery {
    tab: Option<String>,
    more: Option<String>,
    msg: Option<String>,
    saved: Option<String>,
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
    if identified {
        groups.sort_by_key(|(_, vs)| std::cmp::Reverse(vs.len()));
    } else {
        // the hint promises "varmimmat ensin": the group the model is surest about first, then the bigger one
        let best = |vs: &Vec<(Visit, f64)>| vs.iter().map(|(_, p)| *p).fold(0.0, f64::max);
        groups.sort_by(|(_, a), (_, b)| best(b).total_cmp(&best(a)).then(b.len().cmp(&a.len())));
    }

    let back = format!("/ryhmat?tab={tab}");
    // every group offers the 24 menu birds as a dropdown; the free-text box autocompletes from the whole Finnish list
    let menu = menu_by_use(&menu_counts(app.state.lock().await.index.values()));
    let pick: String = menu.iter().map(|(fi, _)| format!("<option value=\"{0}\">{0}</option>", esc(fi))).collect();
    let datalist: String = match app.state.lock().await.names.as_ref() {
        Some(list) => format!("<datalist id=lajit>{}</datalist>", list.keys().map(|n| format!("<option value=\"{}\">", esc(n))).collect::<String>()),
        None => String::new(),
    };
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
                        let time = v.arrival.with_timezone(&Helsinki).format("%-d.%-m. %H.%M").to_string();
                        match v.suggestion.as_ref().and_then(|s| s.guesses.first()).filter(|g| g.finnish != *name) {
                            Some(g) => ("", format!("{time}<br><span class=unsure>malli: {} {}</span>", esc(&g.finnish), pct(g.p))),
                            None => ("", time),
                        }
                    } else {
                        let tier = if *p >= 0.5 { "hi" } else if *p >= 0.3 { "mid" } else { "lo" };
                        (if *p >= PRETICK { " checked" } else { "" }, if v.suggestion.is_some() { format!("<span class=\"pc {tier}\">{}</span>", pct(*p)) } else { "–".into() })
                    };
                    format!(
                        "<div class=thumb><label><input type=checkbox name=id value=\"{id}\"{checked}><img src=\"/crop/{id}\" loading=lazy alt=\"Lintu {when}\"><span>{label}</span></label><a href=\"/visit/{id}?from={from}\" title=\"avaa\" aria-label=\"Avaa lintu {when}\">↗</a></div>",
                        id = esc(&v.id),
                        from = url_enc(&back),
                        when = v.arrival.with_timezone(&Helsinki).format("%-d.%-m. %H.%M")
                    )
                })
                .collect();
            let more = if shown < vs.len() {
                format!(" <a class=more href=\"/ryhmat?tab={tab}&more={}#g-{}\">näytä kaikki {} kpl</a>", url_enc(name), url_enc(name), vs.len())
            } else {
                String::new()
            };
            let is_species = !identified && !["ei lintu", "ei ehdotusta"].contains(&name.as_str());
            // a one-bird group needs no "select all"; a cut-off group says it only covers the shown ones (C5, C6)
            let toggle = match (vs.len(), shown < vs.len()) {
                (1, _) => String::new(),
                (_, true) => format!(" <label class=all><input type=checkbox class=toggle> valitse näkyvät ({shown})</label>"),
                _ => " <label class=all><input type=checkbox class=toggle> valitse kaikki</label>".into(),
            };
            let primary = if is_species { format!("<button name=answer value=\"sp:{n}\" class=primary>{n}</button>", n = esc(name)) } else { String::new() };
            format!(
                r#"<form method=post action="/bulk" class=group id="g-{anchor}">
  <input type=hidden name=back value="{back}">
  <div class=gh><h2>{title} <span class=count>{count}</span></h2>{more}{toggle}</div>
  <div class=thumbs>{thumbs}</div>
  <div class=actions>Merkitse valitut <span class=picked aria-live=polite></span>: {primary}
    <button name=answer value=not_a_bird class=neg>Ei lintu</button><button name=answer value=unidentifiable class=neg>Ei tunnistettava</button>
    <select name=pick aria-label="Valitse laji"><option value="">valitse laji…</option>{pick}</select><button name=answer value=pick>Merkitse</button>
    <input name=text list=lajit placeholder="muu laji…" aria-label="Muu laji" autocomplete=off><button name=answer value=text>Tallenna</button>
  </div>
</form>"#,
                anchor = url_enc(name),
                pick = pick,
                title = esc(name),
                count = vs.len(),
                back = esc(&back),
            )
        })
        .collect();
    let (line, banner) = status(&app).await;
    // `msg` comes from the URL: always escaped, never markup
    let msg = q.msg.map(|m| format!("<p class=\"hint{}\" role=status>{}</p>", if m.starts_with("Ei tallennettu") || m.contains("epäonnistui") { " err" } else { "" }, esc(&m))).unwrap_or_default();
    let tabs = format!(
        "<nav class=tabs aria-label=\"Ryhmät\"><a href=\"/ryhmat?tab=uudet\"{}>Tunnistamattomat ({n_new})</a><a href=\"/ryhmat?tab=tunnistetut\"{}>Tunnistetut ({n_done})</a></nav>",
        if identified { "" } else { " class=on aria-current=page" },
        if identified { " class=on aria-current=page" } else { "" }
    );
    let hint = if identified { "Ryhmitelty oman vastauksen mukaan. Valitse väärät ja korjaa ne kerralla." } else { "Ryhmitelty mallin parhaan arvauksen mukaan, varmimmat ensin. Yli 50 %:n arvaukset on valittu valmiiksi." };
    let saved = match q.saved.as_deref() {
        Some(id) => app.state.lock().await.index.get(id).map(|v| format!("<div class=notice>{}</div>", saved_note(v))).unwrap_or_default(),
        None => String::new(),
    };
    let empty = if groups.is_empty() { "<p class=done>Ei mitään tässä.</p>" } else { "" };
    shell("ryhmät", &line, &format!("{banner}{tabs}<p class=meta>{hint}</p>{msg}{saved}{empty}{datalist}{body}"), "/ryhmat")
}

/// Applies one answer to every ticked crop of a group. The form repeats `id`, so it is parsed by hand.
async fn bulk(State(app): State<Shared>, body: Bytes) -> Response {
    let (mut ids, mut value, mut text, mut back, mut pick) = (Vec::new(), String::new(), None, "/ryhmat".to_string(), String::new());
    for (k, v) in form_urlencoded::parse(&body) {
        match k.as_ref() {
            "id" => ids.push(v.into_owned()),
            "answer" => value = v.into_owned(),
            "text" => text = Some(v.into_owned()),
            "pick" => pick = v.into_owned(),
            "back" if v.starts_with("/ryhmat") => back = v.into_owned(), // only ever back to this page
            _ => {}
        }
    }
    let sep = if back.contains('?') { '&' } else { '?' };
    let to = |m: &str| Redirect::to(&format!("{back}{sep}msg={}", url_enc(m))).into_response();
    if ids.is_empty() {
        return to("Mitään ei ollut valittuna.");
    }
    if !app.state.lock().await.nas_ok {
        return to("Ei tallennettu: NAS ei vastaa.");
    }
    if value == "pick" {
        // the value comes from the request: resolve() only accepts menu birds and names on BirdLife's list
        if pick.is_empty() {
            return to("Valitse laji pudotusvalikosta.");
        }
        value = format!("sp:{pick}");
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
        if ok == 0 && !failed.is_empty() {
            break;
        }
    }
    let msg = match (ok, failed.first()) {
        (_, None) => format!("Tallennettu {ok} kpl."),
        (0, Some(e)) => format!("Ei tallennettu: {e}"),
        (_, Some(e)) => format!("Tallennettu {ok} kpl, {} epäonnistui: {e}", failed.len()),
    };
    to(&msg)
}

// ---------- statistics ----------

/// Visits (rejected detections excluded) per answer, newest-first counts within `since`.
fn counts_since<'a>(visits: impl Iterator<Item = &'a Visit>, since: chrono::DateTime<Utc>) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for v in visits.filter(|v| v.arrival >= since) {
        if let Some(sp) = v.species_field() {
            *out.entry(sp).or_default() += 1;
        }
    }
    out
}

fn bar(n: usize, max: usize) -> String {
    format!("<span class=bar aria-hidden=true style=\"width:{}%\"></span>", if max == 0 { 0 } else { (n * 100).div_ceil(max) })
}

async fn stats(State(app): State<Shared>) -> Html<String> {
    let visits: Vec<Visit> = app.state.lock().await.index.values().cloned().collect();
    let now = Utc::now();
    let local_midnight = now.with_timezone(&Helsinki).date_naive().and_hms_opt(0, 0, 0).unwrap().and_local_timezone(Helsinki).unwrap().with_timezone(&Utc);
    let (today, week, month) = (
        counts_since(visits.iter(), local_midnight),
        counts_since(visits.iter(), now - chrono::Duration::days(7)),
        counts_since(visits.iter(), now - chrono::Duration::days(30)),
    );
    let total = |m: &BTreeMap<String, usize>| m.values().sum::<usize>();
    let waiting = visits.iter().filter(|v| v.identification.is_none()).count();
    let oldest = visits.iter().filter(|v| v.identification.is_none()).map(|v| v.arrival).min();
    let prev_week = counts_since(visits.iter().filter(|v| v.arrival < now - chrono::Duration::days(7)), now - chrono::Duration::days(14));
    let trend = |sp: &str, week: usize| -> &'static str {
        let prev = prev_week.get(sp).copied().unwrap_or(0);
        if ["tuntematon", "ei tunnistettava"].contains(&sp) {
            ""
        } else if week >= 3 && week * 2 >= prev * 3 && week > prev {
            " <span class=up aria-label=\"enemmän kuin edellisellä viikolla\">↑</span>"
        } else if prev >= 3 && week * 3 <= prev * 2 {
            " <span class=down aria-label=\"vähemmän kuin edellisellä viikolla\">↓</span>"
        } else {
            ""
        }
    };
    let today_iso = now.with_timezone(&Helsinki).format("%Y-%m-%d");
    let oldest = match oldest {
        Some(t) if waiting > 0 => format!(" · vanhin {}", t.with_timezone(&Helsinki).format("%-d.%-m. %H.%M")),
        _ => String::new(),
    };
    let tiles = format!(
        "<div class=tiles><a class=tile href=\"/kuvat?paiva={today_iso}\"><b>{}</b><span>käyntiä tänään →</span></a><div class=tile><b>{}</b><span>käyntiä 7 pv</span></div><div class=tile><b>{}</b><span>käyntiä 30 pv</span></div><div class=tile><b>{}</b><span>lajia 30 pv</span></div><a class=\"tile wait\" href=\"/\"><b>{waiting}</b><span>odottaa tunnistusta{oldest} →</span></a></div>",
        total(&today),
        total(&week),
        total(&month),
        month.keys().filter(|k| !["tuntematon", "ei tunnistettava"].contains(&k.as_str())).count(),
    );
    let mut species: Vec<(&String, &usize)> = month.iter().collect();
    species.sort_by(|a, b| b.1.cmp(a.1));
    let max = species.first().map_or(0, |s| *s.1);
    let rows: String = species
        .iter()
        .map(|(sp, n)| {
            let last = visits.iter().filter(|v| v.species_field().as_deref() == Some(sp.as_str())).map(|v| v.arrival).max();
            format!(
                "<tr><td><a href=\"/kuvat?laji={}\">{}</a><span class=last>{}</span></td><td class=\"n{}\">{}</td><td class=n>{}</td><td class=n>{n}</td><td>{}</td><td class=when>{}</td></tr>",
                url_enc(sp),
                esc(sp),
                last.map(|t| t.with_timezone(&Helsinki).format("viimeksi %-d.%-m. %H.%M").to_string()).unwrap_or_default(),
                if today.get(*sp).copied().unwrap_or(0) > 0 { " today" } else { "" },
                today.get(*sp).copied().unwrap_or(0),
                format!("{}{}", week.get(*sp).copied().unwrap_or(0), trend(sp, week.get(*sp).copied().unwrap_or(0))),
                bar(**n, max),
                last.map(|t| t.with_timezone(&Helsinki).format("%-d.%-m. %H.%M").to_string()).unwrap_or_default()
            )
        })
        .collect();
    // per day, last 14 days, and per hour of day, last 30 days (all visits)
    let mut days: BTreeMap<String, usize> = BTreeMap::new();
    let mut hours = [0usize; 24];
    let mut hours_today = [0usize; 24];
    let today_local = now.with_timezone(&Helsinki).date_naive();
    for v in visits.iter().filter(|v| v.species_field().is_some()) {
        let local = v.arrival.with_timezone(&Helsinki);
        if (today_local - local.date_naive()).num_days() < 14 {
            *days.entry(local.format("%Y-%m-%d").to_string()).or_default() += 1;
        }
        if v.arrival >= now - chrono::Duration::days(30) {
            hours[chrono::Timelike::hour(&local) as usize] += 1;
        }
        if local.date_naive() == today_local {
            hours_today[chrono::Timelike::hour(&local) as usize] += 1;
        }
    }
    let dmax = days.values().copied().max().unwrap_or(0);
    let weather = crate::weather::days(&app.state.lock().await.weather);
    // "−6…−2° · 1,2 mm · lunta 12 cm": FMI Porvoo, the day's lowest and highest temperature, its rain and latest snow depth
    let num = |x: f64, digits: usize| format!("{x:.digits$}").replace('-', "−").replace('.', ",");
    let sky = |d: &str| -> String {
        let Some(w) = d.parse().ok().and_then(|d: chrono::NaiveDate| weather.get(&d)) else { return String::new() };
        let t = match (w.t_min, w.t_max) {
            (Some(lo), Some(hi)) if num(lo, 0) == num(hi, 0) => format!("{}°", num(lo, 0)),
            (Some(lo), Some(hi)) => format!("{}…{}°", num(lo, 0), num(hi, 0)),
            _ => String::new(),
        };
        let rain = match w.rain {
            Some(r) if r >= 0.05 => format!("{}{} mm", if t.is_empty() { "" } else { " · " }, num(r, 1)),
            _ => String::new(),
        };
        let snow = match w.snow {
            Some(s) if s >= 0.5 => format!("{}<span class=snow>lunta {} cm</span>", if t.is_empty() && rain.is_empty() { "" } else { "<span class=dot> · </span>" }, num(s, 0)),
            _ => String::new(),
        };
        t + &rain + &snow
    };
    let day_rows: String = days
        .iter()
        .rev()
        .map(|(d, n)| {
            let so_far = if *d == today_local.format("%Y-%m-%d").to_string() { " <span class=sofar>tähän asti</span>" } else { "" };
            format!("<tr><td><a href=\"/kuvat?paiva={d}\">{}.{}.</a>{so_far}</td><td class=n>{n}</td><td>{}</td><td class=sky>{}</td></tr>", d[8..].trim_start_matches('0'), d[5..7].trim_start_matches('0'), bar(*n, dmax), sky(d))
        })
        .collect();
    let hmax = hours.iter().copied().max().unwrap_or(0);
    let hour_rows: String = hours
        .iter()
        .zip(hours_today)
        .enumerate()
        .filter(|(_, (n, t))| **n > 0 || *t > 0)
        .map(|(h, (n, t))| format!("<tr><td>klo {h:02}</td><td class=\"n{}\">{t}</td><td class=n>{n}</td><td>{}</td></tr>", if t > 0 { " today" } else { "" }, bar(*n, hmax)))
        .collect();
    // the day's shape at a glance: every hour from the first to the last with visits, empty ones included
    let span = hours.iter().position(|n| *n > 0).zip(hours.iter().rposition(|n| *n > 0));
    let hour_chart = match span {
        Some((first, last)) => format!(
            "<div class=hbars role=img aria-label=\"Käynnit tunneittain klo {first:02}–{last:02}\">{}</div><div class=hbars-x aria-hidden=true><span>{first:02}</span><span>{last:02}</span></div>",
            (first..=last).map(|h| format!("<i style=\"height:{}%\" title=\"klo {h:02}: {}\"></i>", if hmax == 0 { 0 } else { hours[h] * 100 / hmax }, hours[h])).collect::<String>()
        ),
        None => String::new(),
    };
    let model = {
        let st = app.state.lock().await;
        model_card(st.live.as_ref().map_or(crate::train::INAT, |h| &h.name), &st.runs)
    };
    let (line, banner) = status(&app).await;
    shell(
        "tilastot",
        &line,
        &format!(
            r#"{banner}{tiles}
<div class=card><h2>Lajit, 30 päivää</h2><table class="t tight"><thead><tr><th scope=col>Laji</th><th scope=col class=n>Tänään</th><th scope=col class=n>7 pv</th><th scope=col class=n>30 pv</th><th></th><th scope=col class=when>Viimeksi</th></tr></thead><tbody>{rows}</tbody></table></div>
<div class=card><h2>Käynnit päivittäin, 14 päivää</h2><table class="t tight"><thead><tr><th scope=col>Päivä</th><th scope=col class=n>Käynnit</th><th></th><th scope=col>Sää</th></tr></thead><tbody>{day_rows}</tbody></table><p class=sofar>Sää: Ilmatieteen laitos, Porvoo Harabacka. Kameran rajaus muuttui 13., 15. ja 21.12., joten käyntejä ei voi verrata sään yli niiden välillä.</p></div>
<div class=card><h2>Käynnit kellonajan mukaan, 30 päivää</h2>{hour_chart}<table class="t tight"><thead><tr><th scope=col>Tunti</th><th scope=col class=n>Tänään</th><th scope=col class=n>30 pv</th><th></th></tr></thead><tbody>{hour_rows}</tbody></table></div>
{model}"#
        ),
        "/tilastot",
    )
}

/// The nightly training: which model suggests now, and how each candidate scored, newest night first.
fn model_card(live: &str, runs: &[crate::train::Run]) -> String {
    // headline: how the model in use did the last time it was measured, and on how many answers
    let latest = runs.iter().rev().find_map(|r| r.scores.iter().find(|s| s.model == live && s.per_species.is_some()).map(|s| (r, s)));
    let headline = match latest {
        Some((r, s)) => {
            // the weakest species, so rare misses are not hidden in the average (species with 5+ answers all right are left out)
            let mut weak: Vec<&(String, usize, usize)> = s.species.iter().filter(|(_, n, h)| !(*n >= 5 && h == n)).collect();
            weak.sort_by(|a, b| (a.2 as f64 / a.1 as f64).total_cmp(&(b.2 as f64 / b.1 as f64)).then(b.1.cmp(&a.1)));
            let weak: Vec<String> = weak.iter().take(3).map(|(sp, n, h)| format!("{} {h}/{n}", esc(sp))).collect();
            format!(
                "<p class=headline><b>Viimeksi mitattu {}:</b> {} lajeista oikein ensimmäisenä, {} vastausta testattu.{}</p>",
                r.at.with_timezone(&Helsinki).format("%-d.%-m."),
                s.per_species.map_or("–".into(), pct),
                r.tested,
                if weak.is_empty() { String::new() } else { format!(" Heikoimmat: {}.", weak.join(", ")) }
            )
        }
        None => String::new(),
    };
    let rows: String = runs
        .iter()
        .rev()
        .take(14)
        .map(|r| {
            let scores: String = r
                .scores
                .iter()
                .map(|s| {
                    let t = format!("{} {} · {} / {}", esc(&s.model), s.per_species.map_or("–".into(), pct), pct(s.top1), pct(s.top3));
                    if s.model == r.chosen { format!("<b>{t}</b><br>") } else { format!("{t}<br>") }
                })
                .collect();
            let scores = match (scores.is_empty(), r.tested) {
                (false, _) => scores,
                (true, 0) => "ei uusia vastauksia, malli ennallaan".into(),
                (true, _) => "vain yksi laji uusissa vastauksissa, ei vertailua, malli ennallaan".into(),
            };
            // one bar per night for the chosen model's per-species score; dimmed when tested on few answers
            let chosen_bar = r.scores.iter().find(|s| s.model == r.chosen).and_then(|s| s.per_species).map_or(String::new(), |p| {
                format!("<div class=\"nightbar{}\">{}</div>", if r.tested < 20 { " few" } else { "" }, bar((p * 100.0).round() as usize, 100))
            });
            format!(
                "<tr><td>{}<br><span class=meta>{} / {}</span></td><td>{scores}{chosen_bar}</td></tr>",
                r.at.with_timezone(&Helsinki).format("%-d.%-m."),
                r.tested,
                r.answers
            )
        })
        .collect();
    let rows = if rows.is_empty() { "<tr><td colspan=2>Ei vielä opetettu: ensimmäinen kierros ajetaan klo 3 jälkeen.</td></tr>".into() } else { rows };
    format!(
        r#"<div class=card><h2>Tunnistusmalli</h2><p>Ehdotukset tekee nyt <b>{}</b>. Joka yö opetetaan uusi malli kaikilla vastauksilla. Se otetaan käyttöön, jos se tunnistaa lajit keskimäärin vähintään yhtä hyvin kuin nykyinen niissä vastauksissa, joita nykyinen ei ole vielä nähnyt.</p>
{headline}<details class=meta><summary>Miten taulukko luetaan</summary>Yön alla: testatut / kaikki vastaukset. Prosentit: oikein ensimmäisenä lajien keskiarvona (harvinainen laji painaa yhtä paljon kuin yleinen; tällä valitaan) · kaikista vastauksista / kolmen ehdotuksen joukossa. Lihavoitu malli valittiin.</details>
<table class=t><thead><tr><th scope=col>Yö</th><th scope=col>Mallit</th></tr></thead><tbody>{rows}</tbody></table></div>"#,
        esc(live),
        headline = headline
    )
}

// ---------- gallery ----------

#[derive(Deserialize)]
struct GalleryQuery {
    laji: Option<String>,
    paiva: Option<String>,
    sivu: Option<usize>,
    saved: Option<String>,
}

const PAGE: usize = 48;

async fn gallery(State(app): State<Shared>, Query(q): Query<GalleryQuery>) -> Html<String> {
    let laji = q.laji.filter(|s| !s.is_empty());
    let paiva = q.paiva.filter(|s| !s.is_empty());
    let (mut shown, choices): (Vec<Visit>, Vec<(String, usize)>) = {
        let st = app.state.lock().await;
        let mut tally: BTreeMap<String, usize> = BTreeMap::new();
        st.index.values().for_each(|v| *tally.entry(answer_text(v)).or_default() += 1);
        let mut choices: Vec<(String, usize)> = tally.into_iter().collect();
        choices.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let shown = st
            .index
            .values()
            .filter(|v| laji.as_deref().is_none_or(|l| answer_text(v) == l))
            .filter(|v| paiva.as_deref().is_none_or(|d| v.arrival.with_timezone(&Helsinki).format("%Y-%m-%d").to_string() == d))
            .cloned()
            .collect();
        (shown, choices)
    };
    shown.sort_by_key(|v| std::cmp::Reverse(v.arrival));
    let count = shown.len();
    let page = q.sivu.unwrap_or(0).min(count.saturating_sub(1) / PAGE);
    // tiles open the bird with a way back to exactly this page of the gallery
    let here = url_enc(&format!("/kuvat?laji={}&paiva={}&sivu={page}", url_enc(laji.as_deref().unwrap_or("")), url_enc(paiva.as_deref().unwrap_or(""))));
    let tiles: String = shown
        .iter()
        .skip(page * PAGE)
        .take(PAGE)
        .map(|v| {
            format!(
                "<a href=\"/visit/{id}?from={from}\"><img src=\"/crop/{id}\" loading=lazy alt=\"\"><b>{}</b> <span>{}</span></a>",
                esc(&answer_text(v)),
                v.arrival.with_timezone(&Helsinki).format("%-d.%-m. %H.%M"),
                id = esc(&v.id),
                from = here
            )
        })
        .collect();
    let options: String = choices
        .iter()
        .map(|(c, n)| format!("<option value=\"{0}\"{1}>{0} ({n})</option>", esc(c), if laji.as_deref() == Some(c.as_str()) { " selected" } else { "" }))
        .collect();
    let link = |p: usize| format!("/kuvat?laji={}&paiva={}&sivu={p}", url_enc(laji.as_deref().unwrap_or("")), url_enc(paiva.as_deref().unwrap_or("")));
    let pages = count.div_ceil(PAGE).max(1);
    let pager = format!(
        "<nav class=pager aria-label=\"Sivutus\">{}<span>sivu {} / {pages} · {count} kuvaa</span>{}</nav>",
        if page > 0 { format!("<a href=\"{}\"><span aria-hidden=true>←</span> uudemmat</a>", link(page - 1)) } else { String::new() },
        page + 1,
        if page + 1 < pages { format!("<a href=\"{}\">vanhemmat <span aria-hidden=true>→</span></a>", link(page + 1)) } else { String::new() }
    );
    let saved = match q.saved.as_deref() {
        Some(id) => app.state.lock().await.index.get(id).map(|v| format!("<div class=notice>{}</div>", saved_note(v))).unwrap_or_default(),
        None => String::new(),
    };
    let body = if count == 0 { "<p class=done>Ei kuvia tällä valinnalla.</p>".to_string() } else { format!("{pager}<div class=gal>{tiles}</div>{pager}") };
    let (line, banner) = status(&app).await;
    shell(
        "kuvat",
        &line,
        &format!(
            r#"{banner}<form class=filters method=get action="/kuvat"><select name=laji aria-label="Laji"><option value="">kaikki lajit</option>{options}</select><input type=date name=paiva aria-label="Päivä" value="{}"><button>Näytä</button><a href="/kuvat">tyhjennä</a></form>
{saved}{body}"#,
            esc(paiva.as_deref().unwrap_or(""))
        ),
        "/kuvat",
    )
}

// ---------- layout ----------

fn shell(title: &str, status_line: &str, body: &str, active: &str) -> Html<String> {
    let nav: String = [("/", "Yksi kerrallaan"), ("/ryhmat", "Ryhmät"), ("/tilastot", "Tilastot"), ("/kuvat", "Kuvat")]
        .iter()
        .map(|(href, name)| format!("<a href=\"{href}\"{}>{name}</a>", if *href == active { " class=on aria-current=page" } else { "" }))
        .collect();
    Html(format!(
        r#"<!doctype html><html lang=fi><head><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1">
<title>Lintulauta – {title}</title>
<style>
body{{font:15px/1.4 system-ui,sans-serif;margin:0;background:#f4f4f2;color:#191919}}
a{{color:#1b5fb0;text-decoration:none}} a:hover{{text-decoration:underline}} main h3{{font-size:17px;margin:20px 0 0}}
header{{padding:10px 16px;background:#fff;border-bottom:1px solid #e3e3e0;display:flex;flex-wrap:wrap;justify-content:space-between;gap:4px 16px;align-items:center}}
header nav{{display:flex;flex-wrap:wrap;gap:4px 14px}} header nav a{{color:#666;text-decoration:none;white-space:nowrap;padding-bottom:4px}} header nav a.on{{color:#191919;font-weight:600;box-shadow:inset 0 -3px 0 #257de0}}
header>span{{color:#191919;font-weight:600;white-space:nowrap;font-variant-numeric:tabular-nums}}
main{{padding:16px;max-width:1100px;margin:auto}}
.warn{{background:#fff3e0;border:1px solid #b26b00;color:#7a4a00;padding:8px 12px;border-radius:8px;margin-bottom:12px}}
.visit{{display:grid;grid-template-columns:minmax(240px,420px) 1fr;gap:20px;align-items:start}}
@media (max-width:700px){{.visit{{grid-template-columns:1fr}}}} .visit>*{{min-width:0}}
.crop{{width:100%;border-radius:10px;background:#ddd}}
@media (max-width:700px){{.crop{{max-height:42vh;max-height:42dvh;object-fit:contain;background:none}}}}
.primary{{font-weight:600}} .pc.hi{{color:#191919;font-weight:600}} .pc.lo{{color:#8a5200}} .pc{{font-variant-numeric:tabular-nums}}
.up{{color:#1e6b34;font-weight:700}} .down{{color:#a3322a;font-weight:700}} .headline{{margin:0 0 8px}}
.nightbar{{max-width:120px;margin-top:4px}} .nightbar.few .bar{{opacity:.4}}
.hbars{{display:flex;align-items:flex-end;gap:3px;height:80px;border-bottom:1px solid #e3e3e0;margin-bottom:2px}} .hbars i{{flex:1;background:#257de0;border-radius:3px 3px 0 0;min-height:1px}}
.hbars-x{{display:flex;justify-content:space-between;color:#666;font-size:12px;margin-bottom:8px}}
.back{{display:inline-flex;align-items:center;min-height:44px;margin-bottom:6px}} .fieldnote{{margin:10px 0 0}}
.skip{{position:absolute;left:-9999px;top:8px}} .skip:focus{{left:16px;background:#fff;border:1px solid #257de0;border-radius:8px;padding:8px 12px;z-index:3}}
.recent small{{color:#666}} .recent.mini{{display:none}}
.hint[role=status]{{position:sticky;top:0;z-index:2;cursor:pointer}}
button:disabled{{opacity:.45;cursor:default}}
.species{{display:grid;grid-template-columns:repeat(auto-fill,minmax(140px,1fr));gap:6px}} .species .cur{{background:#e8f1fc;border-color:#257de0;font-weight:600}} .neg{{background:#eceae4;border-style:dashed;border-color:#6b6b67}} .ok{{color:#1e6b34;font-weight:600}} .err{{color:#7a4a00}} .notice:has(.err),.hint.err{{background:#fff3e0;color:#7a4a00}} .sofar{{color:#666;font-size:13px}} .picked{{color:#191919;font-weight:600}} a.more{{font-size:15px;font-weight:400;display:inline-flex;align-items:center;min-height:44px}} .sub{{font-size:17px;margin:20px 0 0}} .sr{{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%);white-space:nowrap}} .tile{{color:inherit}} a.tile:hover{{text-decoration:none}}
button{{font:inherit;padding:8px 10px;border:1px solid #8c8c88;border-radius:8px;background:#fff;cursor:pointer;text-align:left}}
@media (hover:hover){{button:hover{{border-color:#257de0}}}}
kbd{{font:11px monospace;color:#666;border:1px solid #ddd;border-radius:4px;padding:0 4px;margin-right:6px}}
@media (hover:none) and (pointer:coarse){{kbd{{display:none}}}}
button:focus-visible,input:focus-visible,a:focus-visible{{outline:2px solid #257de0;outline-offset:2px}}
@media (pointer:coarse){{.species{{gap:10px}} .special{{gap:10px}} .thumb a{{min-width:44px;height:44px;right:0;top:0}} button,.tabs a,.pager a,.filters select,.filters input,.actions select{{min-height:44px;box-sizing:border-box}} .tabs a{{display:inline-flex;align-items:center}} .pager a{{display:inline-flex;align-items:center;padding:0 14px;border:1px solid #767672;border-radius:8px;background:#fff}} header nav a{{padding:8px 0}}}}
.special,.other{{display:flex;gap:6px;margin-top:10px}} .special{{margin-bottom:16px}} .special button{{flex:1;background:#eceae4;border-style:dashed;border-color:#6b6b67}} button:active,.special button:active{{background:#e8f1fc;border-color:#257de0}} input[name=text]{{flex:1;min-width:140px;min-height:44px;box-sizing:border-box;font:inherit;font-size:16px;padding:8px;border:1px solid #767672;border-radius:8px}}
.suggest{{margin:0 0 12px;display:flex;flex-wrap:wrap;gap:6px;align-items:center;color:#666}}
.top{{border:2px solid #257de0;font-weight:600}} @media (max-width:700px){{.suggest [data-accept]{{flex:1 0 100%;min-height:56px;font-size:17px;text-align:center}}}} .p{{color:#666;font-weight:400}} .unsure{{color:#8a5200;font-size:13px}}
.meta{{color:#666;margin:0 0 10px}} .hint{{background:#e8f1fc;padding:8px;border-radius:8px}}
.notice{{min-height:44px;margin:0 0 8px;display:flex;align-items:center;flex-wrap:wrap;gap:4px 8px;background:#e8f1fc;border-radius:8px;padding:0 10px}} .notice:empty{{display:none}}
.notice a.fix{{display:inline-flex;align-items:center;min-height:44px;box-sizing:border-box;padding:0 14px;border:1px solid #257de0;border-radius:8px;background:#fff;color:#1b5fb0;text-decoration:none;font-weight:600}} .done{{font-size:20px}}
.recent{{display:flex;gap:8px;overflow-x:auto;margin-top:24px;padding-top:12px;border-top:1px solid #e3e3e0}}
.recent a{{text-decoration:none;color:#191919;font-size:12px;text-align:center;width:90px;flex:none}}
.recent img{{width:90px;height:90px;object-fit:cover;border-radius:8px;display:block}}
.tabs{{display:flex;gap:8px;margin-bottom:10px}} .tabs a{{padding:6px 12px;border-radius:999px;border:1px solid #767672;color:#191919;text-decoration:none;background:#fff}} .tabs a.on{{border-color:#257de0;font-weight:600}}
.group{{background:#fff;border:1px solid #e3e3e0;border-radius:10px;padding:12px 14px;margin:0 0 14px}}
.gh{{display:flex;flex-wrap:wrap;gap:4px 10px;align-items:center;margin:0 0 10px}} .group h2{{font-size:17px;margin:0}} .count{{color:#666;font-weight:400}} .all{{margin-left:auto;font-size:15px;font-weight:400;color:#666;display:flex;align-items:center;gap:6px;min-height:44px;padding-left:12px;cursor:pointer}} .all input{{width:22px;height:22px;margin:0}}
.thumbs{{display:grid;grid-template-columns:repeat(auto-fill,minmax(96px,1fr));gap:8px}}
.thumb label{{display:block;cursor:pointer}} .thumb{{position:relative;font-size:12px;color:#666;text-align:center;cursor:pointer}}
.thumb input{{position:absolute;left:5px;top:5px;width:24px;height:24px;margin:0}}
.thumb img{{width:100%;aspect-ratio:1;object-fit:cover;border-radius:8px;display:block;outline:3px solid transparent;outline-offset:-3px}}
.thumb input:checked ~ img{{outline-color:#257de0}}
.thumb a{{position:absolute;right:4px;top:4px;min-width:28px;height:28px;display:flex;align-items:center;justify-content:center;border-radius:6px;background:rgba(0,0,0,.6);color:#fff;text-decoration:none}}
.actions{{display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-top:10px;color:#666}} .actions select{{font:inherit;padding:8px 6px;border:1px solid #767672;border-radius:8px;background:#fff}}
.tiles{{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:10px;margin-bottom:14px}}
.tile{{background:#fff;border:1px solid #e3e3e0;border-radius:10px;padding:10px 14px}} .tile.wait{{color:inherit;text-decoration:none}} .tile.wait b{{color:#1b5fb0}} .tile b{{display:block;font-size:26px}} .tile span{{color:#666;font-size:13px}}
.card{{background:#fff;border:1px solid #e3e3e0;border-radius:10px;padding:12px 14px;margin-bottom:14px;overflow-x:auto}} .card h2{{font-size:17px;margin:0 0 8px}}
table.t{{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}} .t th,.t td{{text-align:left;padding:4px 6px;border-bottom:1px solid #eee}} .t th{{color:#666;font-weight:500;font-size:13px;white-space:nowrap}} .t td.n{{text-align:right}} .t td.today{{font-weight:700}} .t .last{{display:none}} details.meta summary{{cursor:pointer;color:#1b5fb0}} .t a{{color:#1b5fb0;text-decoration:none}} .t a:hover{{text-decoration:underline}} .t td:has(.bar){{width:40%}} .t td.sky{{white-space:nowrap;color:#666;font-size:13px}}
.bar{{display:inline-block;max-width:100%;height:10px;border-radius:0 4px 4px 0;background:#257de0;vertical-align:middle}}
.filters{{display:flex;flex-wrap:wrap;gap:8px;align-items:center;margin-bottom:12px}} .filters select,.filters input{{font:inherit;padding:6px;border:1px solid #767672;border-radius:8px}}
.gal{{display:grid;grid-template-columns:repeat(auto-fill,minmax(130px,1fr));gap:10px}} .gal a{{text-decoration:none;color:#191919;font-size:12px;text-align:center}} .gal b,.gal span{{display:block}} .gal img{{width:100%;aspect-ratio:1;object-fit:cover;border-radius:8px;display:block}} .gal span{{color:#666}}
.pager{{display:flex;flex-wrap:wrap;gap:12px;align-items:center;margin:12px 0}}
@media (min-width:701px){{table.tight{{width:auto;min-width:50%}} .tight td:has(.bar){{width:320px}}}}
@media (max-width:700px){{body{{font-size:16px}} .recent.mini{{display:flex;gap:6px;margin:0 0 10px;padding:0;border:0;overflow-x:auto;scroll-snap-type:x proximity}} .recent.mini a{{width:60px;font-size:11px;scroll-snap-align:start}} .recent.mini img{{width:60px;height:60px}} .recent.mini small{{display:none}} main:has(.recent.mini) .recent.full,main:has(.recent.mini) h2.sub{{display:none}} .suggest:has([data-accept]) > span:first-child{{display:none}}}}
@media (max-width:700px){{.group .actions{{position:sticky;bottom:0;z-index:1;background:#fff;margin:10px -14px 0;padding:8px 14px;border-top:1px solid #e3e3e0;border-radius:0 0 10px 10px}} header>span{{white-space:normal}} .tile.wait{{grid-column:1/-1}} .t .last{{display:block;font-size:12px;color:#666}} .filters{{flex-wrap:nowrap}} .filters select{{flex:1 1 0;min-width:0}} .filters input{{flex:1.35 1 0;min-width:0}} .t .when,.sky .dot{{display:none}} .sky .snow{{display:block}} .t th,.t td{{padding:4px}} .t td:has(.bar){{width:28%;min-width:60px}}}}
</style></head><body>
<header><nav aria-label="Sivut">{nav}</nav><span>{status_line}</span></header>
<main><h1 class=sr>{title}</h1>{body}</main>
<script>
if (/[?&]saved=/.test(location.search)) {{ const u = new URL(location); u.searchParams.delete("saved"); history.replaceState(null, "", u.pathname + u.search); }}
document.addEventListener("keydown", e => {{
  if (e.ctrlKey || e.metaKey || e.altKey || e.repeat) return;
  if (e.target.closest("input[name=text]")) {{
    // Enter in a text box saves that text, not the pre-selected suggestion
    if (e.key === "Enter") {{ e.preventDefault(); e.target.closest("form").querySelector('button[value="text"]').click(); }}
    return;
  }}
  if (e.target.closest("input")) return;
  if (e.target.closest("a,button,select,summary")) return; // Enter/space belong to the focused control
  const b = document.querySelector(`button[data-key="${{e.key}}"]`);
  if (b) {{ b.click(); }}
}});
document.querySelectorAll("form.group").forEach(f => f.addEventListener("submit", () => sessionStorage.setItem("ryhmat-y", scrollY)));
if (location.pathname === "/ryhmat" && sessionStorage.getItem("ryhmat-y")) {{ scrollTo(0, +sessionStorage.getItem("ryhmat-y")); sessionStorage.removeItem("ryhmat-y"); }}
document.querySelectorAll("form.group").forEach(f => {{
  // "N valittu", buttons off until something is ticked, and "valitse kaikki" showing all / some / none
  const sync = () => {{
    const all = [...f.querySelectorAll("input[name=id]")], n = all.filter(c => c.checked).length;
    const s = f.querySelector(".picked"); if (s) s.textContent = n ? `(${{n}} valittu)` : "(valitse ensin linnut)";
    f.querySelectorAll(".actions button").forEach(b => b.disabled = !n);
    const t = f.querySelector(".toggle"); if (t) {{ t.checked = n === all.length; t.indeterminate = n > 0 && n < all.length; }}
  }};
  f.addEventListener("change", sync); sync();
}});
document.querySelectorAll(".hint[role=status]").forEach(h => h.addEventListener("click", () => h.remove()));
const note = document.querySelector(".notice:not(:empty), .hint[role=status]");
if (note) {{ note.tabIndex = -1; note.style.outline = "none"; note.focus({{ preventScroll: true }}); }}
document.querySelectorAll(".toggle").forEach(t => t.addEventListener("change", () =>
  t.closest("form").querySelectorAll("input[name=id]").forEach(c => c.checked = t.checked)));
</script></body></html>"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_leave_out_rejected_and_old_visits() {
        let at = |s: &str| s.parse::<chrono::DateTime<Utc>>().unwrap();
        let mk = |id: &str, t: &str, a: Option<Answer>| {
            let mut v = Visit { id: id.into(), camera: "feeder".into(), arrival: at(t), departure: None, score: None, bbox: None, identification: None, history: vec![], suggestion: None };
            if let Some(a) = a {
                v.identify(a, Utc::now());
            }
            v
        };
        let vs = [
            mk("a", "2026-12-14T10:00:00Z", Some(Answer::Species { finnish: "talitiainen".into(), scientific: None })),
            mk("b", "2026-12-14T11:00:00Z", Some(Answer::NotABird)),
            mk("c", "2026-12-14T12:00:00Z", None),
            mk("d", "2026-12-01T12:00:00Z", Some(Answer::Species { finnish: "talitiainen".into(), scientific: None })),
        ];
        let c = counts_since(vs.iter(), at("2026-12-10T00:00:00Z"));
        assert_eq!(c.get("talitiainen"), Some(&1));
        assert_eq!(c.get("tuntematon"), Some(&1));
        assert_eq!(c.values().sum::<usize>(), 2, "the rejected detection is not a visit");
    }

    #[test]
    fn the_menu_follows_use_and_keeps_all_birds() {
        let counts: BTreeMap<String, usize> = [("mustarastas", 180), ("talitiainen", 368), ("viherpeippo", 81)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let menu = menu_by_use(&counts);
        let top: Vec<&str> = menu.iter().take(3).map(|(f, _)| *f).collect();
        assert_eq!(top, ["talitiainen", "mustarastas", "viherpeippo"]);
        assert_eq!(menu.len(), names::MENU.len(), "no bird is lost");
        // birds with no visits keep their fixed order after the used ones
        let rest: Vec<&str> = menu.iter().skip(3).map(|(f, _)| *f).collect();
        let fixed: Vec<&str> = names::MENU.iter().map(|(f, _)| *f).filter(|f| !top.contains(f)).collect();
        assert_eq!(rest, fixed);
        assert_eq!(menu_by_use(&BTreeMap::new()), names::MENU.to_vec(), "no data keeps the fixed order");
    }

    fn visit_at(id: &str, arrival: chrono::DateTime<Utc>, answer: Option<Answer>) -> Visit {
        let mut v = Visit { id: id.into(), camera: "feeder".into(), arrival, departure: None, score: None, bbox: None, identification: None, history: vec![], suggestion: None };
        if let Some(a) = answer {
            v.identify(a, Utc::now());
        }
        v
    }

    fn species(f: &str) -> Option<Answer> {
        Some(Answer::Species { finnish: f.into(), scientific: None })
    }

    #[test]
    fn the_menu_order_ignores_today_so_it_holds_still_while_labelling() {
        let now = Utc::now();
        let vs = [
            visit_at("old1", now - chrono::Duration::days(3), species("mustarastas")),
            visit_at("old2", now - chrono::Duration::days(4), species("mustarastas")),
            visit_at("old3", now - chrono::Duration::days(5), species("talitiainen")),
            visit_at("today", now, species("talitiainen")),
            visit_at("ancient", now - chrono::Duration::days(60), species("talitiainen")),
        ];
        let c = menu_counts(vs.iter());
        assert_eq!(c.get("mustarastas"), Some(&2));
        assert_eq!(c.get("talitiainen"), Some(&1), "today's and the 60-day-old answer are left out");
    }

    #[test]
    fn the_saved_line_escapes_hostile_input() {
        let v = visit_at("a&b#<script>", Utc::now(), Some(Answer::Species { finnish: "<img src=x onerror=alert(1)>".into(), scientific: None }));
        let note = saved_note(&v);
        assert!(!note.contains("<script>") && !note.contains("<img"), "{note}");
        assert!(note.contains("/visit/a%26b%23%3Cscript%3E"), "the id is URL-encoded in the link: {note}");
        assert!(note.contains("korjaa"));
    }

    #[test]
    fn a_weak_top_guess_is_not_preselected() {
        let g = |f: &str, p: f64| store::Guess { finnish: f.into(), scientific: String::new(), p };
        let with = |guesses: Vec<store::Guess>| {
            let mut v = visit_at("a", Utc::now(), None);
            v.suggestion = Some(store::Suggestion { model: "m".into(), at: Utc::now(), guesses });
            suggestion_html(&v)
        };
        let weak = with(vec![g("ei lintu", 0.06), g("harakka", 0.01)]);
        assert!(!weak.contains("class=top") && !weak.contains("data-key=Enter"), "{weak}");
        let strong = with(vec![g("talitiainen", 0.8), g("sinitiainen", 0.1)]);
        assert!(strong.contains("class=top") && strong.contains("data-key=Enter"), "{strong}");
        // highlighted exactly when not called unsure: a 25 % guess is neither preselected nor "strong"
        let mid = with(vec![g("talitiainen", 0.25), g("sinitiainen", 0.2)]);
        assert!(!mid.contains("class=top") && mid.contains("epävarma"), "{mid}");
        // a weak "ei lintu" chip would repeat the Ei lintu button right below it
        assert!(!weak.contains("value=\"not_a_bird\""), "{weak}");
        let sure_not_a_bird = with(vec![g("ei lintu", 0.9)]);
        assert!(sure_not_a_bird.contains("value=\"not_a_bird\" class=top"), "{sure_not_a_bird}");
    }

    #[test]
    fn return_paths_stay_on_our_list_pages() {
        assert_eq!(list_path(Some("/kuvat?laji=talitiainen&sivu=2")).as_deref(), Some("/kuvat?laji=talitiainen&sivu=2"));
        assert_eq!(list_path(Some("/ryhmat?tab=tunnistetut")).as_deref(), Some("/ryhmat?tab=tunnistetut"));
        for bad in ["https://evil.example/kuvat", "//evil.example", "/kuvat//evil", "/tilastot", "javascript:alert(1)", "/kuvat\\evil", ""] {
            assert_eq!(list_path(Some(bad)), None, "{bad}");
        }
        assert_eq!(list_path(None), None);
    }

    #[test]
    fn shortcuts_leave_browser_keys_and_focused_controls_alone() {
        let html = shell("t", "", "", "/").0;
        assert!(html.contains("if (e.ctrlKey || e.metaKey || e.altKey || e.repeat) return;"));
        assert!(html.contains(r#"if (e.target.closest("a,button,select,summary")) return;"#));
    }

    #[test]
    fn bars_scale_to_their_cell() {
        assert!(bar(5, 10).contains("width:50%"));
        assert!(bar(10, 10).contains("width:100%"));
        assert!(bar(0, 0).contains("width:0%"));
    }

    #[test]
    fn phone_layout_rules_are_in_the_stylesheet() {
        let html = shell("t", "", "", "/").0;
        for rule in ["@media (pointer:coarse){", "button,.tabs a,", "min-height:44px", ".notice:empty{display:none}", ".t .when,.sky .dot{display:none}", "font-size:16px", "flex-wrap:wrap", "white-space:nowrap", ".crop{max-height:42vh"] {
            assert!(html.contains(rule), "missing {rule}");
        }
    }

    #[test]
    fn key_hints_are_hidden_on_touch_screens() {
        // the number-key shortcuts mean nothing on a phone, where nothing can hover
        let html = shell("t", "", "", "/").0;
        assert!(html.contains("@media (hover:none) and (pointer:coarse){kbd{display:none}}"));
    }

    #[test]
    fn url_messages_lose_their_markup() {
        assert_eq!(strip_tags("Tarkoititko <button name=answer value=\"sp:talitiainen\">talitiainen</button>?"), "Tarkoititko talitiainen?");
        assert_eq!(esc("<script>x</script>"), "&lt;script&gt;x&lt;/script&gt;");
    }
}
