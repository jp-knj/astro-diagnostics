# astro-diagnostics design

## Positioning

astro-diagnostics is an **Astro-specific site diagnostics + PR-regression
report CLI**. The niche is deliberately what general JS toolchains (linters,
formatters, language servers) don't cover: cross-file Astro semantics, batch
workspace analysis, and diffing diagnostics between two states of a repository.

Out of scope, permanently:

- **Linting/formatting/LSP/typechecking as products** — that space is well
  served by existing Rust JS toolchains; competing there is the wrong shape
  for astro-diagnostics.
- **Exposing a public AST** — the parser is an internal implementation detail,
  not a toolchain surface.

## Architecture

```
astro-diagnostics-cli (clap, exit codes, astro-diagnostics.toml merge)
  └─ astro-diagnostics (library)
       pipeline:  select → load_workspace → collect_facts → build_context → run rules
       repo:      app-root discovery (astro.config.*), monorepo-aware,
                  file classification (Astro/Markdown/Mdx/Component/PublicAsset)
       astro:     fact extraction — per-file Facts (imports, headings, islands,
                  links, images, component_images, props, tree, parse_warnings)
       analysis:  AnalysisContext (path/alias resolution, thresholds,
                  route index, suppression, component index) and rules
       diff:      fingerprint-indexed comparison of two CheckReports
       report:    text / JSON (schema v1, stable) / HTML renderers
       config:    astro-diagnostics.toml (fail-on, disabled-rules, thresholds)
```

### Parsing and import usage

The Astro compiler's Oxc fork parses frontmatter and template together.
The semantic builder resolves component references and nested callback
bindings in the same file. Browser scripts have their own scope. The arena
is dropped after extraction. Only source ranges, declarations, unused names
and the template elements needed by checks survive.

The template visitor also finds JSX inside expressions. Each opening tag
appears once, even in a loop. MDX, rendered HTML and syntax recovery still
use the markup parser. The component index resolves local default and named imports across apps.
Oxc reads tsconfig inheritance and path mappings. The module graph checks
extensionless paths, directory indexes and re-exports against the workspace.
Rules share the resolved call sites, including excluded callers. Browser
references, hooks and events are attributed to individual JSX/TSX exports.
Dynamic component selection and spreads can hide props, so the prop rule
skips those targets.

### Rule registry

Each entry in `analysis/registry.rs` declares the facts its check uses.
The pipeline validates rule IDs before loading files, then extracts the union
of those facts. The selected rules retain their original order and duplicates.
Only prop analysis keeps template elements after extraction.

### Fingerprints and diffing

```
fingerprint       = "{rule_id}::{path}::{span_hash}"
span_hash         = first 16 hex chars of blake3(normalize(source[span]))
normalize         = collapse all whitespace runs, trim
```

Properties and constraints:

- Whitespace-only edits and file moves *within the same path* keep the
  fingerprint stable; that is what lets `diff` classify New / Worsened /
  Unchanged / Improved across checkouts.
- **Empty-span collapse**: diagnostics that pass `Span::empty` hash the empty
  string, so all such diagnostics for one `(rule, path)` collapse to a single
  identity. This is intended for absent-thing diagnostics ("missing title"),
  and it means a rule that can emit *several* per-file diagnostics must give
  each a real span (or hash distinguishing content, as `parse-warning` does
  with its warning key). Do not add multi-diagnostic rules on `Span::empty`.
- Diff never requires git: it compares two `CheckReport`s. Those can come from
  two directories (`astro-diagnostics diff --base --head`) or from a saved report
  (`astro-diagnostics check --baseline baseline.json`), which is the cheap CI path — run
  once on main, artifact the JSON, compare on every PR.

### Coordinates

Extractors run over a **full-length masked source**: fenced/inline code and
the frontmatter region are blanked in place (byte-length preserving), so every
span and line number is source-absolute without per-extractor offset
bookkeeping. Facts extracted from the frontmatter script (imports, props) are
shifted to source coordinates by the assembler in `astro.rs`.

### Route index and absolute links

Per app, `analysis.rs` enumerates static routes from `src/pages/**` (plus
`public/` files) and dynamic-route prefixes (`[slug]`). The
`broken-absolute-link` rule verifies root-absolute links against this index —
but only when the index is provably **complete**: any content collection, or a
config mentioning `redirects` / `integrations` / `i18n` / `base`, closes the
gate and the rule stays silent (those features create or reshape routes
invisibly). This is deliberately narrow; on typical Starlight sites the rule
never fires, which is the sound behaviour.

### Anchor slugs and link fragments

`broken-link-fragment` verifies a link's `#fragment` against the target markdown
page's anchor set (`astro/anchors.rs`), built once per target and cached across
the source files that link into it. The set collects heading slugs using
github-slugger semantics (Astro's default `rehypeHeadingIds`) with `-1`/`-2`
duplicate counters, `{#custom-id}` suffixes (which replace the auto-slug), and
explicit `id=`/`name=` attributes scraped from raw HTML. Slug reconstruction
keeps non-ASCII characters unless they fall in punctuation/symbol/emoji Unicode
blocks — Rust's `is_alphanumeric()` drops combining marks that github-slugger
keeps (Devanagari viramas/matras, Arabic diacritics), which false-positived
every Hindi anchor on withastro/docs.

The rule is sound-first (Warning severity): it stays silent on a case-only
mismatch, duplicate-counter ambiguity beyond the headings seen, any heading
whose rendered text can't be confidently slugged (embedded links, HTML/JSX, or
entities), a target the parser had to recover, and non-markdown targets
(`.astro` headings get no generated ids). A missing path is
`broken-relative-link`'s finding, not this rule's.

### Suppression

Two layers, both display-level post-filters (rules still analyze the full
workspace, only the report is filtered, so suppressed diagnostics never reach
diffs either):

- `[[overrides]]` in `astro-diagnostics.toml`: path globs × rule ids.
- Inline comments come from the Astro AST or masked Markdown and MDX.
  `<!-- astro-diagnostics-ignore [rules…] -->` covers its line and the next;
  `<!-- astro-diagnostics-ignore-file [rules…] -->` covers the file. No rule ids = all.

### Parallelism

Per-file fact extraction (`collect_facts`) is rayon-parallel; results are
collected into `BTreeMap`s afterwards so the store — and therefore every
report — is byte-identical to a sequential run. Rule execution stays
sequential (cheap relative to extraction). Measured on cloudflare-docs
(9.6k files): 1.8s → 0.7s.

### Sound-first policy

When the analysis cannot *prove* a diagnostic, it stays silent. Concrete
bails: root-absolute links (build-time routing is invisible statically),
interpolated link targets, spread attributes, unresolvable/bare import
specifiers, `interface Props extends …`, rest props, `inferSize` images,
link fragments whose target heading can't be confidently slugged.
False negatives are acceptable; false positives erode trust in a CI gate.

## Known gaps (accepted for now)

- MDX template expressions are opaque to the markup parser.
- Dynamic imports and runtime re-exports are outside the module graph.
- `.astro` frontmatter is not parsed into key/values (frontmatter rules are
  effectively md/mdx-only).
- Markdown (`.md`) bodies skip the tree parser (mdx does not).
- Absolute links are only verified on fully enumerable sites (see the route
  index gate above); content-collection routes, `getStaticPaths` output, and
  redirects remain unmodeled.

## Testing strategy

- Unit tests co-located in each module (parser, extractors, fingerprint).
- Library integration tests over fixture apps in `tests/fixtures/`
  (`crates/astro-diagnostics/tests/`), including `contract.rs` which pins the public JSON
  schema (v1), fingerprint wire format, and diff classification.
- CLI end-to-end tests spawn the real binary against generated temp repos
  (`crates/astro-diagnostics-cli/tests/cli.rs`).
