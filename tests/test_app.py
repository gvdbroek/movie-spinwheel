"""End-to-end tests:  SPINWHEEL=path/to/spinwheel python3 -m unittest discover tests"""
import json, os, socket, subprocess, tempfile, threading, time, unittest
from urllib.error import HTTPError
from urllib.parse import quote
from urllib.request import Request, urlopen

from fake_arr import Fake


class AppTest(unittest.TestCase):
    auto = "false"

    def setUp(self):
        self.arr = Fake()
        threading.Thread(target=self.arr.serve_forever, daemon=True).start()
        self.dir = tempfile.TemporaryDirectory()
        self.start()

    def start(self):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        self.base = f"http://127.0.0.1:{port}"
        arr = f"http://127.0.0.1:{self.arr.server_port}"
        self.proc = subprocess.Popen([os.environ["SPINWHEEL"]], stdout=subprocess.PIPE, env={
            "PORT": str(port), "DATA_DIR": self.dir.name, "AUTO_APPROVE": self.auto,
            "RADARR_URL": arr, "RADARR_API_KEY": "test", "RADARR_QUALITY_PROFILE": "hd-1080p",
            "SONARR_URL": arr, "SONARR_API_KEY": "test"})
        self.proc.stdout.readline()

    def stop(self):
        self.proc.kill()
        self.proc.communicate()

    def tearDown(self):
        self.stop()
        self.arr.shutdown()
        self.arr.server_close()
        self.dir.cleanup()

    def call(self, path, body=None, expect=200, ctype="application/json", key=""):
        req = Request(self.base + path, None if body is None else json.dumps(body).encode(),
                      {"Content-Type": ctype, "Cookie": f"a=b; spinwheel_owner={key}"})
        try:
            res = urlopen(req, timeout=20)
        except HTTPError as e:
            res = e
        with res:
            raw = res.read()
            self.cookie = res.headers.get("Set-Cookie") or ""
            self.assertEqual(res.status, expect, raw)
        return json.loads(raw) if raw else None

    def add(self, *ids):
        for i in ids:
            self.call("/api/picks/add", {"tmdb": 1000 + i})

    def claim(self):
        self.assertEqual(self.call("/api/owner/claim", {})["owner"], "me")
        self.assertIn("HttpOnly", self.cookie)
        return self.cookie.split(";")[0].split("=")[1]

    def owner(self, key=""):
        s = self.call("/api/state", key=key)
        if key:
            self.assertNotIn(key, json.dumps(s))
        return s["owner"]

    def test_ownership(self):
        self.assertEqual(self.owner(), "never")
        self.call("/api/owner/release", {}, 403)  # an empty key never counts as the owner
        key = self.claim()
        self.call("/api/owner/claim", {}, 409)
        self.call("/api/owner/release", {}, 403, key="no")
        self.stop()
        self.start()
        self.assertEqual((self.owner(key), self.owner("no"), self.owner()), ("me", "other", "other"))
        self.call("/api/owner/release", {}, key=key)
        self.assertEqual(self.owner(key), "open")
        self.assertNotEqual(self.claim(), key)
        self.assertEqual(self.owner(key), "other")

    def test_reset_owner(self):
        key = self.claim()
        self.stop()
        subprocess.run([os.environ["SPINWHEEL"], "reset-owner"], env={"DATA_DIR": self.dir.name},
                       check=True, stdout=subprocess.DEVNULL)
        self.start()
        self.assertEqual(self.owner(key), "open")

    def test_data_from_before_ownership_still_loads(self):
        self.stop()
        with open(self.dir.name + "/spinwheel.json", "w") as f:
            json.dump({"last_id": 3, "picks": [], "requests": [], "spin": None}, f)
        self.start()
        self.assertEqual(self.owner(), "never")

    def test_catalog(self):
        r = self.call("/api/movies")
        self.assertEqual(r["total"], 12)
        self.assertEqual([m["title"] for m in r["items"] if not m["available"]], ["Dune: Part Three"])
        self.assertEqual(r["items"][0]["poster"], "https://image.tmdb.org/t/p/w342/1.jpg")
        self.assertEqual(self.call("/api/movies?q=" + quote("AMÉL"))["total"], 1)
        self.assertEqual(self.arr.calls.count(("GET", "/movie")), 1)  # cached

    def test_only_available_movies(self):
        self.call("/api/picks/add", {"tmdb": 1011}, 409)
        self.call("/api/picks/add", {"tmdb": 9}, 404)
        self.call("/api/spin", {}, 409)

    def test_picks_are_shared_and_survive_restart(self):
        self.add(1, 2, 2)
        self.call("/api/picks/remove", {"tmdb": 1001})
        self.stop()
        self.start()
        s = self.call("/api/state")
        self.assertEqual([p["title"] for p in s["picks"]], ["Amélie"])
        self.call(f"/api/state?rev={s['rev']}", expect=204)

    def test_spin_skips_movies_that_disappeared(self):
        self.add(1, 2, 3)
        self.arr.movies[0]["hasFile"] = False
        del self.arr.movies[1]
        s = self.call("/api/spin", {})
        self.assertEqual(s["spin"]["title"], "Blade Runner")
        self.assertEqual(s["spin"]["items"][s["spin"]["winner"]], "Blade Runner")
        self.assertIn("The story", s["spin"]["overview"])
        self.call("/api/spin", {}, 409)  # still turning

    def test_spin_works_while_radarr_is_down(self):
        self.add(1)
        self.arr.down = True
        self.assertEqual(self.call("/api/spin", {})["spin"]["title"], "Alien")

    def test_radarr_down_from_the_start(self):
        self.arr.down = True
        self.assertIn("Radarr", self.call("/api/movies", expect=502)["error"])

    def test_request_and_approve(self):
        found = self.call("/api/search?q=alien")["items"]
        self.assertEqual([f["library"] for f in found], [True, False])
        self.call("/api/requests/add", {"kind": "movie", "ext": 1001}, 409)
        r = self.call("/api/requests/add", {"kind": "movie", "ext": 5001, "by": "Sam"})["requests"][0]
        self.assertEqual((r["status"], r["by"]), ("pending", "Sam"))
        self.call("/api/requests/add", {"kind": "movie", "ext": 5001}, 409)
        self.assertEqual(self.arr.added, [])
        self.call("/api/requests/decide", {"id": r["id"], "action": "approve"}, 403, key="no")
        key = self.claim()
        s = self.call("/api/requests/decide", {"id": r["id"], "action": "approve"}, key=key)
        self.assertEqual(s["requests"][0]["status"], "approved")
        path, body = self.arr.added[0]
        self.assertEqual((path, body["qualityProfileId"], body["rootFolderPath"], body["monitored"]),
                         ("/movie", 4, "/movies", True))

    def test_request_show(self):
        r = self.call("/api/requests/add", {"kind": "show", "ext": 77})["requests"][0]
        self.call("/api/requests/decide", {"id": r["id"], "action": "approve"}, key=self.claim())
        self.assertEqual(self.arr.added[0][0], "/series")

    def test_cross_site_posts_are_refused(self):
        self.call("/api/spin", {}, 415, ctype="text/plain")


class AutoApproveTest(AppTest):
    auto = "true"
    def test_request_and_approve(self):
        r = self.call("/api/requests/add", {"kind": "movie", "ext": 5001})["requests"][0]
        self.assertEqual(r["status"], "approved")
        self.assertEqual(len(self.arr.added), 1)


if __name__ == "__main__":
    unittest.main()
