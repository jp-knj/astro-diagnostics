# CLI guide

Run commands from an Astro project or a workspace containing multiple Astro apps.

## Installation

From a checkout, run `cargo install --path crates/astro-diagnostics-cli --locked`.
Rustup uses the pinned toolchain. Cargo fetches Astro’s Oxc fork from Git.
Windows source builds need Git long-path support for the Oxc checkout.
The crates.io version 0.0.3 uses the earlier parser.

The **CLI packages** workflow builds macOS (arm64 and x64), Linux (glibc,
arm64 and x64) and Windows (x64 MSVC) artifacts. Download the artifact for
your system from a trusted workflow run and unzip it. Extract the standalone
`.tar.gz` and put the executable on your PATH, or use the two local npm
tarballs with Node 18 or newer. Run this from your project, substituting
the directory and platform for your download.

```sh
npm install --save-dev /path/to/astro-diagnostics-0.0.3.tgz /path/to/astro-diagnostics-darwin-arm64-0.0.3.tgz
npx --no-install astro-diagnostics check .
```

Keep optional dependencies enabled. The wrapper invokes the matching
binary without downloading anything at runtime. To build and verify the
packages locally, run the following from a checkout.

```sh
cargo build --release --locked -p astro-diagnostics-cli
node npm/pack.mjs
node npm/test.mjs
```

The files are written to `target/npm/`. The workflow does not publish to a registry.

## Checks and reports

```sh
astro-diagnostics check .
astro-diagnostics check . --rule unused-local-import --include 'src/**'
astro-diagnostics check . --json report.json --html report.html
astro-diagnostics check . --json -
```

Use `--json -` for machine-readable output on stdout. Use `--exclude 'dist/**'`
to omit findings on files under `dist/`. By default, a fresh Astro build in `dist/`
enables checks for rendered links, assets, and fragments. A missing build
leaves source checks available. A stale build produces an informational finding.

## Compare changes

Compare two checkouts directly, or save the main branch report and pass it
to the pull request as a CI artifact.

```sh
astro-diagnostics diff --base ../main-checkout --head .
```

```sh
# On main
astro-diagnostics check . --save-baseline baseline.json

# On the pull request
astro-diagnostics check . --baseline baseline.json --fail-on warning
```

The baseline is written even when findings reach the failure threshold.
Both comparison modes count only new or worsened findings toward failure.
The default threshold is `error`. Set `--fail-on` to `info`, `warning`, or `error`.

| Exit code | Meaning |
| --- | --- |
| 0 | No findings reached the failure threshold |
| 1 | At least one finding reached the failure threshold |
| 2 | The command could not run or write its output |

## Rules

| Rule | What it reports |
| --- | --- |
| `island-without-client-directive` | An interactive JSX or TSX component rendered without `client:*` |
| `too-many-hydrated-islands` | Too many hydrated islands on one page |
| `client-load-overuse` | Too many `client:load` islands on one page |
| `image-missing-dimensions` | Missing width or height on an image without inferred dimensions |
| `image-missing-alt-text` | Empty or absent `alt` on `<img>`, or absent `alt` on an Astro image component |
| `broken-relative-link` | A relative link to a missing page |
| `broken-absolute-link` | An unknown absolute route when all routes can be enumerated |
| `broken-link-fragment` | A missing heading or anchor in a Markdown or MDX target |
| `broken-built-link` | A missing page, asset, or fragment in rendered HTML |
| `frontmatter-missing-title` | A content page without a title |
| `duplicate-frontmatter-title` | Sibling content pages with the same title |
| `oversized-frontmatter` | Too many non-empty frontmatter lines |
| `heading-level-skipped` | A gap in heading levels |
| `unused-local-import` | A local import never used in the file |
| `unused-component-prop` | A declared prop that no known call site passes |
| `parse-warning` | Unreadable source or syntax the parser recovered from |

The island check looks for hooks, event handlers, and browser globals in
imported components. See the [design notes](design.md) for analysis limits.

## Configuration

Place an optional `astro-diagnostics.toml` at the workspace root.
`diff` reads it from the head checkout. Explicit `--fail-on` and `--rule`
flags override the corresponding top-level settings.

```toml
fail-on = "warning"
disabled-rules = ["heading-level-skipped"]

[thresholds]
hydrated-islands-warning = 5
hydrated-islands-error = 10
client-load-warning = 3
client-load-error = 6
frontmatter-max-lines = 20

[[overrides]]
paths = ["src/content/legacy/**"]
disabled-rules = ["broken-relative-link"]
```

## Suppress a finding

```md
<!-- astro-diagnostics-ignore broken-relative-link -->
[Known exception](./generated-at-build.md)
```

The comment applies to its own line and the next line. Use
`astro-diagnostics-ignore-file` for the whole file.
