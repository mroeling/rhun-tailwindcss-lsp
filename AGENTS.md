# Working on this rhun extension

This repository is an extension for the rhun editor, written in Rust on the `rhun-ext` crate.
rhun starts the program and talks to it over standard input and output with a line protocol;
there is no in-process API. The extension is an LSP client: it runs the Tailwind CSS language
server (`@tailwindcss/language-server`, bundled, run by the user's `node`) and translates between
rhun's protocol and LSP. These are the instructions for a coding agent working here; README.md is
for users.

## Read first
- The protocol, written for agents:
  https://raw.githubusercontent.com/rhun-editor/extension-protocol/main/v1/v1.md: sections 1-3
  always, then the section of each thing you touch (2 manifest, 5 permissions, 6 documents and
  edits, 7 limits, 8 messages, 10 testing, 11 releases, 12 completion), and in
  https://raw.githubusercontent.com/rhun-editor/extension-protocol/main/v1.1/v1.1.md the features
  used: complete-items, hover-query, code-actions, file-diagnostics, document-colors.
- The SDK reference and recipes: `.claude/skills/rhun-extension/reference/rust.md` (the same
  skill is in `.agents/skills/rhun-extension` for Codex, and in the `rhun` plugin of
  rhun-editor/skills).
- `../php-lsp` (mroeling/rhun-php-lsp) is the sibling this one was built from: `server.rs`,
  `text.rs`, `uri.rs` and most of `docs.rs` and `convert.rs` are shared code; a fix in one
  usually belongs in the other.

## Layout
| Path | What |
| --- | --- |
| `extension.ini` | the manifest: `name` and `owner` equal this repository's; the `[provides]` patterns equal `LANGUAGES` in `src/docs.rs` |
| `src/main.rs` | the `Handler` (document events, `command` restart, `complete`, `complete_resolve`, `hover`, `colors`, `code_actions`, `bye`), the Node.js check, the server's start and what it sends (diagnostics, its requests) |
| `src/server.rs` | the server process and JSON-RPC (`Content-Length` framing, requests with deadlines) |
| `src/docs.rs` | the open documents (file suffix → LSP language id), kept in step with rhun's `edits`, and the LSP sync messages |
| `src/convert.rs` | LSP answers as rhun types (completion and its prefilter, snippets, diagnostics with ids, code actions, colors, edits) |
| `src/text.rs`, `src/uri.rs` | positions (rhun's byte columns, LSP's UTF-16) and `file://` URIs |
| `tools/fetch-tailwindcss.sh` | the pinned npm package (version and SHA-256) into `DIR/tailwindcss-language-server/`; the release workflow and the tests use it |
| `tests/proj/` | the Tailwind v4 project the headless test opens (no `node_modules`: the server's bundled v4) |
| `licenses/` | the licenses of what ships besides our own code |
| `tests/run.sh`, `tests/basic.txt`, `tests/basic.expected` | the headless test: rhun runs `basic.txt`, its output must equal `basic.expected` |
| `tests/check.sh` | the conformance checker against the built extension |
| `tests/layout.sh` | what ships: copies everything but the source, tests and build files into the extension folder (the tests and the release use it); a new source folder goes on its list |
| `.github/workflows/ci.yml`, `release.yml` | tests on push; a `vX.Y.Z` tag publishes the release |

## Loop
1. `cargo clippy --all-targets -- -D warnings && cargo test`
2. `sh tests/run.sh [RHUN]` (rhun on `PATH` or `~/.local/bin/rhun`, and `node` on `PATH`).
   Update `tests/basic.txt` and `tests/basic.expected` with every behavior you add; run it a few
   times: the server's start takes a moment, and a wait that is too short makes it flaky.
3. `sh tests/check.sh`: every line must be `ok`.
4. For anything drawn (swatches, cards): add `shot PATH` to a script and look at the picture.

## The bundled server
- Why bundled and run by `node`: the package is one bundled script (no dependencies) plus
  @parcel/watcher addons for every system, so one copy serves all three targets (10 MB unpacked,
  well under rhun's 64 MB archive limit). rhun's sandbox lets the extension run `node` (`[needs]
  run = node`) and read node's install tree and its own folder; downloading at runtime would fail
  on Linux, where the sandbox cannot resolve DNS on systemd-resolved systems.
- A new server: change `version` and `sum` in `tools/fetch-tailwindcss.sh`, refresh
  `licenses/tailwindcss-language-server.txt`, run all tests, check the Node.js minimum in its
  `package.json` (`engines`, and `NODE_MAJOR` in `src/main.rs`), and release a new version.
- Probe the server's real answers before mapping a new LSP feature (a small JSON-RPC client over
  `node bin/tailwindcss-language-server --stdio`). What it does that matters here:
  - completion answers every class (about 19,000 items, 5 MB) whatever was typed, with a
    `textEdit` over the class; `convert::completion` keeps the items whose label holds the typed
    part as a subsequence (rhun's own filter, `fuzzy` in rhun's `palette.s`, drops the rest) and
    cuts at 4,096, incomplete;
  - code actions come only for the diagnostics in the request's context, as the server sent
    them (with its own fields): `State::diags` keeps them per document, the ids rhun names are
    their indexes;
  - requests wait for its project initialization; `colors` waits for our start too, since rhun
    asks for colors once when a document becomes active;
  - `workspace/configuration` answered with nulls gives its defaults;
  - without dynamic registration of `didChangeWatchedFiles` it watches the project itself.
- Never commit `bin/` (gitignored): it holds builds and the server.

## Rules
- Never write to standard output (`println!`): it is the protocol's pipe. Use `eprintln!` for
  logs; rhun keeps them in the extension's state folder.
- Positions are 1-based lines and 1-based **byte** columns. Ranges are half-open.
- An edit names the version it was made for; `stale` means the user typed meanwhile: fetch the
  text again and retry once, never loop.
- Commands in `extension.ini` and in `command` must match (the palette shows the manifest's).
- Ask only for the permissions you use (`[needs]`): the install dialog lists them in plain words.
- Keep messages few: do not answer every keystroke with a request.
- Tests never touch the user's rhun: every run gets its own `HOME`, `XDG_CONFIG_HOME` and
  `XDG_STATE_HOME` (tests/run.sh does this). Never kill processes by name.
- Releasing: the same version in `extension.ini` and `Cargo.toml`, commit, tag `vVERSION`.
