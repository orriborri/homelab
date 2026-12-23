//! Visits on the NAS: one crop (`.jpg`) and one record (`.json`) per detection.
//! The JSON files are the source of truth; everything else (InfluxDB) is rebuilt from them.
use crate::train::{Head, Run};
use chrono::{DateTime, Utc};
use chrono_tz::Europe::Helsinki;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    Species { finnish: String, scientific: Option<String> },
    Unidentifiable,
    NotABird,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Identification {
    pub answer: Answer,
    pub at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Visit {
    pub id: String,
    pub camera: String,
    pub arrival: DateTime<Utc>,
    pub departure: Option<DateTime<Utc>>,
    pub score: Option<f64>,
    #[serde(rename = "box")]
    pub bbox: Option<Vec<f64>>,
    pub identification: Option<Identification>,
    #[serde(default)]
    pub history: Vec<Identification>,
    /// A model's guesses; never an identification until someone accepts one.
    #[serde(default)]
    pub suggestion: Option<Suggestion>,
}

/// One model guess: Finnish name (or "ei lintu"), scientific name, the model's own probability.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Guess {
    pub finnish: String,
    pub scientific: String,
    pub p: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Suggestion {
    pub model: String,
    pub at: DateTime<Utc>,
    /// Best first.
    pub guesses: Vec<Guess>,
}

impl Visit {
    /// What the person answered, in the same words a guess uses; None while unknown or unidentifiable.
    pub fn answer_name(&self) -> Option<&str> {
        match self.identification.as_ref().map(|i| &i.answer) {
            Some(Answer::Species { finnish, .. }) => Some(finnish),
            Some(Answer::NotABird) => Some("ei lintu"),
            _ => None,
        }
    }

    /// `YYYY-MM-DD/HHMMSS_<id>` in local (Finnish) time, without extension.
    pub fn stem(&self) -> PathBuf {
        let local = self.arrival.with_timezone(&Helsinki);
        let id: String = self.id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
        PathBuf::from(local.format("%Y-%m-%d").to_string()).join(format!("{}_{id}", local.format("%H%M%S")))
    }

    /// InfluxDB `species` field value; None means "not a visit" (rejected detection).
    pub fn species_field(&self) -> Option<String> {
        match self.identification.as_ref().map(|i| &i.answer) {
            None => Some("tuntematon".into()),
            Some(Answer::Unidentifiable) => Some("ei tunnistettava".into()),
            Some(Answer::NotABird) => None,
            Some(Answer::Species { finnish, .. }) => Some(finnish.clone()),
        }
    }

    pub fn identify(&mut self, answer: Answer, at: DateTime<Utc>) {
        let id = Identification { answer, at };
        self.history.push(id.clone());
        self.identification = Some(id);
    }
}

/// Every visit on the NAS, keyed by Frigate's event id.
pub type Index = BTreeMap<String, Visit>;

/// Answers kept from visits that must be fetched again (their crop is missing or empty).
pub type Restore = BTreeMap<String, Answer>;

/// Loads every intact visit. A visit whose JSON is empty or broken, or whose crop is missing or
/// empty, is left out so the sync fetches it again from Frigate; an answer it had goes to `Restore`.
pub fn load(dir: &Path) -> anyhow::Result<(Index, Restore)> {
    let (mut index, mut restore) = (Index::new(), Restore::new());
    if !dir.exists() {
        return Ok((index, restore));
    }
    for day in std::fs::read_dir(dir)? {
        let day = day?.path();
        if !day.is_dir() || day.ends_with(MODELS) {
            continue;
        }
        for f in std::fs::read_dir(&day)? {
            let f = f?.path();
            if f.extension().is_some_and(|e| e == "json") {
                match std::fs::read(&f).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<Visit>(&b)?)) {
                    Ok(v) => {
                        let crop_ok = std::fs::metadata(crop_path(dir, &v)).is_ok_and(|m| m.len() > 0);
                        if crop_ok {
                            index.insert(v.id.clone(), v);
                        } else {
                            eprintln!("refetching {}: crop missing or empty", v.id);
                            if let Some(i) = v.identification {
                                restore.insert(v.id, i.answer);
                            }
                        }
                    }
                    Err(e) => eprintln!("skipping {}: {e}", f.display()),
                }
            }
        }
    }
    Ok((index, restore))
}

/// Writes the crop (if given) and then the JSON, each via a temp file + rename,
/// so a half-written visit never looks complete.
pub fn save(dir: &Path, visit: &Visit, crop: Option<&[u8]>) -> anyhow::Result<()> {
    let json = file(dir, visit, "json");
    std::fs::create_dir_all(json.parent().unwrap())?;
    if let Some(jpg) = crop {
        write_atomic(&file(dir, visit, "jpg"), jpg)?;
    }
    Ok(write_atomic(&json, &serde_json::to_vec_pretty(visit)?)?)
}

/// Nightly training, next to the day folders: the head in use (`live.json`, absent while the iNat
/// model is in use) and every night's scores (`runs.json`).
const MODELS: &str = "models";

pub fn load_models(dir: &Path) -> anyhow::Result<(Option<Head>, Vec<Run>)> {
    let read = |f: &str| -> anyhow::Result<Option<Vec<u8>>> {
        match std::fs::read(dir.join(MODELS).join(f)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    };
    let live = read("live.json")?.map(|b| serde_json::from_slice(&b)).transpose()?;
    let runs = read("runs.json")?.map(|b| serde_json::from_slice(&b)).transpose()?.unwrap_or_default();
    Ok((live, runs))
}

pub fn save_models(dir: &Path, live: Option<&Head>, runs: &[Run]) -> anyhow::Result<()> {
    let d = dir.join(MODELS);
    std::fs::create_dir_all(&d)?;
    match live {
        Some(h) => write_atomic(&d.join("live.json"), &serde_json::to_vec(h)?)?,
        None => match std::fs::remove_file(d.join("live.json")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        },
    }
    Ok(write_atomic(&d.join("runs.json"), &serde_json::to_vec_pretty(runs)?)?)
}

pub fn crop_path(dir: &Path, visit: &Visit) -> PathBuf {
    file(dir, visit, "jpg")
}

/// Appends the extension: Frigate ids contain a dot, so `with_extension` would cut the id short.
fn file(dir: &Path, visit: &Visit, ext: &str) -> PathBuf {
    let mut p = dir.join(visit.stem()).into_os_string();
    p.push(".");
    p.push(ext);
    p.into()
}

/// Temp file, fsync, rename. The fsync matters on NFS: a full or unreachable NAS only reports
/// the failed write when the data is flushed, and `std::fs::write` drops that error on close
/// (2026-12-14: a full share left 178 empty JSON files that looked written).
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit() -> Visit {
        Visit {
            id: "1797165835.576523-he4sl5".into(),
            camera: "feeder".into(),
            arrival: "2026-12-13T08:43:55.576523Z".parse().unwrap(),
            departure: None,
            score: Some(0.82),
            bbox: None,
            identification: None,
            history: vec![],
            suggestion: None,
        }
    }

    #[test]
    fn stem_uses_finnish_local_time() {
        // 08:43:55 UTC is 10:43:55 in Helsinki in December
        assert_eq!(visit().stem(), PathBuf::from("2026-12-13/104355_1797165835.576523-he4sl5"));
    }

    #[test]
    fn species_field_follows_the_latest_answer() {
        let mut v = visit();
        assert_eq!(v.species_field().as_deref(), Some("tuntematon"));
        v.identify(Answer::Species { finnish: "talitiainen".into(), scientific: Some("Parus major".into()) }, Utc::now());
        assert_eq!(v.species_field().as_deref(), Some("talitiainen"));
        v.identify(Answer::NotABird, Utc::now());
        assert_eq!(v.species_field(), None);
        v.identify(Answer::Unidentifiable, Utc::now());
        assert_eq!(v.species_field().as_deref(), Some("ei tunnistettava"));
        assert_eq!(v.history.len(), 3);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = std::env::temp_dir().join(format!("bird-store-test-{}", std::process::id()));
        let v = visit();
        // a second bird arriving in the same second must not overwrite the first
        let mut w = visit();
        w.id = "1797165835.9-zz".into();
        save(&dir, &v, Some(b"jpg")).unwrap();
        save(&dir, &w, Some(b"jpg2")).unwrap();
        save_models(&dir, None, &[]).unwrap();
        let (index, _) = load(&dir).unwrap();
        assert_eq!(index.len(), 2, "the models folder holds no visits");
        assert_eq!(index[&v.id].arrival, v.arrival);
        assert_eq!(std::fs::read(crop_path(&dir, &v)).unwrap(), b"jpg");
        assert_eq!(std::fs::read(crop_path(&dir, &w)).unwrap(), b"jpg2");
        // an empty crop sends the visit back to be fetched again, keeping its answer
        let mut w = w;
        w.identify(Answer::Unidentifiable, Utc::now());
        save(&dir, &w, Some(b"")).unwrap();
        let (index, restore) = load(&dir).unwrap();
        assert!(!index.contains_key(&w.id));
        assert_eq!(restore.get(&w.id), Some(&Answer::Unidentifiable));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
