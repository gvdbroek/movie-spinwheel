//! All persistent state: one small JSON file, written only when something changes.
use crate::Fail;
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::PathBuf, sync::Mutex};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub tmdb: u32,
    pub radarr_id: u32,
    pub title: String,
    pub year: u16,
    pub poster: Option<String>,
    pub available: bool,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Movie,
    Show,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Approved,
    Declined,
    Available,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u32,
    pub kind: Kind,
    /// TMDB id for movies, TVDB id for shows.
    pub ext: u32,
    pub title: String,
    pub year: u16,
    pub poster: Option<String>,
    pub by: String,
    pub status: Status,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Spin {
    pub id: u32,
    /// The wheel as it was when spun, so every browser animates the same thing.
    pub items: Vec<String>,
    pub winner: usize,
    /// Where inside the winning segment the pointer lands (0..1).
    pub offset: f64,
    pub at: u64,
    pub tmdb: u32,
    pub title: String,
    pub year: u16,
    pub poster: Option<String>,
    pub runtime: u32,
    pub genres: Vec<String>,
    pub overview: String,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)] // so files from older versions still load
pub struct Data {
    pub last_id: u32,
    pub picks: Vec<Pick>,
    pub requests: Vec<Request>,
    pub spin: Option<Spin>,
    /// Secret key held in the owner's browser cookie.
    pub owner: Option<String>,
    /// An owner has stepped down before, so the next one has to ask for it.
    pub released: bool,
}

impl Data {
    pub fn release(&mut self) {
        self.owner = None;
        self.released = true;
    }
    pub fn next_id(&mut self) -> u32 {
        self.last_id += 1;
        self.last_id
    }
}

pub struct Store {
    path: PathBuf,
    /// (data, revision). Browsers poll with the revision they already have.
    inner: Mutex<(Data, u64)>,
}

impl Store {
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let data = match fs::read(&path) {
            // Refuse to start on a damaged file rather than overwrite it.
            Ok(raw) => serde_json::from_slice(&raw).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Store { path, inner: Mutex::new((data, crate::now_ms())) })
    }

    pub fn read<R>(&self, f: impl FnOnce(&Data, u64) -> R) -> R {
        let g = self.inner.lock().unwrap();
        f(&g.0, g.1)
    }

    /// Apply a change to a copy, save it, and only then make it live.
    pub fn update<R>(&self, f: impl FnOnce(&mut Data) -> Result<R, Fail>) -> Result<R, Fail> {
        let mut g = self.inner.lock().unwrap();
        let mut next = g.0.clone();
        let out = f(&mut next)?;
        if next != g.0 {
            self.save(&next).map_err(|e| {
                eprintln!("saving {}: {e}", self.path.display());
                Fail(500, "Couldn't save that. Check the data folder on the server.".into())
            })?;
            g.0 = next;
            g.1 += 1;
        }
        Ok(out)
    }

    fn save(&self, data: &Data) -> std::io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec(data)?)?;
        f.sync_all()?;
        fs::rename(&tmp, &self.path)
    }
}
