//! Suggestions: the iNaturalist bird classifier (release `bird-model-v1`), limited to Finnish species,
//! or a last layer retrained nightly on our answers (`train.rs`) reading the same model's features.
use crate::names::Names;
use crate::store::Guess;
use crate::train::Head;
use std::{collections::BTreeMap, sync::Arc};
use tract_onnx::prelude::*;

type Plan = Arc<TypedSimplePlan>;

/// The model's 2017 names -> BirdLife Suomi's current names, plus near-identical American
/// relatives standing in for Finnish feeder birds the model never learned (marked "stand-in").
const ALIASES: &[(&str, &str)] = &[
    ("Corvus monedula", "Coloeus monedula"),
    ("Corvus cornix", "Corvus corone"),
    ("Carduelis cannabina", "Linaria cannabina"),
    ("Sylvia communis", "Curruca communis"),
    ("Emberiza schoeniclus", "Schoeniclus schoeniclus"),
    ("Chen rossii", "Anser rossii"),
    ("Chen caerulescens", "Anser caerulescens"),
    ("Poecile atricapillus", "Poecile montanus"), // stand-in: Black-capped Chickadee for willow tit
    ("Certhia americana", "Certhia familiaris"),  // stand-in: Brown Creeper for treecreeper
];

pub const NOT_A_BIRD: &str = "ei lintu";
/// The 1280 pooled features the iNat model's last layer reads.
const FEATURES: &str = "Reshape__93:0";

pub struct Classifier {
    plan: Plan,
    /// Scientific name per output index; "background" for index 0.
    labels: Vec<String>,
}

impl Classifier {
    pub fn load(model: &str, labels: &str) -> anyhow::Result<Self> {
        let plan = tract_onnx::onnx().model_for_path(model)?.with_outputs_by_name(["prediction", FEATURES])?.into_optimized()?.into_runnable()?;
        let labels = std::fs::read_to_string(labels)?.lines().map(|l| l.split(" (").next().unwrap_or(l).trim().to_string()).collect();
        Ok(Self { plan, labels })
    }

    /// The iNat model's top 3 and the features a retrained head reads.
    pub fn run(&self, jpg: &[u8], names: &Names) -> anyhow::Result<(Vec<Guess>, Vec<f32>)> {
        let img = image::load_from_memory(jpg)?.to_rgb8();
        let img = image::imageops::resize(&img, 224, 224, image::imageops::FilterType::Triangle);
        let input: Tensor = tract_ndarray::Array4::from_shape_fn((1, 224, 224, 3), |(_, y, x, c)| img[(x as u32, y as u32)][c]).into();
        let out = self.plan.run(tvec!(input.into()))?;
        let scores = out[0].cast_to::<f32>()?.to_plain_array_view::<f32>()?.iter().map(|v| *v as f64 / 255.0).collect::<Vec<_>>();
        let features = out[1].cast_to::<f32>()?.to_plain_array_view::<f32>()?.iter().copied().collect();
        Ok((top3(&self.labels, &scores, names), features))
    }

    /// Top 3 guesses among Finnish species (and "not a bird"), from the retrained head when there is one.
    pub fn suggest(&self, jpg: &[u8], names: &Names, head: Option<&Head>) -> anyhow::Result<Vec<Guess>> {
        let (inat, features) = self.run(jpg, names)?;
        Ok(head.map_or(inat, |h| h.top3(&features)))
    }
}

fn top3(labels: &[String], scores: &[f64], names: &Names) -> Vec<Guess> {
    let finnish_by_sci: BTreeMap<&str, &str> = names.iter().map(|(fi, sci)| (sci.as_str(), fi.as_str())).collect();
    let mut by_species: BTreeMap<(String, String), f64> = BTreeMap::new();
    for (label, p) in labels.iter().zip(scores) {
        let key = if label == "background" {
            (NOT_A_BIRD.to_string(), String::new())
        } else {
            let sci = ALIASES.iter().find(|(from, _)| from == label).map_or(label.as_str(), |(_, to)| to);
            match finnish_by_sci.get(sci) {
                Some(fi) => (fi.to_string(), sci.to_string()),
                None => continue, // not a Finnish species
            }
        };
        *by_species.entry(key).or_default() += p; // aliases can fold two labels into one species
    }
    let mut guesses: Vec<Guess> = by_species.into_iter().map(|((finnish, scientific), p)| Guess { finnish, scientific, p }).collect();
    guesses.sort_by(|a, b| b.p.total_cmp(&a.p));
    guesses.truncate(3);
    guesses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_finnish_species_and_folds_aliases() {
        let labels: Vec<String> = ["background", "Mimus polyglottos", "Corvus cornix", "Corvus corone", "Parus major", "Poecile atricapillus"]
            .map(String::from)
            .into();
        let scores = [0.05, 0.6, 0.1, 0.1, 0.08, 0.07];
        let names: Names = [("varis", "Corvus corone"), ("talitiainen", "Parus major"), ("hömötiainen", "Poecile montanus")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .into();
        let g = top3(&labels, &scores, &names);
        // the American mockingbird is dropped; both crow labels add up to "varis"
        assert_eq!(g.iter().map(|g| g.finnish.as_str()).collect::<Vec<_>>(), ["varis", "talitiainen", "hömötiainen"]);
        assert!((g[0].p - 0.2).abs() < 1e-9);
    }
}
