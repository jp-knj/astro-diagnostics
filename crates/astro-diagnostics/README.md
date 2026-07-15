# astro-diagnostics

Astro-specific site checks and PR regression reports — the analysis library.

This crate is the engine behind the
[`astro-diagnostics-cli`](https://crates.io/crates/astro-diagnostics-cli)
binary. If you just want the command-line tool, install that crate instead:

```sh
cargo install astro-diagnostics-cli
```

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
other tools already cover those jobs. This library focuses on cross-file,
Astro-aware checks and PR diffing.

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

When a workspace contains fresh Astro `dist/` output, the analysis also checks
internal links in rendered HTML automatically. Missing or stale output does not
change the source-only analysis; stale output produces an informational
diagnostic instead of being treated as current.

See the [`astro-diagnostics-cli`](https://crates.io/crates/astro-diagnostics-cli)
crate for CLI usage, configuration, and suppression details.
