//! Songs kept on the device without asking, in case it's offline and nothing
//! was downloaded: the most played, and the newest in the library

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// Most played kept
const TOP: usize = 100;
/// Kept until they fall below this, so the end of the list doesn't keep swapping
const STAYS: usize = 125;
const NEWEST: usize = 50;
/// What counts as lately
pub const DAYS: u32 = 90;
/// Heard less than this much of a song in all isn't liking it
const LEAST: f64 = 0.5;

/// Song ids to keep, likeliest first. `lately` and `ever` are what
/// `/api/listens/stats` says, `had` what was picked last time
pub fn pick(library: &Value, lately: &Value, ever: &Value, had: &[i64]) -> Vec<i64> {
    let tracks: HashMap<i64, &Value> = list(&library["tracks"])
        .filter(|t| list(&t["renditions"]).next().is_some())
        .filter_map(|t| Some((t["id"].as_i64()?, t)))
        .collect();
    let had: HashSet<i64> = had.iter().copied().collect();

    // By times through, so long songs aren't favored
    let ranked = |stats: &Value| {
        let mut plays: Vec<(f64, i64)> = list(&stats["tracks"])
            .filter_map(|s| {
                let id = s["trackId"].as_i64()?;
                let length = tracks.get(&id)?["durationMs"].as_f64().unwrap_or(0.0) / 1000.0;
                let length = if length > 0.0 { length } else { 200.0 };
                Some((s["seconds"].as_f64()? / length, id))
            })
            .filter(|(plays, _)| *plays >= LEAST)
            .collect();
        plays.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        plays.into_iter().map(|(_, id)| id)
    };
    let mut seen = HashSet::new();
    let mut picks: Vec<i64> = ranked(lately)
        .chain(ranked(ever))
        .filter(|id| seen.insert(*id))
        .take(STAYS)
        .enumerate()
        .filter(|(place, id)| *place < TOP || had.contains(id))
        .map(|(_, id)| id)
        .collect();

    let mut newest: Vec<(&str, i64)> = tracks
        .iter()
        .map(|(&id, t)| (t["createdAt"].as_str().unwrap_or_default(), id))
        .collect();
    newest.sort_unstable_by(|a, b| b.cmp(a));
    let picked: HashSet<i64> = picks.iter().copied().collect();
    picks.extend(
        newest
            .into_iter()
            .take(NEWEST)
            .map(|(_, id)| id)
            .filter(|id| !picked.contains(id)),
    );
    picks
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Songs 1 to `n`, 100 seconds each, added in order
    fn library(n: i64) -> Value {
        let tracks: Vec<Value> = (1..=n)
            .map(|id| {
                json!({ "id": id, "durationMs": 100_000, "createdAt": format!("2026-01-01 {id:05}"),
                    "renditions": [{ "kind": "opus", "assetId": id }] })
            })
            .collect();
        json!({ "tracks": tracks })
    }

    /// Each song heard this many seconds
    fn stats(heard: impl IntoIterator<Item = (i64, i64)>) -> Value {
        let tracks: Vec<Value> = heard
            .into_iter()
            .map(|(id, seconds)| json!({ "trackId": id, "seconds": seconds }))
            .collect();
        json!({ "tracks": tracks })
    }

    #[test]
    fn most_played_then_newest() {
        let mut library = library(300);
        // Ten times as long, so the same seconds are fewer plays
        library["tracks"][2]["durationMs"] = json!(1_000_000);
        let lately = stats([(1, 200), (2, 900), (3, 1000), (4, 10), (999, 5000)]);
        let ever = stats([(1, 200), (2, 900), (3, 1000), (5, 9000), (4, 10)]);
        let picks = pick(&library, &lately, &ever, &[]);
        // Lately first, then ever. Skipped after a moment or deleted aren't there
        assert_eq!(picks[..4], [2, 1, 3, 5]);
        assert_eq!(picks[4..], (251..=300).rev().collect::<Vec<_>>());
    }

    #[test]
    fn stays_until_well_out_of_the_top() {
        let library = library(400);
        // 1 the most played, then down
        let lately = stats((1..=200).map(|id| (id, 100_000 - id)));
        let picks = pick(&library, &lately, &stats([]), &[]);
        assert_eq!(picks.len(), TOP + NEWEST);
        assert!(picks.contains(&100) && !picks.contains(&101));
        let picks = pick(&library, &lately, &stats([]), &[110, 126]);
        assert_eq!(picks.len(), TOP + 1 + NEWEST);
        assert!(picks.contains(&110) && !picks.contains(&126));
        assert!(picks.contains(&100), "nothing in the top is pushed out");
    }

    #[test]
    fn nothing_played_or_nothing_there() {
        assert_eq!(pick(&library(3), &json!({}), &json!({}), &[]), [3, 2, 1]);
        assert!(pick(&json!({}), &stats([(1, 500)]), &json!({}), &[1]).is_empty());
    }
}
