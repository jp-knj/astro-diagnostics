# astro-diagnostics-cli

Command-line interface for **astro-diagnostics** — Astro-specific site checks
and PR regression reports.

This crate ships the `astro-diagnostics` binary. The analysis engine lives in
the [`astro-diagnostics`](https://crates.io/crates/astro-diagnostics) library
crate.

## 📦 Install

```sh
cargo install astro-diagnostics-cli
```

This installs a binary named `astro-diagnostics`.

astro-diagnostics checks Astro workspaces (`.astro`, `.md`, `.mdx`) for issues
that are awkward to catch with a general-purpose linter:

- 🏝️ missing `client:*` directives
- 🖼️ `astro:assets` image mistakes
- 🔗 broken docs links and frontmatter problems
- 🧱 heading jumps
- 🧹 unused local component wiring

It can also compare diagnostics between two checkouts. That lets CI fail on
new or worsened issues without blocking a PR because of older problems already
on the main branch.

It deliberately does not lint JavaScript, format code, or serve an LSP:
other tools already cover those jobs. This CLI focuses on cross-file,
Astro-aware checks and PR diffing.

## ✨ Why use astro-diagnostics?

Use it with your existing tools, not instead of them:

- 🧪 `astro check` handles Astro and type errors
- 🧹 ESLint / Biome handle JS, TS, JSX, and formatting
- 📝 markdownlint / remark-lint handle Markdown style
- 🔗 Link checkers find broken links; Starlight sites can use
  [`starlight-links-validator`](https://github.com/HiDeoo/starlight-links-validator)
  for Starlight-specific routing behavior
- 🔌 Astro plugins extend the build pipeline

astro-diagnostics covers the Astro-specific gaps:

- 🏝️ island hydration and `client:*` usage
- 🖼️ `astro:assets` image issues
- 🔎 workspace-wide checks across `.astro`, `.md`, and `.mdx`
- 🚦 PR checks that fail only on new or worsened issues
- 📊 JSON / HTML reports for CI

A typical CI setup can run:

```sh
astro check
biome check .
astro-diagnostics check . --baseline baseline.json
```

## 🚀 Usage

```sh
# Run a one-time check
astro-diagnostics check .

# Build first to also validate final pages, assets, and fragments
astro build
astro-diagnostics check .

# Write JSON or HTML reports
astro-diagnostics check . --json - | jq .
astro-diagnostics check . --json report.json --html report.html

# Compare two checkouts
astro-diagnostics diff --base ../main-checkout --head .

# Save a baseline on main, then compare PR branches against it
astro-diagnostics check . --save-baseline baseline.json          # on main
astro-diagnostics check . --baseline baseline.json               # on the PR branch
```

Exit codes: `0` clean, `1` diagnostics at or above `--fail-on` (for diffs:
only **new or worsened** ones), `2` invocation error.

No extra option is required for built links. When an Astro app has a fresh
`dist/`, `check` automatically verifies internal links in its rendered HTML.
If `dist/` is missing, source checks continue as before. If it is older than
the source, the rendered-link check is skipped with an informational diagnostic
instead of trusting stale output.

## 🔎 Rules

| Rule | Checks |
|---|---|
| `island-without-client-directive` | Interactive JSX/TSX island rendered without `client:*` |
| `too-many-hydrated-islands` | Page hydrates more islands than the budget |
| `client-load-overuse` | Too many `client:load` islands on one page |
| `image-missing-dimensions` | `<img>` / string-src `<Image>` without `width`/`height` (CLS) |
| `image-missing-alt-text` | `<img>` / astro:assets `<Image>` without alt text |
| `broken-relative-link` | Relative doc link to a nonexistent page |
| `broken-absolute-link` | Absolute link matching no page route (only on fully enumerable sites) |
| `broken-built-link` | Rendered link, asset, or fragment missing from a fresh `dist/` |
| `frontmatter-missing-title` | Content page without a `title` |
| `duplicate-frontmatter-title` | Sibling pages sharing a `title` |
| `oversized-frontmatter` | Frontmatter grown past the size budget |
| `heading-level-skipped` | Heading hierarchy skips a level |
| `unused-local-import` | Local import never used in the file |
| `unused-component-prop` | Prop no call site in the workspace ever passes |
| `parse-warning` | Malformed syntax the parser had to recover from |

To decide whether an island is interactive, astro-diagnostics parses the
imported component source and looks for hooks, event handlers, and browser
globals. It resolves both relative imports and tsconfig path aliases.

## ⚙️ Configuration (`astro-diagnostics.toml`)

Configuration is optional and lives at the workspace root. CLI flags take
priority.

```toml
fail-on = "warning"
disabled-rules = ["heading-level-skipped"]

[thresholds]
hydrated-islands-warning = 5
hydrated-islands-error = 10
client-load-warning = 3
client-load-error = 6
frontmatter-max-lines = 20

# Path-scoped suppression
[[overrides]]
paths = ["src/content/legacy/**"]
disabled-rules = ["broken-relative-link"]
```

## 🙈 Suppressing diagnostics

```md
<!-- astro-diagnostics-ignore broken-relative-link -->
[known-exception](./generated-at-build.md)
```

`astro-diagnostics-ignore` silences the listed rules on its own line and the
next line. `astro-diagnostics-ignore-file` silences them for the whole file.
