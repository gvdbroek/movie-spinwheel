//! Minimal Radarr / Sonarr (v3 API) client.
use crate::{store::Kind, Fail};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::{io::BufReader, time::Duration};

pub struct Arr {
    name: &'static str,
    url: String,
    key: String,
    profile: Option<String>,
    root: Option<String>,
    agent: ureq::Agent,
}

#[derive(Deserialize)]
struct Image {
    #[serde(rename = "coverType")]
    cover_type: Option<String>,
    #[serde(rename = "remoteUrl")]
    remote_url: Option<String>,
}

fn poster(images: Vec<Image>) -> Option<String> {
    images
        .into_iter()
        .find(|i| i.cover_type.as_deref() == Some("poster"))
        .and_then(|i| i.remote_url)
        .filter(|u| u.starts_with("https://"))
        // TMDB originals are several MB each; ask for a thumbnail.
        .map(|u| u.replace("/t/p/original/", "/t/p/w342/"))
}

/// One catalog entry. Goes through `RawMovie` so that everything we don't need
/// is dropped per movie while the response is still streaming in.
#[derive(Deserialize)]
#[serde(from = "RawMovie")]
pub struct Movie {
    pub id: u32,
    pub tmdb: u32,
    pub title: String,
    pub year: u16,
    pub poster: Option<String>,
    pub available: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMovie {
    #[serde(default)]
    id: u32,
    #[serde(default)]
    tmdb_id: u32,
    title: String,
    #[serde(default)]
    year: u16,
    has_file: Option<bool>,
    #[serde(default)]
    images: Vec<Image>,
}

impl From<RawMovie> for Movie {
    fn from(r: RawMovie) -> Self {
        Movie {
            id: r.id,
            tmdb: r.tmdb_id,
            title: r.title,
            year: r.year,
            poster: poster(r.images),
            available: r.has_file.unwrap_or(false),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    #[serde(default)]
    pub tmdb_id: u32,
    pub has_file: Option<bool>,
    pub runtime: Option<u32>,
    pub genres: Option<Vec<String>>,
    pub overview: Option<String>,
}

/// A search result, from either service.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// Set when it is already in the library.
    #[serde(default)]
    pub id: u32,
    #[serde(default)]
    tmdb_id: u32,
    #[serde(default)]
    tvdb_id: u32,
    pub title: String,
    #[serde(default)]
    pub year: u16,
    pub overview: Option<String>,
    #[serde(default)]
    images: Vec<Image>,
}

impl Found {
    pub fn ext(&self, kind: Kind) -> u32 {
        match kind {
            Kind::Movie => self.tmdb_id,
            Kind::Show => self.tvdb_id,
        }
    }
    pub fn poster(&mut self) -> Option<String> {
        poster(std::mem::take(&mut self.images))
    }
}

impl Arr {
    pub fn from_env(name: &'static str) -> Result<Option<Self>, String> {
        let var = |s: &str| crate::env(&format!("{}_{s}", name.to_uppercase()));
        let Some(url) = var("URL") else { return Ok(None) };
        if !url.starts_with("http://") {
            return Err(format!("{name} URL must start with http:// (this build has no TLS)"));
        }
        let key = var("API_KEY").ok_or(format!("{} URL is set but its API key is missing", name))?;
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .timeout_connect(Some(Duration::from_secs(5)))
            .http_status_as_error(false)
            .max_idle_connections(0)
            .build();
        Ok(Some(Arr {
            name,
            url: url.trim_end_matches('/').to_string(),
            key,
            profile: var("QUALITY_PROFILE"),
            root: var("ROOT_FOLDER"),
            agent: config.into(),
        }))
    }

    fn unreachable(&self, e: impl std::fmt::Display) -> Fail {
        eprintln!("{}: {e}", self.name);
        Fail(502, format!("Can't reach {} right now.", self.name))
    }

    fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T, Fail> {
        let mut req = self.agent.get(format!("{}/api/v3{path}", self.url)).header("X-Api-Key", &self.key);
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        let mut res = req.call().map_err(|e| self.unreachable(e))?;
        match res.status().as_u16() {
            200..=299 => {}
            401 => return Err(Fail(502, format!("{} rejected the API key.", self.name))),
            404 => return Err(Fail(404, format!("{} doesn't know that title.", self.name))),
            s => return Err(self.unreachable(format!("GET {path}: HTTP {s}"))),
        }
        let body = BufReader::new(res.body_mut().as_reader());
        serde_json::from_reader(body).map_err(|e| self.unreachable(format!("GET {path}: {e}")))
    }

    pub fn catalog(&self) -> Result<Vec<Movie>, Fail> {
        self.get("/movie", &[])
    }

    pub fn details(&self, id: u32) -> Result<Details, Fail> {
        self.get(&format!("/movie/{id}"), &[])
    }

    pub fn search(&self, kind: Kind, term: &str) -> Result<Vec<Found>, Fail> {
        let path = match kind {
            Kind::Movie => "/movie/lookup",
            Kind::Show => "/series/lookup",
        };
        self.get(path, &[("term", term)])
    }

    /// Full record for one title, exactly as the service wants it back when adding.
    pub fn lookup(&self, kind: Kind, ext: u32) -> Result<Value, Fail> {
        match kind {
            Kind::Movie => self.get("/movie/lookup/tmdb", &[("tmdbId", &ext.to_string())]),
            Kind::Show => {
                let mut all: Vec<Value> = self.get("/series/lookup", &[("term", &format!("tvdb:{ext}"))])?;
                all.retain(|v| v["tvdbId"].as_u64() == Some(ext as u64));
                all.pop().ok_or(Fail(404, format!("{} doesn't know that title.", self.name)))
            }
        }
    }

    /// Add a title, monitored, and start searching for it.
    pub fn add(&self, kind: Kind, ext: u32) -> Result<(), Fail> {
        let mut item = self.lookup(kind, ext)?;
        if item["id"].as_u64().unwrap_or(0) > 0 {
            return Ok(()); // already in the library
        }
        let profiles: Vec<Value> = self.get("/qualityprofile", &[])?;
        let profile = profiles
            .iter()
            .find(|p| match &self.profile {
                None => true,
                Some(want) => {
                    p["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(want)) || p["id"].to_string() == *want
                }
            })
            .ok_or(Fail(502, format!("{} has no matching quality profile.", self.name)))?;
        let root = match &self.root {
            Some(r) => json!(r),
            None => {
                let roots: Vec<Value> = self.get("/rootfolder", &[])?;
                roots
                    .first()
                    .map(|r| r["path"].clone())
                    .ok_or(Fail(502, format!("{} has no root folder set up.", self.name)))?
            }
        };
        item["qualityProfileId"] = profile["id"].clone();
        item["rootFolderPath"] = root;
        item["monitored"] = json!(true);
        let path = match kind {
            Kind::Movie => {
                item["minimumAvailability"] = json!("released");
                item["addOptions"] = json!({ "searchForMovie": true });
                "/movie"
            }
            Kind::Show => {
                item["seasonFolder"] = json!(true);
                item["addOptions"] = json!({ "monitor": "all", "searchForMissingEpisodes": true });
                "/series"
            }
        };
        let mut res = self
            .agent
            .post(format!("{}/api/v3{path}", self.url))
            .header("X-Api-Key", &self.key)
            .header("Content-Type", "application/json")
            .send(item.to_string())
            .map_err(|e| self.unreachable(e))?;
        if res.status().is_success() {
            return Ok(());
        }
        let text = res.body_mut().read_to_string().unwrap_or_default();
        eprintln!("{}: add failed: HTTP {} {text}", self.name, res.status());
        let why = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v[0]["errorMessage"].as_str().map(String::from))
            .unwrap_or_else(|| format!("HTTP {}", res.status().as_u16()));
        Err(Fail(502, format!("{} wouldn't add it: {why}", self.name)))
    }
}
