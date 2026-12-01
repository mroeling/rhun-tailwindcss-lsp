# Tailwind CSS for rhun

Tailwind CSS language features in [rhun](https://rhun.app) from the official
[Tailwind CSS language server](https://github.com/tailwindlabs/tailwindcss-intellisense)
(`@tailwindcss/language-server`, the server behind Tailwind CSS IntelliSense). The extension
brings the server (0.16.0) along; Node.js runs it.

| Feature | Where |
| --- | --- |
| Class completion | in class attributes and `@apply`, as you type and `ctrl+space`; the selected class shows its CSS, a color its value; variants (`hover:`, `md:`) and your own theme (`@theme`, `tailwind.config.*`) included |
| Hover | the pointer resting on a class: the CSS it generates |
| Color swatches | beside every color class (`bg-blue-500`, `text-brand`) |
| Problems | marks in the editor and the Problems panel (`ctrl+shift+m`): conflicting classes, invalid `@apply`, `@screen`, `@variant`, config paths and more |
| Quick fixes | the lightbulb, or Auto Fix (`shift+alt+.`): delete a conflicting class, and the server's other fixes |

It serves HTML (`*.html`, `*.htm`), PHP and Blade (`*.php`), Twig, ERB, Vue, Svelte, Astro, MDX,
JavaScript and TypeScript (`*.js`, `*.mjs`, `*.jsx`, `*.ts`, `*.tsx`) and stylesheets (`*.css`,
`*.scss`, `*.sass`, `*.less`, `*.pcss`, `*.postcss`), and starts when the first of them opens.
**Restart Tailwind CSS Language Server** in the command palette starts a fresh server.

The server finds the Tailwind CSS projects in your folder by itself: a CSS file that imports
`tailwindcss` (v4) or a `tailwind.config.*` (v3). It uses the project's own `tailwindcss` from
`node_modules` when there is one, else the v4 it bundles. It watches the project's files itself,
so a changed theme or configuration takes effect without a restart.

## Requirements

- **Node.js 18 or later on your `PATH`** (the server's minimum; tested with Node.js 24). rhun
  starts `node` the way your login shell finds it, so a Node.js from nvm, fnm, Volta, Homebrew or
  a system package works when your shell's `PATH` has it. Without it the status bar says
  `Tailwind CSS: Node.js is not on PATH: install Node.js 18 or later`, and an older one is named
  there too.
- rhun 0.18 or later (protocol 1.1); tested with rhun 0.20.1.
- Releases are built for Linux x86-64, macOS (Apple silicon) and Windows x64. The headless test
  runs on Linux.

Reinstalling or upgrading Node.js while the extension runs can make it fail with *permission
denied*: rhun's sandbox lets it run the `node` that existed when it started. Restart the
extension (Extensions page) after changing Node.js.

## Install

The extensions button in rhun's title bar, then **Install from GitHub**, then
`mroeling/rhun-tailwindcss-lsp`.

## What it may do

The install dialog lists the extension's permissions, which are:

- **Read and change the files you have open**: quick fixes change documents.
- **Read the files in your project**: the server reads its CSS entry points or
  `tailwind.config.*`, `package.json` and `node_modules/tailwindcss`, and the files it scans for
  classes.
- **Run `node`**: the bundled server is a Node.js program. rhun lets the extension run that
  program (and read its installation), nothing else.

It does not use the network and cannot read the rest of your home folder.

## Configuration

The server runs with its default settings (those of Tailwind CSS IntelliSense's `tailwindCSS.*`
settings); this version has no settings of its own yet. A v3 project configures Tailwind in
`tailwind.config.*`, a v4 project in its CSS.

## Not yet supported

The `tailwindCSS.*` settings (`classRegex`, `includeLanguages`, `classAttributes`, lint
levels, ...), picking a new color on a swatch, the server's document links (`@config` paths) and
code lenses, files other than those listed above, and a space as a completion trigger (typing a
letter after it asks). Completion asks the server again as you type while the list is long: the
server answers every class (some 19,000) and rhun takes 4,096 at a time.

The server starts for any project with one of the files above, Tailwind or not; without a
Tailwind project it answers nothing.

## Development

```sh
cargo clippy --all-targets -- -D warnings && cargo test
sh tests/run.sh      # the headless test: rhun and node on PATH, tests/proj as the project
sh tests/check.sh    # the conformance checker (needs Go)
```

To try a build in your own rhun, put the program and the server in `bin/` and use **Install >
Link a Folder (development)** on the Extensions page, then **Restart** after each build:

```sh
cargo build --release && mkdir -p bin
cp target/release/rhun-tailwindcss-lsp bin/rhun-tailwindcss-lsp-linux-x86_64   # or -macos-arm64
sh tools/fetch-tailwindcss.sh bin
```

A release: the same version in `extension.ini` and `Cargo.toml`, commit, tag `vVERSION`; the
release workflow builds the three targets and packs the pinned server into each archive.

## License

MIT (`LICENSE`, as it came with rhun's extension template). The bundled
`@tailwindcss/language-server` is MIT licensed, by Tailwind Labs: its license ships in
`licenses/tailwindcss-language-server.txt`, and the notices of what it bundles in
`bin/tailwindcss-language-server/ThirdPartyNotices.txt`. Tailwind CSS is a trademark of Tailwind
Labs; this extension is not made or endorsed by them.
