use serde::Serialize;
use sqlx::prelude::*;

use super::Error;

#[derive(Debug, FromRow, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Artist.ts")]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub id: i64,
    pub name: String,
    pub sort_name: Option<String>,
    pub link: Option<String>,
    pub image_asset_id: Option<i64>,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub created_at: jiff::civil::DateTime,
    #[ts(type = "string")]
    #[sqlx(try_from = "jiff_sqlx::DateTime")]
    pub updated_at: jiff::civil::DateTime,
}

impl Artist {
    pub async fn get_all(
        executor: impl Executor<'_, Database = super::DB>,
    ) -> Result<Vec<Self>, Error> {
        sqlx::query_as!(Artist, "SELECT * FROM artists")
            .fetch_all(executor)
            .await
            .map_err(|e| Error::Select("artists", e))
    }

    /// Returns the id of the artist with this name ignoring case, creating it if needed
    pub async fn find_or_create(name: &str, conn: &mut super::Conn) -> Result<(i64, bool), Error> {
        if let Some(id) = sqlx::query_scalar!(
            "SELECT id FROM artists WHERE name = $1 COLLATE NOCASE ORDER BY id LIMIT 1",
            name
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| Error::Select("artists", e))?
        {
            return Ok((id, false));
        }

        let id = sqlx::query!("INSERT INTO artists (name) VALUES ($1)", name)
            .execute(&mut *conn)
            .await
            .map_err(|e| Error::Insert("artists", e))?
            .last_insert_rowid();
        Ok((id, true))
    }
}

/// Splits a tag like "A & B feat. C" into names, one artist per entry
pub fn split_names(raw: &str) -> Vec<String> {
    let mut names = Vec::new();
    for part in raw.split(['\0', ';', ',']) {
        for part in split_words(part, &[" & ", " feat. ", " feat ", " ft. ", " featuring "]) {
            push_name(&mut names, part);
        }
    }
    names
}

/// Artists credited in a title like "Song feat. A" or "Song (ft. A & B)"
pub fn featured_in_title(title: &str) -> Vec<String> {
    let lower = title.to_lowercase();
    let Some(start) = ["feat. ", "ft. ", "featuring "]
        .iter()
        .filter_map(|marker| {
            let at = lower.find(marker)?;
            // Only whole words
            let word_start = at == 0 || !lower[..at].ends_with(char::is_alphanumeric);
            word_start.then_some(at + marker.len())
        })
        .min()
    else {
        return Vec::new();
    };
    let rest = &title[start..];
    let end = rest.find([')', ']']).unwrap_or(rest.len());
    split_names(&rest[..end])
}

/// Adds names not already in the list, ignoring case
pub fn merge_names(names: &mut Vec<String>, more: Vec<String>) {
    for name in more {
        push_name(names, &name);
    }
}

fn push_name(names: &mut Vec<String>, name: &str) {
    let name = normalize(name);
    if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
        names.push(name);
    }
}

/// Undoes styled letters like "𝚆.𝙳. 𝙶𝚊𝚜𝚝𝚎𝚛", other unicode is kept as is
fn normalize(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        // Mathematical Alphanumeric Symbols
        if ('\u{1D400}'..='\u{1D7FF}').contains(&c) {
            out.extend(std::iter::once(c).nfkc());
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Splits on any of the separators, ignoring case
fn split_words<'a>(s: &'a str, separators: &[&str]) -> Vec<&'a str> {
    let lower = s.to_lowercase();
    // Lowercasing can change byte lengths, don't split then
    if lower.len() != s.len() {
        return vec![s];
    }
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < s.len() {
        if let Some(sep) = separators.iter().find(|sep| lower[i..].starts_with(*sep)) {
            parts.push(&s[start..i]);
            i += sep.len();
            start = i;
        } else {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    parts.push(&s[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits() {
        assert_eq!(
            split_names("Toby Fox & insaneintherainmusic"),
            ["Toby Fox", "insaneintherainmusic"]
        );
        assert_eq!(
            split_names("𝚆.𝙳. 𝙶𝚊𝚜𝚝𝚎𝚛, Audacitation"),
            ["W.D. Gaster", "Audacitation"]
        );
        assert_eq!(split_names("A feat. B; a"), ["A", "B"]);
        assert_eq!(split_names("Toby Fox"), ["Toby Fox"]);
        assert_eq!(split_names("Björk & Ólafur"), ["Björk", "Ólafur"]);
    }

    #[test]
    fn featured() {
        assert_eq!(
            featured_in_title("Rakuichi Buster feat. Rakuichi"),
            ["Rakuichi"]
        );
        assert_eq!(featured_in_title("Song (ft. A & B) [Remix]"), ["A", "B"]);
        assert!(featured_in_title("Software").is_empty());
        assert!(featured_in_title("Garden of Hopes and Dreams").is_empty());
    }
}
