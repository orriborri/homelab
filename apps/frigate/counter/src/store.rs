//! Visits on the NAS: one crop (`.jpg`) and one record (`.json`) per detection.
//! The JSON files are the source of truth; everything else (InfluxDB) is rebuilt from them.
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

pub fn load(dir: &Path) -> anyhow::Result<Index> {
    let mut index = Index::new();
    if !dir.exists() {
        return Ok(index);
    }
    for day in std::fs::read_dir(dir)? {
        let day = day?.path();
        if !day.is_dir() {
            continue;
        }
        for f in std::fs::read_dir(&day)? {
            let f = f?.path();
            if f.extension().is_some_and(|e| e == "json") {
                match std::fs::read(&f).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<Visit>(&b)?)) {
                    Ok(v) => {
                        index.insert(v.id.clone(), v);
                    }
                    Err(e) => eprintln!("skipping {}: {e}", f.display()),
                }
            }
        }
    }
    Ok(index)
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

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, bytes)?;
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
        let index = load(&dir).unwrap();
        assert_eq!(index.len(), 2);
        assert_eq!(index[&v.id].arrival, v.arrival);
        assert_eq!(std::fs::read(crop_path(&dir, &v)).unwrap(), b"jpg");
        assert_eq!(std::fs::read(crop_path(&dir, &w)).unwrap(), b"jpg2");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
