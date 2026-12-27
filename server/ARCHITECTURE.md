# A tour of the server

For people who know web servers, but not Rust ones. It explains how the code
is laid out, what each package does and why it was picked, and the Rust ideas
that matter most here.

## The layout

```
src/
├── main.rs          puts the parts together, starts and stops the server
├── config.rs        settings from environment variables
├── error.rs         what can go wrong, in the application's terms
├── http/            everything about HTTP: routes, cookies, JSON, HTML pages
│   ├── api/         the JSON API, one file per subject
│   ├── public.rs    links.json and screenshots
│   ├── site.rs      the HTML pages and their assets
│   ├── session.rs   the cookie, and "who is logged in"
│   ├── server.rs    accepts connections, with time limits
│   ├── guard.rs     refuses requests made by other sites
│   └── ...
├── accounts.rs      signing up, logging in, add addresses
├── links/           saving, editing and removing links
│   ├── limits.rs    how many links people can add
│   └── queue.rs     background captures
├── store/           all MongoDB queries, one file per collection
├── preview/         link previews (optional)
│   ├── mod.rs       the `Previewer` trait: all the rest of the server knows
│   └── chromium/    the implementation
└── util/            self-contained capabilities, each with its own tests
    ├── address_guard.rs   which network addresses may be opened
    ├── client_address.rs  the client's address behind reverse proxies
    ├── password.rs        hashing passwords
    ├── rate_limit.rs      limiting attempts per address
    ├── slug.rs            three-word addresses
    ├── token.rs           random secrets
    └── web_url.rs         parsing and comparing URLs
```

Dependencies point one way:

```
http  →  accounts, links  →  store, util
                  ↓
          preview::Previewer  ←  preview::chromium
```

So `links` doesn't know about HTTP, `util` doesn't know about anything, and
nothing but `main.rs` knows that previews come from Chromium.

## Following a request

What happens on `POST /api/links`:

1. **`http/mod.rs`** matches the route. `api/` is wrapped in a middleware,
   `guard.rs`, which first refuses anything from another site.
2. **`http/api/links.rs`** has the handler:

   ```rust
   pub async fn add(
       State(app): AppState,
       CurrentUser(user): CurrentUser,
       JsonBody(body): JsonBody<NewLink>,
   ) -> Result<Response>
   ```

   The parameters are *extractors*: axum runs each one on the request before
   calling the function. If nobody is logged in, `CurrentUser` answers 401 and
   the handler never runs. You can't forget the check, because without
   `CurrentUser` there's no `user` to use.
3. **`links/mod.rs`** does the work: checks the limits and the URL, asks for a
   preview, saves the link. It returns `Err(Error::Conflict(...))` and the
   like, without deciding on a status code.
4. **`store/links.rs`** runs the queries.
5. **`http/error.rs`** turns an error, if any, into a status and a message.
   The `?` you see everywhere means "if this failed, return the error now".

## The packages

Rust packages are called *crates*, and `Cargo.toml` is the `package.json`. The
standard library is small on purpose: even the async runtime is a crate.

### Web

| Crate | What it does | Closest in Node | Why this one |
| --- | --- | --- | --- |
| [tokio](https://tokio.rs/tokio/tutorial) | Runs async code: event loop, timers, sockets | Node's event loop | Practically everything else is built on it. Unlike Node, it uses all CPU cores. |
| [axum](https://docs.rs/axum) | Routes and handlers | Express | Made by the tokio team, plain functions, few macros. *Actix Web* is as fast but has its own ecosystem; *Rocket* is friendly but slower to evolve. |
| [tower-http](https://docs.rs/tower-http) | Middleware: static files, headers | `express.static`, helmet | axum uses *tower*'s middleware, so everything made for tower fits. |
| [hyper](https://hyper.rs) | HTTP itself | `node:http` | It's underneath axum. Used directly by `http/server.rs`, to limit how long clients may take, and by the egress proxy. |

### Data

| Crate | What it does | Closest in Node | Notes |
| --- | --- | --- | --- |
| [serde](https://serde.rs) | Turns structs into JSON, BSON... and back | `JSON.parse` + a validator like zod | `#[derive(Deserialize)]` writes the code while compiling. Data that doesn't fit the struct is an error, not a surprise later. |
| [mongodb](https://docs.rs/mongodb) | The official driver | `mongodb` | `Collection<User>` returns `User`s, through serde. |
| [url](https://docs.rs/url) | Parses URLs | `URL` | Follows the same standard as browsers, which matters when checking where a URL leads. |

### Security

[scrypt](https://docs.rs/scrypt), [sha2](https://docs.rs/sha2),
[rand](https://docs.rs/rand) and [subtle](https://docs.rs/subtle) (comparisons
that take the same time whatever the input) do what `node:crypto` did. New
projects often pick *argon2* for passwords; scrypt is still a good choice, and
it kept existing accounts working.

### Errors and logging

- [thiserror](https://docs.rs/thiserror) defines error types that code reacts
  to (`error.rs`). [anyhow](https://docs.rs/anyhow) is for errors that only
  get logged, and adds context to them. Using both like this is common.
- [tracing](https://docs.rs/tracing) is the usual logging crate.

### Previews only

[chromiumoxide](https://docs.rs/chromiumoxide) controls Chromium, like
Playwright or Puppeteer do. There is no official Playwright for Rust.

## Ideas worth knowing

### Traits make previews optional

`preview/mod.rs` has a *trait*, which is much like a TypeScript interface:

```rust
pub trait Previewer: Send + Sync {
    async fn preview(&self, url: &Url) -> anyhow::Result<Preview>;
}
```

`LinkService` holds an `Option<Arc<dyn Previewer>>`: "maybe something that
makes previews". There's no `null` in Rust, so the compiler insists on
handling the `None` case. The tests put a fake in its place, and a lighter
implementation (one that reads a page's HTML without a browser, say) would
only need a new struct with this trait and a line in `preview::from_config`.

A *cargo feature* (`preview`, in `Cargo.toml`) decides whether the Chromium
implementation is compiled at all: see `#[cfg(feature = "preview")]`.

### Sharing between requests: `Arc`

Requests run on several threads at once. `Arc` ("atomically reference
counted") is a pointer that many owners share; the value is freed with the
last of them. Shared data can't be changed freely, so things that do change
are in a `Mutex` (`rate_limit.rs`). If you forget one, the code doesn't
compile: data races are ruled out before the program ever runs.

`preview/chromium/browser.rs` puts the counting to use: each capture holds an
`Arc` to the browser, and Chromium closes when the last one is dropped.

### Don't block the async threads

An `async` function lets others run whenever it reaches an `.await`. Hashing a
password is pure computation with no `.await`, so it would hold up everyone
else on that thread. `password.rs` moves it to a separate pool with
`spawn_blocking`. Node's `crypto.scrypt` did this behind the scenes; here
it's up to you.

### Futures can be dropped

This one surprises people coming from JavaScript. A promise always runs to its
end. A Rust *future* only runs while something awaits it, and when a browser
disconnects, axum drops the handler's future: it stops at the `.await` where
it was, for good. Usually that's free cancellation. When saving a link it
would mean stopping between two database writes, so `http/detached.rs` runs
that work as a separate task. The test
`finishes_saving_when_the_browser_leaves` checks it.

### Streaming

Each link carries a thumbnail, so a page with thousands of links is tens of
megabytes. `http/json.rs` writes each link to the response as it arrives from
the database, a small batch at a time (`links_of` in `store/links.rs`), without
ever holding the whole list. Screenshots are streamed
the same way. And `public.rs` answers "not modified" to returning visitors
without loading a single thumbnail.

### One browser, many windows

Captures share one Chromium, each in its own incognito-like context, instead
of starting one each. It starts with the first capture and closes after a
minute without any. Chromium also scales and compresses the screenshots, so
there's no image library.

Many sites show headless browsers a bot check instead of the page.
`preview/chromium/stealth/` makes Chromium look like an ordinary desktop
Chrome, with the scripts and settings of puppeteer-extra-plugin-stealth, which
the Node.js server used. `evasions.json` is generated from the plugin; see
`regenerate.cjs` to update it.

## Where to start

- **Add an endpoint:** write a function in `http/api/`, add it to `routes()`.
- **Add a setting:** `config.rs`, then hand it to what needs it in `main.rs`.
- **Add details for a category** (a movie's director): `preview/chromium/details.rs`.
- **See what a type really is:** `cargo doc --open` builds the documentation
  of this server and every crate it uses.

To learn the language itself, read chapters 4 (ownership), 6 (enums), 9
(errors), 10 (traits) and 17 (async) of [the book](https://doc.rust-lang.org/book/)
first. For the rest, the [tokio tutorial](https://tokio.rs/tokio/tutorial) and
[axum's examples](https://github.com/tokio-rs/axum/tree/main/examples) are the
best places to go.

Two habits help a lot: use an editor with
[rust-analyzer](https://rust-analyzer.github.io), which shows inferred types
and errors as you type, and run `cargo clippy`, which explains more idiomatic
ways to write things.
