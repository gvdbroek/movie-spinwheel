"""A stand-in for Radarr and Sonarr, for the tests and for trying the app without either.

    python3 tests/fake_arr.py 7878 [number of extra movies]     (API key: test)
"""
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

TITLES = ["Alien", "Amélie", "Blade Runner", "Casablanca", "Die Hard", "Fargo", "Heat", "Jaws",
          "Paddington 2", "The Lord of the Rings: The Fellowship of the Ring", "Dune: Part Three", "Zodiac"]


def movie(i, title, has_file):
    return {"id": i, "tmdbId": 1000 + i, "title": title, "year": 1980 + i % 45, "runtime": 100 + i % 60,
            "hasFile": has_file, "genres": ["Drama", "Thriller"], "overview": f"The story of {title}. " * 12,
            "images": [{"coverType": "fanart", "remoteUrl": "https://image.tmdb.org/t/p/original/f.jpg"},
                       {"coverType": "poster", "remoteUrl": f"https://image.tmdb.org/t/p/original/{i}.jpg"}],
            "movieFile": {"mediaInfo": {"audio": "x" * 1500}}}


class Fake(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, port=0, extra=0):
        self.movies = [movie(i, t, t != "Dune: Part Three") for i, t in enumerate(TITLES, 1)]
        self.movies += [movie(i, f"Filler {i}", i % 3 > 0) for i in range(100, 100 + extra)]
        self.added, self.calls, self.down = [], [], False
        super().__init__(("0.0.0.0", port), Handler)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a): pass

    def send(self, code, data):
        raw = json.dumps(data).encode()
        self.send_response(code)
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def handle_one(self):
        s, url = self.server, urlsplit(self.path)
        q = {k: v[0] for k, v in parse_qs(url.query).items()}
        path = url.path.removeprefix("/api/v3")
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or "null")
        s.calls.append((self.command, path))
        if s.down: return self.send(503, {})
        if self.headers.get("X-Api-Key") != "test": return self.send(401, {})
        if self.command == "POST":
            if not body.get("qualityProfileId") or not body.get("rootFolderPath"):
                return self.send(400, [{"errorMessage": "Incomplete"}])
            s.added.append((path, body))
            return self.send(201, body)
        if path == "/movie": return self.send(200, s.movies)
        if path == "/qualityprofile": return self.send(200, [{"id": 1, "name": "Any"}, {"id": 4, "name": "HD-1080p"}])
        if path == "/rootfolder": return self.send(200, [{"id": 1, "path": "/movies"}])
        new = {"tmdbId": 5001, "title": "Brand & <b>New</b>", "year": 2025, "overview": "Not in the library.", "images": []}
        if path == "/movie/lookup":
            return self.send(200, [m for m in s.movies if q["term"].lower() in m["title"].lower()] + [new])
        if path == "/movie/lookup/tmdb":
            hit = [m for m in s.movies + [new] if m["tmdbId"] == int(q["tmdbId"])]
            return self.send(200, hit[0]) if hit else self.send(404, {})
        if path == "/series/lookup":
            return self.send(200, [{"tvdbId": 77, "title": "Some Show", "year": 2020, "images": []}])
        if path.startswith("/movie/"):
            hit = [m for m in s.movies if m["id"] == int(path[7:])]
            return self.send(200, hit[0]) if hit else self.send(404, {})
        self.send(404, {})

    do_GET = do_POST = handle_one


if __name__ == "__main__":
    Fake(int(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 0).serve_forever()
