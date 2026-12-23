//! Nightly retraining: a new last layer for the iNat model, trained on every answered crop.
//! It replaces the model in use only if it does at least as well on answers that model has not
//! learned from yet, so the page always suggests with the best model so far.
use crate::store::Guess;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const INAT: &str = "iNat (bird-model-v1)";

/// A trained last layer: softmax over our answered classes, reading the model's 1280 features.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Head {
    pub name: String,
    /// The newest answer it learned from; later answers are unseen and used to test it.
    pub cutoff: DateTime<Utc>,
    /// (Finnish, scientific); "ei lintu" has an empty scientific name, as the iNat model's.
    pub classes: Vec<(String, String)>,
    pub w: Vec<Vec<f32>>,
    pub b: Vec<f32>,
}

impl Head {
    fn probs(&self, x: &[f32]) -> Vec<f64> {
        let z: Vec<f64> = self.w.iter().zip(&self.b).map(|(w, b)| (dot(w, x) + b) as f64).collect();
        softmax(&z)
    }

    pub fn top3(&self, x: &[f32]) -> Vec<Guess> {
        let mut g: Vec<Guess> = self.classes.iter().zip(self.probs(x)).map(|((fi, sci), p)| Guess { finnish: fi.clone(), scientific: sci.clone(), p }).collect();
        g.sort_by(|a, b| b.p.total_cmp(&a.p));
        g.truncate(3);
        g
    }
}

/// One answered crop: its features, the iNat model's guesses, and the answer.
pub struct Sample {
    pub x: Vec<f32>,
    pub inat: Vec<Guess>,
    pub answer: (String, String),
    /// Local day the bird came; crops of one bird on one day are near-duplicates, so a day is
    /// held out as a whole when testing.
    pub day: String,
    pub answered: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Score {
    pub model: String,
    /// First guess right, averaged over species: a rare species counts as much as a common one.
    /// Picks the winner, so a model can't win on great tits while missing every hawfinch.
    /// None in runs saved before 2026-12-23, which had no per-species score.
    #[serde(default)]
    pub per_species: Option<f64>,
    pub top1: f64,
    pub top3: f64,
    /// Per answered species in the test: (Finnish name, answers, first guesses right). Empty in runs
    /// saved before 2026-12-24.
    #[serde(default)]
    pub species: Vec<(String, usize, usize)>,
}

/// One night's result, shown on /tilastot.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub at: DateTime<Utc>,
    pub answers: usize,
    /// Answers the model in use had not learned from; every score is on these.
    pub tested: usize,
    pub scores: Vec<Score>,
    pub chosen: String,
}

pub enum Pick {
    Keep,
    Inat,
    New(Head),
}

pub fn nightly(samples: &[Sample], live: Option<&Head>, now: DateTime<Utc>) -> (Run, Pick) {
    let live_name = live.map_or(INAT.to_string(), |h| h.name.clone());
    let test: Vec<&Sample> = samples.iter().filter(|s| live.is_none_or(|h| s.answered > h.cutoff)).collect();
    let classes: BTreeSet<&(String, String)> = samples.iter().map(|s| &s.answer).collect();
    let mut run = Run { at: now, answers: samples.len(), tested: test.len(), scores: vec![], chosen: live_name.clone() };
    if test.is_empty() || classes.len() < 2 {
        return (run, Pick::Keep);
    }
    let classes: Vec<(String, String)> = classes.into_iter().cloned().collect();
    let name = format!("oma {}", now.format("%Y-%m-%d"));

    run.scores.push(score(INAT, test.iter().map(|s| (&s.inat, *s))));
    if let Some(h) = live {
        let guesses: Vec<Vec<Guess>> = test.iter().map(|s| h.top3(&s.x)).collect();
        run.scores.push(score(&h.name, guesses.iter().zip(test.iter().copied())));
    }
    // the candidate, tested day by day: trained on every other day, so it never saw the test crops
    let mut guesses: Vec<(Vec<Guess>, &Sample)> = vec![];
    for day in test.iter().map(|s| &s.day).collect::<BTreeSet<_>>() {
        let train: Vec<&Sample> = samples.iter().filter(|s| &s.day != day).collect();
        let h = fit(&name, &classes, &train);
        guesses.extend(test.iter().filter(|s| &s.day == day).map(|s| (h.top3(&s.x), *s)));
    }
    run.scores.push(score(&name, guesses.iter().map(|(g, s)| (g, *s))));

    // max_by keeps the last of equals: ties go to the newer model, which learned from more answers
    let best = run.scores.iter().max_by(|a, b| a.per_species.unwrap_or(0.0).total_cmp(&b.per_species.unwrap_or(0.0))).unwrap().model.clone();
    let pick = if best == name {
        Pick::New(fit(&name, &classes, &samples.iter().collect::<Vec<_>>()))
    } else if best == live_name {
        Pick::Keep
    } else {
        Pick::Inat
    };
    run.chosen = best;
    (run, pick)
}

fn score<'a>(model: &str, rows: impl Iterator<Item = (&'a Vec<Guess>, &'a Sample)>) -> Score {
    let (mut n, mut t1, mut t3) = (0.0, 0.0, 0.0);
    let mut species: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    for (g, s) in rows {
        let hit = g.first().is_some_and(|g| g.finnish == s.answer.0) as u8 as f64;
        let e = species.entry(&s.answer.0).or_default();
        (e.0, e.1) = (e.0 + 1.0, e.1 + hit);
        n += 1.0;
        t1 += hit;
        t3 += g.iter().any(|g| g.finnish == s.answer.0) as u8 as f64;
    }
    let per_species = species.values().map(|(n, h)| h / n).sum::<f64>() / species.len() as f64;
    let species = species.iter().map(|(sp, (n, h))| (sp.to_string(), *n as usize, *h as usize)).collect();
    Score { model: model.into(), per_species: Some(per_species), top1: t1 / n, top3: t3 / n, species }
}

/// Class-weighted softmax regression with L2, by full-batch Adam on standardised features.
/// The standardisation is folded back into the weights, so a Head reads raw features.
fn fit(name: &str, classes: &[(String, String)], train: &[&Sample]) -> Head {
    const STEPS: usize = 300;
    const LR: f32 = 0.01;
    let (n, d, k) = (train.len(), train[0].x.len(), classes.len());
    let idx: BTreeMap<&(String, String), usize> = classes.iter().enumerate().map(|(i, c)| (c, i)).collect();
    let y: Vec<usize> = train.iter().map(|s| idx[&s.answer]).collect();
    let mut mean = vec![0f32; d];
    let mut sd = vec![0f32; d];
    for s in train {
        mean.iter_mut().zip(&s.x).for_each(|(m, x)| *m += x / n as f32);
    }
    for s in train {
        sd.iter_mut().zip(&s.x).zip(&mean).for_each(|((v, x), m)| *v += (x - m) * (x - m) / n as f32);
    }
    sd.iter_mut().for_each(|v| *v = if *v > 1e-8 { v.sqrt() } else { 1.0 });
    let xs: Vec<Vec<f32>> = train.iter().map(|s| s.x.iter().zip(&mean).zip(&sd).map(|((x, m), v)| (x - m) / v).collect()).collect();
    // balanced: every class answered counts as much as any other, however often it visits
    let mut count = vec![0usize; k];
    y.iter().for_each(|c| count[*c] += 1);
    let present = count.iter().filter(|c| **c > 0).count() as f32;
    let sw: Vec<f32> = y.iter().map(|c| n as f32 / (present * count[*c] as f32) / n as f32).collect();
    let l2 = 1.0 / (0.3 * n as f32); // sklearn's C=0.3, which scored best on our crops

    let (mut w, mut b) = (vec![vec![0f32; d]; k], vec![0f32; k]);
    let (mut mw, mut vw, mut mb, mut vb) = (vec![vec![0f32; d]; k], vec![vec![0f32; d]; k], vec![0f32; k], vec![0f32; k]);
    for t in 1..=STEPS {
        let (mut gw, mut gb) = (vec![vec![0f32; d]; k], vec![0f32; k]);
        for (i, x) in xs.iter().enumerate() {
            let p = softmax(&w.iter().zip(&b).map(|(w, b)| (dot(w, x) + b) as f64).collect::<Vec<_>>());
            for c in 0..k {
                let e = (p[c] as f32 - (y[i] == c) as u8 as f32) * sw[i];
                gb[c] += e;
                gw[c].iter_mut().zip(x).for_each(|(g, x)| *g += e * x);
            }
        }
        let (c1, c2) = (1.0 - 0.9f32.powi(t as i32), 1.0 - 0.999f32.powi(t as i32));
        let adam = |p: &mut f32, g: f32, m: &mut f32, v: &mut f32| {
            *m = 0.9 * *m + 0.1 * g;
            *v = 0.999 * *v + 0.001 * g * g;
            *p -= LR * (*m / c1) / ((*v / c2).sqrt() + 1e-8);
        };
        for c in 0..k {
            for j in 0..d {
                let g = gw[c][j] + l2 * w[c][j];
                adam(&mut w[c][j], g, &mut mw[c][j], &mut vw[c][j]);
            }
            adam(&mut b[c], gb[c], &mut mb[c], &mut vb[c]);
        }
    }
    for c in 0..k {
        for j in 0..d {
            w[c][j] /= sd[j];
            b[c] -= w[c][j] * mean[j];
        }
    }
    Head { name: name.into(), cutoff: train.iter().map(|s| s.answered).max().unwrap(), classes: classes.to_vec(), w, b }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn softmax(z: &[f64]) -> Vec<f64> {
    let m = z.iter().copied().fold(f64::MIN, f64::max);
    let e: Vec<f64> = z.iter().map(|v| (v - m).exp()).collect();
    let s: f64 = e.iter().sum();
    e.into_iter().map(|v| v / s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two species told apart by feature 0, a third by feature 1; the iNat guess is always "varis".
    fn samples() -> Vec<Sample> {
        let t0: DateTime<Utc> = "2026-12-12T08:00:00Z".parse().unwrap();
        (0..60)
            .map(|i| {
                let c = i % 3;
                let mut x = vec![0.1 * (i % 7) as f32; 8];
                x[c] += 3.0;
                let answer = [("talitiainen", "Parus major"), ("sinitiainen", "Cyanistes caeruleus"), ("ei lintu", "")][c];
                Sample {
                    x,
                    inat: vec![Guess { finnish: "varis".into(), scientific: "Corvus corone".into(), p: 0.9 }],
                    answer: (answer.0.into(), answer.1.into()),
                    day: format!("2026-12-{}", 12 + i / 20),
                    answered: t0 + chrono::Duration::hours(i as i64),
                }
            })
            .collect()
    }

    #[test]
    fn a_better_model_replaces_inat_and_is_kept_while_it_stays_best() {
        let s = samples();
        let now: DateTime<Utc> = "2026-12-21T01:00:00Z".parse().unwrap();
        let (run, pick) = nightly(&s, None, now);
        assert_eq!(run.tested, 60, "with iNat in use every answer is unseen");
        assert_eq!(run.scores[0].top1, 0.0);
        assert_eq!(run.scores[1].top1, 1.0, "held-out days still learnable: {run:?}");
        let Pick::New(head) = pick else { panic!("expected a new model") };
        assert_eq!(run.chosen, "oma 2026-12-21");
        assert_eq!(head.top3(&s[1].x)[0].finnish, "sinitiainen");
        assert_eq!(head.cutoff, s[59].answered);

        // nothing answered since: nothing to test on, keep it
        let (run, pick) = nightly(&s, Some(&head), now);
        assert!(matches!(pick, Pick::Keep) && run.tested == 0 && run.chosen == head.name);
    }

    #[test]
    fn a_rare_species_counts_as_much_as_a_common_one() {
        let s = samples();
        let rows: Vec<(Vec<Guess>, &Sample)> = s.iter().map(|x| (vec![Guess { finnish: "talitiainen".into(), scientific: String::new(), p: 1.0 }], x)).collect();
        let sc = score("aina talitiainen", rows.iter().map(|(g, s)| (g, *s)));
        // right on every third answer, but on only one of the three species
        assert!((sc.top1 - 1.0 / 3.0).abs() < 1e-9 && (sc.per_species.unwrap() - 1.0 / 3.0).abs() < 1e-9);
        let few: Vec<&(Vec<Guess>, &Sample)> = rows.iter().filter(|(_, x)| x.answer.0 == "talitiainen" || x.answered == s[1].answered).collect();
        let sc = score("aina talitiainen", few.iter().map(|(g, s)| (g, *s)));
        // 20 great tits right and the one blue tit wrong: 95 % of answers, but half the species
        assert!(sc.top1 > 0.95 && (sc.per_species.unwrap() - 0.5).abs() < 1e-9, "{sc:?}");
    }

    #[test]
    fn runs_saved_before_per_species_still_load() {
        let old = r#"[{"at":"2026-12-23T16:20:00Z","answers":745,"tested":745,"scores":[{"model":"iNat (bird-model-v1)","top1":0.44,"top3":0.65}],"chosen":"oma 2026-12-23"}]"#;
        let runs: Vec<Run> = serde_json::from_str(old).unwrap();
        assert_eq!(runs[0].scores[0].per_species, None);
    }

    #[test]
    fn a_model_that_loses_is_replaced() {
        let s = samples();
        // always "harakka": never right
        let bad = Head { name: "oma 2026-12-01".into(), cutoff: s[0].answered, classes: vec![("varis".into(), "".into()), ("harakka".into(), "".into())], w: vec![vec![0.0; 8]; 2], b: vec![-1.0, 1.0] };
        let mut s = s;
        s.iter_mut().for_each(|x| x.inat[0].finnish = x.answer.0.clone()); // iNat right every time
        let (run, pick) = nightly(&s, Some(&bad), "2026-12-21T01:00:00Z".parse().unwrap());
        assert_eq!(run.tested, 59);
        // the new head is also perfect here and ties iNat; the tie goes to the newer one
        assert!(matches!(pick, Pick::New(_)), "{run:?}");
        assert!(run.scores.iter().any(|s| s.model == "oma 2026-12-01" && s.top1 == 0.0));
    }
}
