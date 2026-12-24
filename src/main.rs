mod arr;
mod store;

use arr::{Arr, Movie};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::Read,
    sync::{Arc, Mutex, RwLock},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use store::{Kind, Pick, Request, Spin, Status, Store};
use tiny_http::{Header, Method, Response, Server};

const CATALOG_TTL: Duration = Duration::from_secs(600);
/// Shortest gap between catalog fetches, whether asked for by hand or after a failure.
const CATALOG_MIN_GAP: Duration = Duration::from_secs(15);
/// Matches the length of the animation in app.js.
const SPIN_MS: u64 = 6500;
const MAX_PICKS: usize = 100;
const MAX_REQUESTS: usize = 200;

/// An error to show to the visitor: HTTP status and message.
pub struct Fail(pub u16, pub String);

fn fail<T>(code: u16, msg: &str) -> Result<T, Fail> {
    Err(Fail(code, msg.into()))
}

pub fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn random() -> u64 {
    let mut b = [0u8; 8];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
    u64::from_ne_bytes(b)
}

#[derive(Default)]
struct Catalog {
    movies: Vec<Movie>,
    loaded: Option<Instant>,
    tried: Option<Instant>,
    error: Option<String>,
}

struct App {
    store: Store,
    radarr: Arr,
    sonarr: Option<Arr>,
    auto: bool,
    catalog: RwLock<Catalog>,
    /// Held while fetching the catalog, so concurrent visitors cause one fetch.
    fetching: Mutex<()>,
    /// Held while a spin is being decided.
    spinning: Mutex<()>,
}

enum Reply {
    Json(Value),
    /// The shared state, or nothing if the browser already has this revision.
    State(Option<u64>),
    /// The state, plus the owner key for the browser that just became the owner.
    Claimed(String),
    File(&'static str, &'static str),
}

type Res = Result<Reply, Fail>;

impl App {
    fn arr(&self, kind: Kind) -> Result<&Arr, Fail> {
        match kind {
            Kind::Movie => Ok(&self.radarr),
            Kind::Show => self.sonarr.as_ref().ok_or(Fail(400, "Shows aren't set up on this server.".into())),
        }
    }

    /// Fetch the catalog if it is missing, old, or a refresh was asked for.
    fn load_catalog(&self, force: bool) -> Result<(), Fail> {
        let _one = self.fetching.lock().unwrap();
        {
            let c = self.catalog.read().unwrap();
            let stale = c.error.is_some() || c.loaded.is_none_or(|t| t.elapsed() > CATALOG_TTL);
            let recent = c.tried.is_some_and(|t| t.elapsed() < CATALOG_MIN_GAP);
            if recent || !(stale || force) {
                return Ok(());
            }
        }
        let got = self.radarr.catalog();
        let mut c = self.catalog.write().unwrap();
        c.tried = Some(Instant::now());
        match got {
            Err(e) => {
                c.error = Some(e.1);
                return Ok(());
            }
            Ok(mut movies) => {
                movies.sort_by_cached_key(|m| (!m.available, m.title.to_lowercase()));
                movies.shrink_to_fit();
                c.movies = movies;
                c.loaded = c.tried;
                c.error = None;
            }
        }
        drop(c);
        let c = self.catalog.read().unwrap();
        self.store.update(|d| {
            for p in &mut d.picks {
                let m = c.movies.iter().find(|m| m.tmdb == p.tmdb);
                p.available = m.is_some_and(|m| m.available);
                if let Some(m) = m {
                    p.radarr_id = m.id;
                }
            }
            for r in &mut d.requests {
                if r.kind == Kind::Movie
                    && r.status != Status::Available
                    && c.movies.iter().any(|m| m.tmdb == r.ext && m.available)
                {
                    r.status = Status::Available;
                }
            }
            Ok(())
        })
    }

    /// `None` means nothing changed since revision `have`.
    fn state(&self, have: Option<u64>, key: &str) -> Option<Value> {
        self.store.read(|d, rev| {
            if have == Some(rev) {
                return None;
            }
            // Never send `d.owner` itself: it is the key.
            let owner = match &d.owner {
                Some(k) if k == key => "me",
                Some(_) => "other",
                None if d.released => "open",
                None => "never",
            };
            Some(json!({
                "rev": rev,
                "picks": d.picks,
                "requests": d.requests,
                "spin": d.spin,
                "shows": self.sonarr.is_some(),
                "owner": owner,
                "auto": self.auto,
            }))
        })
    }

    fn movies(&self, q: &str, limit: usize, force: bool) -> Res {
        self.load_catalog(force)?;
        let c = self.catalog.read().unwrap();
        if c.loaded.is_none() {
            return Err(Fail(502, c.error.clone().unwrap_or_default()));
        }
        let q = q.trim().to_lowercase();
        let mut total = 0;
        let mut items = Vec::new();
        for m in c.movies.iter().filter(|m| q.is_empty() || m.title.to_lowercase().contains(&q)) {
            total += 1;
            if items.len() < limit {
                items.push(json!({
                    "tmdb": m.tmdb, "title": m.title, "year": m.year,
                    "poster": m.poster, "available": m.available,
                }));
            }
        }
        Ok(Reply::Json(json!({ "items": items, "total": total, "warning": c.error })))
    }

    fn add_pick(&self, tmdb: u32) -> Res {
        self.load_catalog(false)?;
        let c = self.catalog.read().unwrap();
        let Some(m) = c.movies.iter().find(|m| m.tmdb == tmdb) else {
            return fail(404, "That movie isn't in Radarr.");
        };
        if !m.available {
            return fail(409, "That movie hasn't been downloaded yet, so it can't go on the wheel.");
        }
        self.store.update(|d| {
            if d.picks.iter().any(|p| p.tmdb == tmdb) {
                return Ok(()); // someone else just added it
            }
            if d.picks.len() >= MAX_PICKS {
                return fail(409, "The wheel is full. Remove something first.");
            }
            d.picks.push(Pick {
                tmdb,
                radarr_id: m.id,
                title: m.title.clone(),
                year: m.year,
                poster: m.poster.clone(),
                available: true,
            });
            Ok(())
        })?;
        Ok(Reply::State(None))
    }

    fn spin(&self) -> Res {
        let Ok(_one) = self.spinning.try_lock() else {
            return fail(409, "The wheel is already spinning.");
        };
        if self.store.read(|d, _| d.spin.as_ref().is_some_and(|s| now_ms().abs_diff(s.at) < SPIN_MS)) {
            return fail(409, "The wheel is already spinning.");
        }
        loop {
            let mut picks = self.store.read(|d, _| d.picks.clone());
            picks.retain(|p| p.available);
            if picks.is_empty() {
                return fail(409, "Nothing on the wheel is available to watch.");
            }
            let winner = (random() % picks.len() as u64) as usize;
            let p = &picks[winner];
            // Check just the winner with Radarr: far cheaper than reloading the catalog.
            let details = match self.radarr.details(p.radarr_id) {
                Ok(d) if d.tmdb_id == p.tmdb && d.has_file == Some(true) => Some(d),
                Ok(_) | Err(Fail(404, _)) => {
                    self.store.update(|d| {
                        d.picks.iter_mut().filter(|x| x.tmdb == p.tmdb).for_each(|x| x.available = false);
                        Ok(())
                    })?;
                    continue;
                }
                Err(_) => None, // Radarr is down: spin with what we last knew
            };
            let (runtime, genres, overview) = details.map_or_else(Default::default, |d| {
                (d.runtime.unwrap_or(0), d.genres.unwrap_or_default(), d.overview.unwrap_or_default())
            });
            self.store.update(|d| {
                let id = d.next_id();
                d.spin = Some(Spin {
                    id,
                    items: picks.iter().map(|p| p.title.clone()).collect(),
                    winner,
                    offset: 0.12 + 0.76 * (random() % 1000) as f64 / 1000.0,
                    at: now_ms(),
                    tmdb: p.tmdb,
                    title: p.title.clone(),
                    year: p.year,
                    poster: p.poster.clone(),
                    runtime,
                    genres,
                    overview,
                });
                Ok(())
            })?;
            return Ok(Reply::State(None));
        }
    }

    fn search(&self, kind: Kind, q: &str) -> Res {
        if q.trim().is_empty() {
            return fail(400, "Type a title to search for.");
        }
        let mut found = self.arr(kind)?.search(kind, q.trim())?;
        found.retain(|f| f.ext(kind) > 0);
        found.truncate(20);
        let c = self.catalog.read().unwrap();
        let items: Vec<Value> = self.store.read(|d, _| {
            found
                .iter_mut()
                .map(|f| {
                    let ext = f.ext(kind);
                    let known = kind == Kind::Movie && c.movies.iter().any(|m| m.tmdb == ext);
                    let asked = d.requests.iter().find(|r| r.kind == kind && r.ext == ext);
                    json!({
                        "kind": kind, "ext": ext, "title": f.title, "year": f.year,
                        "overview": f.overview, "poster": f.poster(),
                        "library": f.id > 0 || known, "status": asked.map(|r| r.status),
                    })
                })
                .collect()
        });
        Ok(Reply::Json(json!({ "items": items })))
    }

    fn request(&self, kind: Kind, ext: u32, by: &str) -> Res {
        // Title and poster come from the service, not from the visitor.
        let found = self.arr(kind)?.lookup(kind, ext)?;
        let mut found: arr::Found =
            serde_json::from_value(found).map_err(|_| Fail(502, "Got an unexpected answer about that title.".into()))?;
        if found.ext(kind) != ext {
            return fail(404, "Couldn't find that title.");
        }
        if found.id > 0 {
            return fail(409, "That's already in the library.");
        }
        let id = self.store.update(|d| {
            if let Some(r) = d.requests.iter().find(|r| r.kind == kind && r.ext == ext) {
                return fail(409, if r.status == Status::Declined { "That one was declined." } else { "Already requested." });
            }
            if d.requests.len() >= MAX_REQUESTS {
                // Make room by dropping the oldest finished request.
                match d.requests.iter().position(|r| r.status != Status::Pending) {
                    Some(i) => drop(d.requests.remove(i)),
                    None => return fail(409, "Too many open requests right now."),
                }
            }
            let id = d.next_id();
            d.requests.push(Request {
                id,
                kind,
                ext,
                title: found.title.clone(),
                year: found.year,
                poster: found.poster(),
                by: by.trim().chars().take(40).collect(),
                status: Status::Pending,
            });
            Ok(id)
        })?;
        if self.auto {
            // On failure it simply stays pending, for the owner to retry.
            let _ = self.approve(id);
        }
        Ok(Reply::State(None))
    }

    fn approve(&self, id: u32) -> Result<(), Fail> {
        let r = self
            .store
            .read(|d, _| d.requests.iter().find(|r| r.id == id).cloned())
            .ok_or(Fail(404, "That request is gone.".into()))?;
        self.arr(r.kind)?.add(r.kind, r.ext)?;
        self.set_status(id, Status::Approved)
    }

    fn set_status(&self, id: u32, status: Status) -> Result<(), Fail> {
        self.store.update(|d| {
            d.requests.iter_mut().filter(|r| r.id == id).for_each(|r| r.status = status);
            Ok(())
        })
    }

    fn is_owner(&self, key: &str) -> bool {
        !key.is_empty() && self.store.read(|d, _| d.owner.as_deref() == Some(key))
    }

    fn claim(&self, key: &str) -> Res {
        if self.is_owner(key) {
            return Ok(Reply::State(None));
        }
        let new = format!("{:016x}{:016x}", random(), random());
        self.store.update(|d| {
            if d.owner.is_some() {
                return fail(409, "Someone else is already the owner.");
            }
            d.owner = Some(new.clone());
            Ok(())
        })?;
        Ok(Reply::Claimed(new))
    }
}

#[derive(Deserialize)]
struct PickBody {
    tmdb: u32,
}
#[derive(Deserialize)]
struct RequestBody {
    kind: Kind,
    ext: u32,
    #[serde(default)]
    by: String,
}
#[derive(Deserialize)]
struct DecideBody {
    id: u32,
    action: String,
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 2;
            }
            None => out.push(if b[i] == b'+' { b' ' } else { b[i] }),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn param(query: &str, key: &str) -> Option<String> {
    query.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| unescape(v))
}

fn header(req: &tiny_http::Request, name: &'static str) -> String {
    req.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.to_string()).unwrap_or_default()
}

fn owner_key(req: &tiny_http::Request) -> String {
    let cookies = header(req, "Cookie");
    cookies.split(';').find_map(|c| c.trim().strip_prefix("spinwheel_owner=")).unwrap_or_default().to_string()
}

fn body<T: serde::de::DeserializeOwned>(req: &mut tiny_http::Request) -> Result<T, Fail> {
    // Insisting on JSON also stops other websites from posting here cross-origin.
    if !header(req, "Content-Type").starts_with("application/json") {
        return fail(415, "Expected JSON.");
    }
    let mut raw = Vec::new();
    let read = req.as_reader().take(4096).read_to_end(&mut raw);
    read.ok().and_then(|_| serde_json::from_slice(&raw).ok()).ok_or(Fail(400, "Bad request.".into()))
}

fn route(app: &App, req: &mut tiny_http::Request) -> Res {
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let kind = || match param(query, "kind").as_deref() {
        Some("show") => Kind::Show,
        _ => Kind::Movie,
    };
    match (req.method().clone(), path) {
        (Method::Get, "/") => Ok(Reply::File("text/html; charset=utf-8", include_str!("../static/index.html"))),
        (Method::Get, "/app.js") => Ok(Reply::File("text/javascript; charset=utf-8", include_str!("../static/app.js"))),
        (Method::Get, "/style.css") => Ok(Reply::File("text/css; charset=utf-8", include_str!("../static/style.css"))),
        (Method::Get, "/api/state") => Ok(Reply::State(param(query, "rev").and_then(|r| r.parse().ok()))),
        (Method::Get, "/api/movies") => {
            let limit = param(query, "limit").and_then(|l| l.parse().ok()).unwrap_or(48).min(480);
            app.movies(&param(query, "q").unwrap_or_default(), limit, param(query, "refresh").is_some())
        }
        (Method::Get, "/api/search") => app.search(kind(), &param(query, "q").unwrap_or_default()),
        (Method::Post, "/api/picks/add") => app.add_pick(body::<PickBody>(req)?.tmdb),
        (Method::Post, "/api/picks/remove") => {
            let tmdb = body::<PickBody>(req)?.tmdb;
            app.store.update(|d| {
                d.picks.retain(|p| p.tmdb != tmdb);
                Ok(())
            })?;
            Ok(Reply::State(None))
        }
        (Method::Post, "/api/spin") => {
            body::<Value>(req)?;
            app.spin()
        }
        (Method::Post, "/api/requests/add") => {
            let b: RequestBody = body(req)?;
            app.request(b.kind, b.ext, &b.by)
        }
        (Method::Post, "/api/requests/decide") => {
            let b: DecideBody = body(req)?;
            if !app.is_owner(&owner_key(req)) {
                return fail(403, "Only the owner can do that.");
            }
            match b.action.as_str() {
                "approve" => app.approve(b.id)?,
                "decline" => app.set_status(b.id, Status::Declined)?,
                "remove" => app.store.update(|d| {
                    d.requests.retain(|r| r.id != b.id);
                    Ok(())
                })?,
                _ => return fail(400, "Bad request."),
            }
            Ok(Reply::State(None))
        }
        (Method::Post, "/api/owner/claim") => {
            body::<Value>(req)?;
            app.claim(&owner_key(req))
        }
        (Method::Post, "/api/owner/release") => {
            body::<Value>(req)?;
            let key = owner_key(req);
            app.store.update(|d| {
                if key.is_empty() || d.owner.as_ref() != Some(&key) {
                    return fail(403, "Only the owner can do that.");
                }
                d.release();
                Ok(())
            })?;
            Ok(Reply::State(None))
        }
        _ => fail(404, "Not found."),
    }
}

fn serve(app: &App, server: &Server) {
    while let Ok(mut req) = server.recv() {
        let h = |k: &str, v: &str| Header::from_bytes(k, v).unwrap();
        let mut cookie = None;
        let (code, ctype, cache, data) = match route(app, &mut req) {
            Ok(Reply::File(t, s)) => (200, t, "max-age=300", s.as_bytes().to_vec()),
            Ok(Reply::Json(v)) => (200, "application/json", "no-store", v.to_string().into_bytes()),
            Ok(Reply::State(have)) => {
                let key = owner_key(&req);
                // Browsers cap cookies at 400 days, so renew it whenever the owner loads the page.
                if have.is_none() && app.is_owner(&key) {
                    cookie = Some(key.clone());
                }
                match app.state(have, &key) {
                    Some(v) => (200, "application/json", "no-store", v.to_string().into_bytes()),
                    None => (204, "application/json", "no-store", Vec::new()),
                }
            }
            Ok(Reply::Claimed(key)) => {
                let v = app.state(None, &key).unwrap_or_default();
                cookie = Some(key);
                (200, "application/json", "no-store", v.to_string().into_bytes())
            }
            Err(Fail(c, m)) => (c, "application/json", "no-store", json!({ "error": m }).to_string().into_bytes()),
        };
        let mut res = Response::from_data(data)
            .with_status_code(code)
            .with_header(h("Content-Type", ctype))
            .with_header(h("Cache-Control", cache))
            .with_header(h("X-Content-Type-Options", "nosniff"))
            .with_header(h(
                "Content-Security-Policy",
                "default-src 'self'; img-src 'self' https: data:; frame-ancestors 'none'",
            ));
        if let Some(key) = cookie {
            let v = format!("spinwheel_owner={key}; Path=/; Max-Age=34560000; HttpOnly; SameSite=Strict");
            res.add_header(h("Set-Cookie", &v));
        }
        let _ = req.respond(res);
    }
}

fn run() -> Result<(), String> {
    let dir = env("DATA_DIR").unwrap_or("/data".into());
    let store = Store::open(std::path::Path::new(&dir).join("spinwheel.json"))?;
    if std::env::args().nth(1).as_deref() == Some("reset-owner") {
        store
            .update(|d| {
                d.release();
                Ok(())
            })
            .map_err(|e| e.1)?;
        println!("Done. Once the app is started again, anyone can become the owner on the request page.");
        return Ok(());
    }
    let radarr = Arr::from_env("Radarr")?.ok_or("RADARR_URL is not set")?;
    let app = Arc::new(App {
        store,
        radarr,
        sonarr: Arr::from_env("Sonarr")?,
        auto: env("AUTO_APPROVE").is_some_and(|v| v == "true" || v == "1"),
        catalog: Default::default(),
        fetching: Mutex::new(()),
        spinning: Mutex::new(()),
    });
    let addr = format!("0.0.0.0:{}", env("PORT").unwrap_or("8080".into()));
    let server = Arc::new(Server::http(&addr).map_err(|e| format!("listening on {addr}: {e}"))?);
    println!("spinwheel listening on {addr}");
    // A few workers, so one slow Radarr answer doesn't hold up everyone else.
    for _ in 0..3 {
        let (app, server) = (app.clone(), server.clone());
        thread::Builder::new().stack_size(256 << 10).spawn(move || serve(&app, &server)).map_err(|e| e.to_string())?;
    }
    serve(&app, &server);
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("spinwheel: {e}");
        std::process::exit(1);
    }
}
