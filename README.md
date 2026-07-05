# astro-diagnostics

Astro-specific site checks and PR regression reports.

astro-diagnostics checks Astro workspaces (`.astro`, `.md`, `.mdx`) for
issues that general-purpose linters often miss:

- 🏝️ missing `client:*` directives
- 🖼️ `astro:assets` image issues
- 🔗 broken documentation links
- 📝 invalid or incomplete frontmatter
- 🧱 skipped heading levels
- 🧹 unused local component imports

It can also compare diagnostics between two checkouts. That lets CI fail on
new or worsened issues without blocking a PR because of older problems already
on the main branch.

It deliberately does not lint JavaScript, format code, or serve an LSP:
other tools already cover those jobs. This CLI focuses on cross-file,
Astro-aware checks and PR diffing.

## 🧩 How it fits with other tools

astro-diagnostics runs alongside your existing tools rather than replacing
them:

- 🧪 `astro check` handles Astro and type errors
- 🧹 ESLint / Biome handle JS, TS, JSX, and formatting
- 📝 markdownlint / remark-lint handle Markdown style
- 🔗 link checkers find broken links
- 🔌 Astro plugins extend the build pipeline

It covers what those leave out. A typical CI setup runs them together:

```sh
astro check
biome check .
astro-diagnostics check . --baseline baseline.json
```

## 🚀 Usage

```sh
# Run a one-time check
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
| `broken-link-fragment` | Link `#fragment` matching no heading slug or anchor id in the target page |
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
