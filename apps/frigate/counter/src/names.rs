//! Species names: the 24-button menu, and BirdLife Suomi's full list for checking free text.
use std::collections::BTreeMap;

/// Porvoo-area feeder birds (map #625, ticket #658), Finnish name -> scientific name.
pub const MENU: [(&str, &str); 24] = [
    ("talitiainen", "Parus major"),
    ("sinitiainen", "Cyanistes caeruleus"),
    ("hömötiainen", "Poecile montanus"),
    ("kuusitiainen", "Periparus ater"),
    ("töyhtötiainen", "Lophophanes cristatus"),
    ("puukiipijä", "Certhia familiaris"),
    ("pähkinänakkeli", "Sitta europaea"),
    ("käpytikka", "Dendrocopos major"),
    ("punatulkku", "Pyrrhula pyrrhula"),
    ("viherpeippo", "Chloris chloris"),
    ("peippo", "Fringilla coelebs"),
    ("järripeippo", "Fringilla montifringilla"),
    ("vihervarpunen", "Spinus spinus"),
    ("urpiainen", "Acanthis flammea"),
    ("keltasirkku", "Emberiza citrinella"),
    ("varpunen", "Passer domesticus"),
    ("pikkuvarpunen", "Passer montanus"),
    ("mustarastas", "Turdus merula"),
    ("räkättirastas", "Turdus pilaris"),
    ("tilhi", "Bombycilla garrulus"),
    ("harakka", "Pica pica"),
    ("närhi", "Garrulus glandarius"),
    ("naakka", "Coloeus monedula"),
    ("varis", "Corvus corone"),
];

/// Finnish name (lowercase) -> scientific name, for every species recorded in Finland.
pub type Names = BTreeMap<String, String>;

const LIST_PAGE: &str = "https://www.birdlife.fi/lintutieto/suomessa-havaitut-lintulajit/";

/// Downloads BirdLife Suomi's current species list (an .xls linked from LIST_PAGE).
/// Fetched at runtime, never stored in the repo: the file carries no reuse licence.
pub async fn fetch(http: &reqwest::Client) -> anyhow::Result<Names> {
    let page = http.get(LIST_PAGE).send().await?.error_for_status()?.text().await?;
    let url = page
        .split('"')
        .find(|s| s.starts_with("http") && s.contains("lajilista") && s.ends_with(".xls"))
        .ok_or_else(|| anyhow::anyhow!("no species list link on {LIST_PAGE}"))?;
    let bytes = http.get(url).send().await?.error_for_status()?.bytes().await?;
    parse(&bytes)
}

/// Rows look like: CODE6 | scientific | status | finnish | swedish | english.
pub fn parse(xls: &[u8]) -> anyhow::Result<Names> {
    use calamine::{Reader, Xls};
    let mut book: Xls<_> = Xls::new(std::io::Cursor::new(xls.to_vec()))?;
    let sheet = book.worksheet_range_at(0).ok_or_else(|| anyhow::anyhow!("empty workbook"))??;
    let mut names = Names::new();
    for row in sheet.rows() {
        let cell = |i: usize| row.get(i).map(|c| c.to_string().trim().to_string()).unwrap_or_default();
        let code = cell(0);
        if code.len() == 6 && code.chars().all(|c| c.is_ascii_uppercase()) && !cell(3).is_empty() {
            names.insert(cell(3).to_lowercase(), cell(1));
        }
    }
    anyhow::ensure!(names.len() > 300, "species list looks wrong: {} rows", names.len());
    Ok(names)
}

/// The closest known Finnish name, for "Tarkoititko …?".
pub fn closest<'a>(names: &'a Names, typed: &str) -> Option<&'a str> {
    names
        .keys()
        .map(|n| (edit_distance(n, typed), n))
        .filter(|(d, _)| *d <= 3)
        .min()
        .map(|(_, n)| n.as_str())
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_a_close_name_only() {
        let names: Names = [("valkoselkätikka", "Dendrocopos leucotos"), ("talitiainen", "Parus major")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .into();
        assert_eq!(closest(&names, "valkoselkätika"), Some("valkoselkätikka"));
        assert_eq!(closest(&names, "talitiainan"), Some("talitiainen"));
        assert_eq!(closest(&names, "kissa"), None);
    }
}
