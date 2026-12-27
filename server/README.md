# serendipity server

The hosted version of serendipity. People sign up with just a username and a
password, get their own page at a random three-word address, and add, edit
and remove links from the browser. Data lives in MongoDB.

The static site in [`../web`](../web) keeps working on its own: it needs no
server or database, and dashboards are managed from the command line. Both
versions show the same page, because this server reuses the static site's
page, cards and styles.

The server is written in Rust. [ARCHITECTURE.md](ARCHITECTURE.md) is a guided
tour of the code and the packages it uses, for people new to Rust web servers.

## How it works

- **Sign up** (`/`): username and password, no email. Signing up creates the
  page at a three-word address (e.g. `/amber-orbit-tulip/`) and logs you in.
- **Manage** (`/manage`): paste a link to save it. With [link
  previews](#link-previews) on, the server also saves its title, description,
  category and a screenshot. If the page can't be loaded, the link is saved
  anyway and you can give it a title yourself. Each link can be edited (title,
  description) or removed.
- **Add from anywhere** (`/add/<token>`): a secret address, shown on the
  manage page, that opens a page for saving a link without logging in (on
  your phone, say). The link is saved straight away and its preview is
  captured in the background. `?url=` fills the link in, for bookmarklets;
  it's only saved when you press Save. Anyone with this address can add to
  your page, so the manage page can replace it with a new one, which stops
  the old one working. It's separate from your page's address, so people you
  share your page with can't add to it.
- **Your page** (`/<word-word-word>/`): the same page as the static site,
  showing a few random links. As with the static site, **the address is the
  only thing keeping a page private**: anyone who has it can see the page. It
  is never sent to the links you open, and pages are marked `noindex`.

## Running it

### With Docker (recommended)

From the repository root:

```sh
docker compose -f server/compose.yaml up --build
```

Then open <http://localhost:3000>. This runs the server and MongoDB 7, with
data in the `mongo-data` volume. The image includes Chromium for link
previews; see below for one without. Set `PORT=8080` (or any other port) in
front of the command to use a different port.

### Without Docker

You need [Rust](https://rustup.rs), Node.js 22 or newer (only to build the
pages), a MongoDB server and, for link previews, Chromium or Chrome.

```sh
cd server
npm install && npm run build   # the pages, into dist/
cargo run --release            # http://localhost:3000
```

To deploy it elsewhere, all you need is `target/release/serendipity-server`
and the `dist/` folder next to where it's started (or `SERENDIPITY_SITE_DIR`).

To start a throwaway MongoDB for development:
`docker run -d --rm -p 127.0.0.1:27017:27017 mongo:7`.

### Developing

```sh
npm run watch      # rebuilds the pages on changes; reload the browser to see them
cargo run          # a debug build: quick to compile, and reads the pages from disk each time
cargo test         # the tests that need nothing else
cargo test -- --include-ignored   # also those that need MongoDB (TEST_MONGODB, or localhost) and Chromium
cargo clippy --all-targets && cargo fmt
```

## Link previews

Previews (title, description, category and screenshots) are optional. They're
the only part that needs Chromium, a few hundred MB of memory, and to open
other people's websites from your server. Without them, links are saved with
just their URL and people add titles themselves. There are two ways to turn
them off:

| | How | What it does |
| --- | --- | --- |
| When starting | `SERENDIPITY_CAPTURE=off` | Never starts Chromium. Turn it back on whenever you like. |
| When building | `cargo build --release --no-default-features`, or `SERENDIPITY_IMAGE=slim docker compose -f server/compose.yaml up --build` | Leaves the code, the packages it needs and Chromium out altogether. |

Links saved while previews are off don't get one later.

## Configuration

All settings are environment variables:

| Variable | Default | What |
| --- | --- | --- |
| `MONGODB_URI` | `mongodb://localhost:27017/serendipity` | MongoDB connection string. The database name comes from the URI. |
| `PORT` | `3000` | Port to listen on. |
| `SERENDIPITY_SITE_DIR` | `dist` | Where the built pages are. |
| `TRUST_PROXY` | off | Set behind a reverse proxy: `true` (trust everything), a hop count, or a comma-separated list of addresses, subnets, `loopback`, `linklocal` and `uniquelocal`. Needed for correct client IPs (rate limiting) and HTTPS detection. |
| `COOKIE_SECURE` | `auto` | Whether the session cookie is HTTPS-only. `auto` sets it when the request came over HTTPS; `on` / `off` force it. |
| `SERENDIPITY_ALLOW_PRIVATE_URLS` | `off` | Allow links to private network addresses (see Security). Only turn this on for a personal instance. |
| `RUST_LOG` | `info` | [What to log](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html), e.g. `serendipity_server=debug`. |

Only for link previews:

| Variable | Default | What |
| --- | --- | --- |
| `SERENDIPITY_CAPTURE` | `on` | `off` turns link previews off. |
| `SERENDIPITY_CAPTURE_CONCURRENCY` | `2` | How many pages are captured at once, each needing up to a few hundred MB of memory. |
| `SERENDIPITY_CHROMIUM` | found automatically | Path to Chromium, Chrome or `chrome-headless-shell`. |
| `SERENDIPITY_CHROMIUM_SANDBOX` | `on` (`off` in the Docker image) | Chromium's own sandbox. Containers and some Linux distributions don't allow what it needs; Chromium then fails to start (see below). |

A setting the server doesn't understand stops it from starting.

**If every link is saved without a preview,** check the log for `Capture
failed: starting Chromium`. Chromium only starts with the first capture, so a
sandbox it can't use doesn't stop the server from starting: every capture
fails instead, and links are saved with just their URL. This happens in most
containers and on some Linux distributions (Ubuntu 24.04 and later restrict
what the sandbox needs). Allow it if you can, or set
`SERENDIPITY_CHROMIUM_SANDBOX=off`, as the Docker image does. The Node.js
server always ran Chromium without its sandbox.

## Deploying

Run the Docker image, or the program itself, next to a MongoDB (your own,
or a hosted one such as MongoDB Atlas via `MONGODB_URI`). Put it behind a
reverse proxy that terminates HTTPS (Caddy, nginx, a cloud load balancer), and
set `TRUST_PROXY`. For example, with Caddy on the same host:

```
serendipity.example.com {
  reverse_proxy localhost:3000
}
```

and `TRUST_PROXY=loopback`.

The server keeps nothing on disk: everything, screenshots included, is in
MongoDB, so any number of instances can share a database. Rate limits are
kept in memory, per instance.

## Data

| Collection            | Contents                                                                                                   |
| --------------------- | ---------------------------------------------------------------------------------------------------------- |
| `users`               | Username (lowercase, unique), scrypt password hash, the page's three-word `slug` (unique), the `addToken` of the add address (unique, created on first use), creation date. |
| `sessions`            | SHA-256 of each session token, the user, and an expiry (30 days). A TTL index removes expired sessions.   |
| `links`               | One document per saved link: the extractor's [link record](../README.md#the-link-record) plus `userId` and `urlKey` (see below). |
| `screenshots` (GridFS)| Full-size screenshots as WebP (1280 px wide), named by each link's `screenshotName`.                      |
| `addReservations`     | Links being added right now, held against their owner's limits until saved (see below). A TTL index removes any left behind after 15 minutes. |

A page's `/<slug>/links.json` has the same format as a static dashboard's
`links.json`. The data is the same as the earlier Node.js version's, so the
server can take over its database as it is: accounts, sessions and links keep
working.

Each link can be saved once per person. As in the extractor's `--dashboard`
mode, two URLs count as the same page if they differ only by `http` vs
`https`, a leading `www.`, the `#fragment` or a trailing slash; `urlKey` holds
that normalized form and is unique per user. A URL that redirects to a saved
link is refused once the page has loaded.
Links saved before `urlKey` existed get it when the server starts.

Links added from the add address are saved with `captureStatus: "queued"`.
The capture queue is these documents: each server instance claims the oldest
one (setting `"running"` and `captureStartedAt`), captures it, and fills in
the record, keeping a title or description the person already typed. If the
capture fails the link keeps just its URL; if the URL redirected to a link
that's already saved, it's removed, unless the person already gave it a
title or description, in which case it stays with just its URL. Queued links survive a restart, and a
claim still `"running"` after 10 minutes (its instance died) is picked up
again.

The queue is slow on purpose, so a flood of added links can't take over the
server: each instance captures one queued link at a time and waits 5 seconds
after each before starting the next. Links still appear on the page right
away, just without a preview until their turn comes. (Captures from the
manage page don't wait in this queue.)

Each page can hold up to 10,000 links, and at most 100 can be added in an
hour and 300 in a day, from the manage page and the add address alike. These
are far beyond what anyone adding links by hand reaches; they're there so a
leaked add address or a script can't fill the database. They're counted from
the saved links, so they hold across restarts and instances. Each person can
also have at most 5 adds going at once (a manage-page add holds a browser
while it captures).

Simultaneous requests can't get past the limits together: each add first
inserts a document in `addReservations`, then counts the saved links plus the
reservations ahead of its own, and removes its reservation once it's done.

## API

All endpoints take and return JSON. Changes need the session cookie, which
the sign-up and login endpoints set.

| Method & path             | Body                          | What                                                                            |
| ------------------------- | ----------------------------- | ------------------------------------------------------------------------------- |
| `POST /api/register`      | `{ username, password }`      | Creates the account and its page and logs in. Returns `{ username, slug }`.     |
| `POST /api/login`         | `{ username, password }`      | Logs in. Returns `{ username, slug }`.                                          |
| `POST /api/logout`        |                               | Ends the session.                                                               |
| `GET /api/me`             |                               | The logged-in user: `{ username, slug }`.                                       |
| `GET /api/links`          |                               | Your links, newest first, each a link record plus its `id` and `pending` (still waiting for its background capture). |
| `POST /api/links`         | `{ url }`                     | Captures and saves a link. Returns `{ link, warning? }`; the warning says when the page couldn't be captured. `429` past a limit. |
| `PATCH /api/links/:id`    | `{ title?, description? }`    | Edits a link.                                                                   |
| `PUT /api/links/:id/preview` | `{ title, description, category, metadata, thumbnail, screenshot? }` | Fills in a link's preview from a client (see below). Returns the link. |
| `DELETE /api/links/:id`   |                               | Removes a link and its screenshot.                                              |
| `GET /api/add-address`    |                               | Your add address's token, `{ token }`, created if you don't have one yet.       |
| `POST /api/add-address/replace` |                         | Replaces your add address. Returns the new `{ token }`.                         |
| `POST /api/add/:token`    | `{ url }`                     | No session needed: saves a link to the token's page and queues its capture. Returns `202 { url, queued }`, or `429` past a limit. |
| `GET /<slug>/links.json`  |                               | A page's links, public (anyone with the address).                               |
| `GET /<slug>/screenshots/:name` |                         | A link's full-size screenshot.                                                  |

### Previews made elsewhere

When the server can't make a preview (a bot check, or previews are off), a
client on the owner's computer can make one, for example in a visible browser
where they solve the check, and send it with `PUT /api/links/:id/preview`. `serendipity-fill`
(in `extractor/`, see the main README) does this. Log
in with `POST /api/login` first, and send the session cookie. The links to fill
in are the ones from `GET /api/links` with an empty `screenshot` and
`pending: false`.

The body has a link record's fields, as the extractor (`mdlinks`) makes them:

| Field | What |
| --- | --- |
| `title`, `description` | Cut to 300 and 1000 characters. Only used where the link has none, so what the owner typed stays. |
| `category` | Lowercase letters, digits and `-`, e.g. `article`. Empty means `webpage`. |
| `metadata` | At most 20 details, text only, named in letters, digits, `-` and `_`. |
| `thumbnail` | A JPEG of at most 100 kB, as `data:image/jpeg;base64,...` (the record's `screenshot`). |
| `screenshot` | Optional: the full-size screenshot, base64-encoded: a WebP, JPEG or PNG of at most 4 MB. |

It replaces the link's preview and its screenshot file, if it had one. The
link keeps its URL, and stops waiting for the server's own capture if it was.
Pictures that aren't what they claim to be are refused with a `400`.

## Security

- Passwords are hashed with scrypt. Sessions are random 256-bit tokens in an
  `HttpOnly`, `SameSite=Lax` cookie; only their hash is stored.
- Adding from an add address needs only its token: 192 random bits, so it
  can't be guessed. It can't show, edit or remove links, though trying to add
  one tells you whether it's already on the page. Adds stay within the
  per-page limits above, and their captures go through the slow queue.
- Sign-up and login are rate-limited per IP address (per /64 network for
  IPv6), and a login takes the
  same time whether or not the username exists.
- Changes are only accepted as JSON from the site's own origin, which a
  cross-site form can't send.
- Saving a link makes the server open that URL. So that nobody can use this
  to look inside your network, the server refuses links to loopback, private,
  link-local and other non-public addresses (cloud metadata endpoints
  included), and the capture browser can't reach them either: every
  connection it makes goes through a small proxy inside the server
  (`src/preview/chromium/egress_proxy.rs`), which resolves each host itself, refuses any with a
  non-public address, and connects to the exact address it checked. That
  covers redirect hops, subresources, popups, WebSockets and service workers,
  and a DNS answer that changes between the check and the connection. WebRTC
  is kept from making its own connections. With
  `SERENDIPITY_ALLOW_PRIVATE_URLS` on, the proxy lets everything through.
- Titles and descriptions come from arbitrary web pages and are only ever
  inserted as text. A Content-Security-Policy allows only the site's own
  scripts, styles and fonts.
