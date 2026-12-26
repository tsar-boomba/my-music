//! Original names next to the best Latin script version of them.
//! Data first (pseudo-releases, English aliases), guesses flagged

use serde::{Deserialize, Serialize};

/// Where a Latin version came from, most trusted first
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LatinSource {
    /// Track or album title from a Latin script pseudo-release
    PseudoRelease,
    /// Artist alias with an English locale, primary ones first
    Alias,
    /// Artist as credited on the pseudo-release
    PseudoCredit,
    /// Credited under another name, the artist's own is Latin
    ArtistName,
    /// The release group's English alias
    ReleaseGroupAlias,
    /// "Ichinose, Go" turned around. A guess
    SortName,
    /// Kana read out as romaji. A guess
    Romaji,
}

impl LatinSource {
    pub fn is_guess(self) -> bool {
        matches!(self, Self::SortName | Self::Romaji)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Latin {
    pub value: String,
    pub source: LatinSource,
    pub guess: bool,
}

impl Latin {
    pub fn new(value: impl Into<String>, source: LatinSource) -> Self {
        Self {
            value: value.into(),
            source,
            guess: source.is_guess(),
        }
    }
}

/// A name as on the disc, and in Latin script when it isn't already
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Name {
    pub original: String,
    pub latin: Option<Latin>,
}

impl Name {
    pub fn plain(original: impl Into<String>) -> Self {
        Self {
            original: original.into(),
            latin: None,
        }
    }

    /// The Latin version if wanted and there is one
    pub fn pick(&self, latin: bool) -> &str {
        match (&self.latin, latin) {
            (Some(l), true) => &l.value,
            _ => &self.original,
        }
    }
}

/// True when every letter is Latin script. Digits, punctuation and
/// symbols, CJK ones included, don't count
pub fn is_latin(s: &str) -> bool {
    s.chars().filter(|c| c.is_alphabetic()).all(|c| {
        matches!(c as u32,
            0x41..=0x5A | 0x61..=0x7A // ASCII
            | 0xAA | 0xBA | 0xC0..=0x24F // Latin-1, Extended A/B
            | 0x250..=0x2AF // IPA
            | 0x1E00..=0x1EFF // Extended Additional
            | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A // fullwidth
        )
    })
}

/// A MusicBrainz alias, as much as names need
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Alias {
    pub name: String,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub primary: Option<bool>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

/// Best English alias: en locale and primary, then any en locale.
/// Search hints are misspellings and legal names aren't on records, never used
pub fn english_alias(aliases: &[Alias]) -> Option<&str> {
    let en = |a: &&Alias| {
        a.locale
            .as_deref()
            .is_some_and(|l| l == "en" || l.starts_with("en_") || l.starts_with("en-"))
            && !matches!(a.kind.as_deref(), Some("Search hint" | "Legal name"))
            && is_latin(&a.name)
    };
    let mut en = aliases.iter().filter(en);
    let first = en.clone().next();
    en.find(|a| a.primary == Some(true))
        .or(first)
        .map(|a| a.name.as_str())
}

/// "Ichinose, Go" -> "Go Ichinose" for people, "Gazette, The" -> "The Gazette".
/// None when it isn't Latin or says nothing new
pub fn from_sort_name(sort_name: &str, name: &str, person: bool) -> Option<String> {
    if !is_latin(sort_name) || sort_name.trim().is_empty() {
        return None;
    }
    let turned = match sort_name.split_once(", ") {
        Some((last, first)) if !first.contains(", ") && (person || is_article(first)) => {
            format!("{first} {last}")
        }
        _ => sort_name.to_owned(),
    };
    (turned != name).then_some(turned)
}

fn is_article(s: &str) -> bool {
    matches!(s, "The" | "A" | "An")
}

/// The artist as MusicBrainz has them, for [`artist_latin`]
#[derive(Debug, Clone, Copy)]
pub struct ArtistNames<'a> {
    pub name: &'a str,
    pub sort_name: &'a str,
    pub person: bool,
    pub aliases: &'a [Alias],
}

/// Latin version of an artist credited as `credited`: English alias, the
/// pseudo-release's credit, the artist's own name, sort name turned around,
/// then romaji
pub fn artist_latin(
    credited: &str,
    artist: ArtistNames,
    pseudo_credit: Option<&str>,
) -> Option<Latin> {
    if is_latin(credited) {
        return None;
    }
    english_alias(artist.aliases)
        .map(|a| Latin::new(a, LatinSource::Alias))
        .or_else(|| {
            pseudo_credit
                .filter(|c| is_latin(c))
                .map(|c| Latin::new(c, LatinSource::PseudoCredit))
        })
        .or_else(|| {
            (is_latin(artist.name) && !artist.name.trim().is_empty())
                .then(|| Latin::new(artist.name, LatinSource::ArtistName))
        })
        .or_else(|| {
            from_sort_name(artist.sort_name, credited, artist.person)
                .map(|s| Latin::new(s, LatinSource::SortName))
        })
        .or_else(|| romaji(credited))
}

/// Latin version of a title: the pseudo-release's, else romaji
pub fn title_latin(original: &str, pseudo: Option<&str>) -> Option<Latin> {
    if is_latin(original) {
        return None;
    }
    pseudo
        .filter(|p| is_latin(p) && *p != original)
        .map(|p| Latin::new(p, LatinSource::PseudoRelease))
        .or_else(|| romaji(original))
}

/// Japanese and full width join phrases in plain ASCII
pub fn latin_join_phrase(join: &str) -> String {
    match join.trim() {
        "、" | "，" | "," => ", ".into(),
        "＆" | "&" | "と" => " & ".into(),
        "・" | "･" => " · ".into(),
        "／" | "/" => " / ".into(),
        "×" | "x" | "Ｘ" => " × ".into(),
        "feat." | "ｆｅａｔ．" => " feat. ".into(),
        "with" | "ｗｉｔｈ" => " with ".into(),
        _ if is_latin(join) => join.into(),
        _ => join
            .replace('、', ", ")
            .replace('＆', " & ")
            .replace('（', " (")
            .replace('）', ")"),
    }
}

/// Only for names entirely in kana, kanji readings need a dictionary
#[cfg(feature = "kana-romaji")]
fn romaji(s: &str) -> Option<Latin> {
    use wana_kana::{ConvertJapanese, IsJapaneseStr};
    let letters: String = s.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() || !letters.as_str().is_kana() {
        return None;
    }
    let r = s.to_romaji();
    is_latin(&r).then(|| Latin::new(r, LatinSource::Romaji))
}

#[cfg(not(feature = "kana-romaji"))]
fn romaji(_: &str) -> Option<Latin> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alias(name: &str, locale: Option<&str>, primary: bool) -> Alias {
        Alias {
            name: name.into(),
            locale: locale.map(Into::into),
            primary: primary.then_some(true),
            kind: Some("Artist name".into()),
        }
    }

    fn artist<'a>(
        name: &'a str,
        sort_name: &'a str,
        person: bool,
        aliases: &'a [Alias],
    ) -> ArtistNames<'a> {
        ArtistNames {
            name,
            sort_name,
            person,
            aliases,
        }
    }

    #[test]
    fn latin_detection() {
        assert!(is_latin("392～mikuni shimokawa BEST SELECTION～"));
        assert!(is_latin("Ryūichi Sakamoto"));
        assert!(is_latin("Pokémon 「Red」"));
        assert!(!is_latin("一之瀬剛"));
        assert!(!is_latin("カナリア"));
        assert!(!is_latin("Pokémon LEGENDS アルセウス"));
    }

    #[test]
    fn prefers_primary_english_alias() {
        let aliases = [
            alias("Ichinose Go", Some("en"), false),
            alias("一之瀬剛", Some("ja"), true),
            alias("Go Ichinose", Some("en"), true),
        ];
        let l = artist_latin(
            "一之瀬剛",
            artist("一之瀬剛", "Ichinose, Go", true, &aliases),
            None,
        )
        .unwrap();
        assert_eq!(l.value, "Go Ichinose");
        assert_eq!(l.source, LatinSource::Alias);
        assert!(!l.guess);
    }

    #[test]
    fn sort_name_fallback_is_a_guess() {
        let l = artist_latin(
            "一之瀬剛",
            artist("一之瀬剛", "Ichinose, Go", true, &[]),
            None,
        )
        .unwrap();
        assert_eq!(l.value, "Go Ichinose");
        assert!(l.guess);
        // Groups keep their order
        let g = artist_latin(
            "ガゼット",
            artist("ガゼット", "Gazette, The", false, &[]),
            None,
        )
        .unwrap();
        assert_eq!(g.value, "The Gazette");
        let g = artist_latin(
            "サカナクション",
            artist("サカナクション", "Sakanaction", false, &[]),
            None,
        )
        .unwrap();
        assert_eq!(g.value, "Sakanaction");
        // Non Latin sort names say nothing
        assert_eq!(
            artist_latin(
                "一之瀬剛",
                artist("一之瀬剛", "一之瀬, 剛", true, &[]),
                None
            ),
            None
        );
    }

    #[test]
    fn pseudo_credit_beats_sort_name() {
        let l = artist_latin(
            "一之瀬剛",
            artist("一之瀬剛", "Ichinose, Go", true, &[]),
            Some("Go Ichinose"),
        )
        .unwrap();
        assert_eq!(l.source, LatinSource::PseudoCredit);
        // A pseudo-release credited in Japanese doesn't count
        let l = artist_latin(
            "下川みくに",
            artist("下川みくに", "Shimokawa, Mikuni", true, &[]),
            Some("下川みくに"),
        );
        assert_eq!(l.unwrap().source, LatinSource::SortName);
    }

    /// Credited as ガゼット, the artist is "the GazettE"
    #[test]
    fn credited_under_another_name() {
        let l = artist_latin(
            "ガゼット",
            artist("the GazettE", "GazettE, the", false, &[]),
            Some("ガゼット"),
        );
        let l = l.unwrap();
        assert_eq!(
            (l.value.as_str(), l.source),
            ("the GazettE", LatinSource::ArtistName)
        );
    }

    #[test]
    fn latin_names_need_nothing() {
        assert_eq!(
            artist_latin("Queens of the Stone Age", artist("", "", false, &[]), None),
            None
        );
        assert_eq!(title_latin("POPCORN", Some("POPCORN")), None);
    }

    #[test]
    fn titles() {
        let l = title_latin("カナリア", Some("KANARIA")).unwrap();
        assert_eq!(
            (l.value.as_str(), l.source),
            ("KANARIA", LatinSource::PseudoRelease)
        );
    }

    #[cfg(feature = "kana-romaji")]
    #[test]
    fn kana_romaji() {
        let l = title_latin("カナリア", None).unwrap();
        assert_eq!(l.value, "kanaria");
        assert!(l.guess);
        // Kanji needs a dictionary
        assert_eq!(title_latin("黄泉がえらせて", None), None);
    }

    #[test]
    fn join_phrases() {
        assert_eq!(latin_join_phrase("、"), ", ");
        assert_eq!(latin_join_phrase(" feat. "), " feat. ");
        assert_eq!(latin_join_phrase(""), "");
    }
}
