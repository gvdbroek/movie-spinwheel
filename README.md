# Spinwheel

Spin a wheel to pick tonight's movie, from a shared list anyone can edit. Only movies that Radarr
has downloaded can go on the wheel. A second page takes requests for movies (and shows, with Sonarr).

## Run it on the Pi

Every push to `main` is tested, built for 64-bit ARM, 32-bit ARM and x86, and published as
`ghcr.io/gvdbroek/movie-spinwheel:latest`. The Pi only needs `docker-compose.yml` and a `.env`:

    cp .env.example .env      # Radarr address and API key
    docker compose pull
    docker compose up -d

Then open `http://<pi address>:8080`. Run the last two commands again to update.

A new package on ghcr.io starts out private. Either make it public in the package's settings on
GitHub, or run `docker login ghcr.io` on the Pi with a token that has `read:packages`.

To build it on the Pi instead, leave `SPINWHEEL_IMAGE` empty and run `docker compose up -d --build`.

## Good to know

- There are no user accounts, so keep it on your home network. Anyone who can open it can edit the
  list, spin, and make requests. Only the owner can approve and decline.
- The first browser to open the app becomes the owner, so open it yourself right after installing. The
  owner can step down on the request page; after that, anyone can press "Become the owner" there.
- Ownership is a cookie in that one browser. If it is lost (cleared cookies, new phone), open it up again with:

      docker compose stop
      docker compose run --rm spinwheel reset-owner
      docker compose up -d

- Requests wait for approval unless `AUTO_APPROVE=true`. Approving starts the download right away;
  for a show that means every season.
- Nothing runs in the background. The Radarr library is fetched when someone opens the page and is
  reused for 10 minutes. "Reload from Radarr" fetches it sooner. Each spin re-checks the winner.
- Radarr and Sonarr addresses must be `http://`; leaving out TLS keeps the program small.
- Everything is stored in `/data/spinwheel.json` in the `data` volume.

## Development

Rust, with the page itself in `static/` (compiled into the binary). To run the tests, or try the app without Radarr:

    SPINWHEEL=target/release/spinwheel python3 -m unittest discover tests
    python3 tests/fake_arr.py 7878      # RADARR_URL=http://localhost:7878, RADARR_API_KEY=test
