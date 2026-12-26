//! MusicBrainz and Cover Art Archive over http, at most one MusicBrainz
//! request a second as its rules ask

use std::time::{Duration, Instant};

use reqwest::{Client, StatusCode};
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;

use crate::{
    Result,
    flac::{MAX_PICTURE, Picture},
    metadata::{DiscMetadata, MbDiscLookup, MbRelease, ReleaseCandidate},
    toc::Toc,
};

const MB: &str = "https://musicbrainz.org/ws/2";
const CAA: &str = "https://coverartarchive.org";
const GAP: Duration = Duration::from_millis(1100);
/// It turns requests away at random when it's busy, so a few in a row is normal
const ATTEMPTS: u32 = 8;
const MAX_WAIT: Duration = Duration::from_secs(5);
/// Everything names need: credits with aliases, tracks, the group, translations
const RELEASE_INC: &str =
    "artist-credits+labels+recordings+release-groups+aliases+release-rels+discids";

pub struct MusicBrainz {
    http: Client,
    last: Mutex<Option<Instant>>,
}

impl MusicBrainz {
    /// `user_agent` like "my-music/0.1 ( https://github.com/tsar-boomba/my-music )"
    pub fn new(user_agent: &str) -> Result<Self> {
        Ok(Self::with_client(
            Client::builder()
                .user_agent(user_agent)
                .timeout(Duration::from_secs(30))
                .build()?,
        ))
    }

    /// The client must already send a User-Agent MusicBrainz will accept
    pub fn with_client(http: Client) -> Self {
        Self {
            http,
            last: Mutex::new(None),
        }
    }

    async fn get<T: DeserializeOwned>(&self, url: &str) -> Result<Option<T>> {
        for attempt in 1..=ATTEMPTS {
            {
                let mut last = self.last.lock().await;
                if let Some(at) = *last {
                    tokio::time::sleep(GAP.saturating_sub(at.elapsed())).await;
                }
                *last = Some(Instant::now());
            }
            let res = self
                .http
                .get(url)
                .header("Accept", "application/json")
                .send()
                .await?;
            match res.status() {
                StatusCode::NOT_FOUND => return Ok(None),
                StatusCode::SERVICE_UNAVAILABLE
                | StatusCode::TOO_MANY_REQUESTS
                | StatusCode::BAD_GATEWAY
                | StatusCode::GATEWAY_TIMEOUT
                    if attempt < ATTEMPTS =>
                {
                    let asked = res
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()?.parse().ok())
                        .map_or(Duration::ZERO, Duration::from_secs);
                    let wait = asked.max(GAP * attempt / 2).min(MAX_WAIT);
                    tokio::time::sleep(wait).await;
                }
                _ => return Ok(Some(res.error_for_status()?.json().await?)),
            }
        }
        unreachable!()
    }

    /// Releases with this disc, by disc id or else a similar TOC
    pub async fn releases(&self, toc: &Toc) -> Result<Vec<MbRelease>> {
        let (Some(id), Some(toc_param)) = (toc.musicbrainz_id(), toc.musicbrainz_toc()) else {
            return Ok(Vec::new());
        };
        let url = format!(
            "{MB}/discid/{id}?toc={toc_param}&cdstubs=no&inc=artist-credits+labels+recordings+release-groups&fmt=json"
        );
        Ok(self
            .get::<MbDiscLookup>(&url)
            .await?
            .map(|l| l.releases)
            .unwrap_or_default())
    }

    /// For a picker. Exact disc id matches first
    pub async fn candidates(&self, toc: &Toc) -> Result<Vec<ReleaseCandidate>> {
        let mut c: Vec<_> = self
            .releases(toc)
            .await?
            .iter()
            .filter(|r| !r.is_pseudo())
            .filter_map(|r| ReleaseCandidate::from_release(r, toc))
            .collect();
        c.sort_by_key(|c| !c.exact);
        Ok(c)
    }

    pub async fn release(&self, id: &str) -> Result<Option<MbRelease>> {
        self.get(&format!("{MB}/release/{id}?inc={RELEASE_INC}&fmt=json"))
            .await
    }

    /// Latin script pseudo-release for a release: linked as its translation,
    /// else one in the same release group with the same track count.
    /// English translations before romaji transliterations
    pub async fn pseudo_release(
        &self,
        release: &MbRelease,
        toc: &Toc,
    ) -> Result<Option<MbRelease>> {
        use crate::names::is_latin;
        let medium = release.medium_for(toc);
        let all_latin = is_latin(&release.title)
            && medium.is_some_and(|m| m.tracks.iter().all(|t| is_latin(&t.title)));
        if all_latin {
            return Ok(None);
        }
        let tracks = medium.map(|m| m.tracks.len());
        let fits = |p: &MbRelease| {
            p.is_pseudo()
                && p.is_latin_script()
                && p.media.iter().any(|m| Some(m.tracks.len()) == tracks)
        };
        let english = |p: &MbRelease| {
            p.text_representation
                .as_ref()
                .and_then(|t| t.language.as_deref())
                == Some("eng")
        };

        let mut found = Vec::new();
        for id in release.translation_ids().take(3) {
            if let Some(p) = self.release(id).await?
                && fits(&p)
            {
                found.push(p);
            }
        }
        if found.is_empty()
            && let Some(rg) = &release.release_group
        {
            let url = format!(
                "{MB}/release?release-group={}&status=pseudo-release&inc=artist-credits+recordings&limit=25&fmt=json",
                rg.id
            );
            #[derive(serde::Deserialize)]
            struct Browse {
                #[serde(default)]
                releases: Vec<MbRelease>,
            }
            if let Some(b) = self.get::<Browse>(&url).await? {
                found.extend(b.releases.into_iter().filter(fits));
            }
        }
        found.sort_by_key(|p| !english(p));
        Ok(found.into_iter().next())
    }

    /// Everything for one release of the disc, Latin names included
    pub async fn disc_metadata(&self, release_id: &str, toc: &Toc) -> Result<Option<DiscMetadata>> {
        let Some(release) = self.release(release_id).await? else {
            return Ok(None);
        };
        let pseudo = self.pseudo_release(&release, toc).await?;
        Ok(DiscMetadata::new(&release, pseudo.as_ref(), toc))
    }

    /// Front cover, the 1200px one when there is, else the release group's
    pub async fn front_cover(&self, meta: &DiscMetadata) -> Result<Option<Picture>> {
        let mut urls = Vec::new();
        for size in ["front-1200", "front-500", "front"] {
            urls.push(format!("{CAA}/release/{}/{size}", meta.release_id));
        }
        if let Some(rg) = &meta.release_group_id {
            urls.push(format!("{CAA}/release-group/{rg}/front-1200"));
            urls.push(format!("{CAA}/release-group/{rg}/front"));
        }
        for url in urls {
            let Ok(res) = self.http.get(&url).send().await else {
                continue;
            };
            if !res.status().is_success() {
                continue;
            }
            let mime = res
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("image/jpeg")
                .to_owned();
            match res.bytes().await {
                Ok(data) if data.len() <= MAX_PICTURE => {
                    let data = data.to_vec();
                    return Ok(Some(Picture { mime, data }));
                }
                _ => continue,
            }
        }
        Ok(None)
    }
}
