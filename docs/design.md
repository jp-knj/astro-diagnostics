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

The [CLI](../crates/astro-diagnostics-cli/src/commands.rs) merges flags with
`astro-diagnostics.toml`, calls the library and sets the exit code.
Follow a single `check` through [pipeline.rs](../crates/astro-diagnostics/src/pipeline.rs).

| Step | Result | Where to look |
| --- | --- | --- |
| Discover files | `Workspace` lists each Astro app and the files it owns. | [repo.rs](../crates/astro-diagnostics/src/repo.rs) |
| Collect facts | `FactsStore` holds parsed pages, resolved imports and evaluated values. | [astro/facts.rs](../crates/astro-diagnostics/src/astro/facts.rs) and [facts](../crates/astro-diagnostics/src/facts) |
| Select rules and pages | `CheckPlan` records the selection. `AnalysisContext` binds it to current facts and app roots. | [analysis/context.rs](../crates/astro-diagnostics/src/analysis/context.rs) |
| Run rules | Each rule reads its assigned pages and can look up targets across the workspace. Suppression and sorting produce the visible diagnostics. | [analysis.rs](../crates/astro-diagnostics/src/analysis.rs) |
| Render the report | A `CheckReport` contains the workspace summary and diagnostics. Renderers produce text, JSON (schema v1) or HTML. | [report.rs](../crates/astro-diagnostics/src/report.rs) |

A [session](#incremental-analysis) keeps the facts, plan and findings between
checks. [Diff](#fingerprints-and-diffing) uses one session for both checkouts,
then compares the two reports by fingerprint. With `check --baseline`, the
first report comes from saved JSON.

### File facts and module resolution

The [Rust API](../crates/astro-diagnostics/README.md#inspect-file-facts)
exposes owned snapshots. The Astro compiler's Oxc fork parses frontmatter and
template together. The semantic builder binds references to declarations,
including callback parameters and isolated browser scripts. Extraction copies
facts and a small set of expressions for evaluation, then drops the arena.
A recovered parse can provide both useful elements and `ParseIssue` records.

Each element has a file-local ID, parent, opening tag, contents, ordered
attributes, binding and enclosing expression spans. A loop contributes a
single source occurrence. Astro records slots, fragments, comments, scripts,
styles, headings and element IDs for images, links and explicit IDs. Props
keep their declaration, optional flag, destructured binding and default span.
An incomplete declaration can still expose the known members. JSX and TSX
record interaction evidence against individual component declarations.

`analyze_workspace` indexes Astro, JS, MJS, TS, JSX and TSX files discovered
under app source roots. The linker follows local default, named and namespace
imports, re-exports, directory indexes and per-app tsconfig path mappings.
Type-only bindings provide no runtime target. Import queries, cycles, ambiguous
targets and unreadable modules carry an unknown reason. Resolutions identify
a definition by workspace-relative path and source span, with intermediate
import and re-export sites in order. The CLI uses the same index and includes
callers outside the report filters. Markdown and MDX retain their own parsers
and contribute to diagnostics independently of the public file snapshots.

A rule receives a borrowed `PageView`. For Astro, the view reads the
evaluated `FileFacts` directly. It walks heading and image element IDs and
uses the current attribute values, even if only an imported constant changed.
The page record holds recovery warnings, suppressions and lazy import usage.
Markdown and MDX views borrow the facts from their respective parsers.
The store keeps the source text once per retained file.

### Static values and missing evidence

The evaluator reads literals, constant references, object members, additions,
template strings and object spreads. It never executes project code. Calls,
mutated or escaped objects and evaluation limits can leave values unknown.
An object with a dynamic spread can still provide keys and later overrides.
HTML keeps the first duplicate attribute. Component props keep the last one.
`ElementFact::origin` gives the supplying attribute or spread when known.

Presence answers whether a key is supplied. A present key can have an
unknown value. Missing evidence warrants a diagnostic only when absence
is established and the relevant input is complete. For example, a malformed
frontmatter block prevents a missing-title report, and a dynamic spread can
hide a missing image attribute. Reporting an unused prop also needs at least
one caller and a resolved target.

### Rule registry

Each entry in `analysis/registry.rs` pairs a stable id and description with
a check function and its dependencies. Context construction validates the
requested ids and selects the rules once. The same selection controls whether to discover
build output and which checks append to the shared diagnostics list.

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

Oxc spans and the public snapshots use half-open byte offsets into the
original UTF-8 source. A per-file line index handles CRLF and a trailing
empty line. Markdown and MDX extractors mask code and frontmatter with
equal-length whitespace to keep offsets in the same coordinate system.

The Markdown scanner builds one buffer for the full file. During that pass
it tracks fences, reads ATX headings from the original lines and passes
masked MDX lines to the import collector. This keeps inline code in heading
text and skips code examples when extracting imports. Oxc reads MDX import
declarations from the masked buffer so aliases and comments preserve their
original coordinates. Import spans include trailing whitespace up to the
end of the line. A subsequent statement on the same line stays visible to
the unused import check.
Inside a fence, the scanner checks only lines containing a run of at least
three matching markers. A closing line must still satisfy the opening run
length and whitespace rules. The scanner blanks the entire block in fixed
size chunks, preserving every CR and LF and counting only LF as a line break.

The template scanner visits opening tags, matched closing tags and opaque
regions in source order. It borrows names and values from the input, reuses
an attribute buffer and tracks unclosed tags on an explicit stack. MDX
collects headings, images, islands and attribute links with one line cursor.
Only imported tags need call records for later prop and interaction analysis.
Rendered HTML uses the same scanner for links and IDs. Neither path retains
a document tree or copies prose into text nodes.

MDX combines ATX and HTML headings by their opening byte offsets. An ATX
marker inside an attribute, comment, expression or raw text is ignored.
HTML heading text comes from the original source between markup spans.
Dynamic headings still contribute a level, but an uncertain slug or ID
prevents a missing-fragment warning. Image dimensions use the same presence
checks as Astro. A spread can supply missing attributes, and an explicit
`alt` after a spread determines the final value. Plain Markdown keeps its
own image extraction because braces there can be literal prose.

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
explicit `id=`/`name=` attributes scraped from raw HTML. A single scan of
the raw source checks both names at each equals sign. Each combination of
name and quote style tracks its own closing quote so malformed markup
cannot hide a different kind of anchor. Slug reconstruction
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

### Indexes and parallelism

Discovery reads directories in parallel, one level at a time. Each directory
is read once and symlinks are skipped. An Astro config takes ownership of
its subtree before the next level is queued. Sorting the apps and their
files by path keeps file numbers independent of worker scheduling. Discovery
builds a temporary sort key once per file. Replacing separators with NUL in
the key preserves component order, including `a/b.mdx` before `a.mdx`.
One inventory maps workspace-relative paths to snapshot-local `FileId`s.
Native modules occupy a sorted prefix so module resolution can never
mistake a Markdown page or a public asset for a module. The same IDs index
source records, module links, MDX imports, component evidence and fragment
dependencies. Initial analysis consumes source results in workspace
order as it assigns IDs. This avoids a second path lookup for each page.
Public assets get an ID without consuming a source result. Reindexing
assigns fresh IDs and discards old diagnostic dependencies. API callers
still use workspace-relative paths.

Each link pass caches module lookups by importing directory and specifier.
In a single app, all directories share non-relative lookups. The cache
borrows the path and specifier and stores a file ID or the reason resolution failed.
It expires at the end of the pass, so a newly added file can resolve a
missing import or make a previous match ambiguous. Export resolution
tracks cycles by file ID and export name.

MDX and native modules use the same `ImportBinding` records. Each binding
keeps the local name, exported name, identifier span and type-only flag.
Each MDX page keeps one link per runtime binding or static namespace member
such as `UI.Counter`. The linker follows the requested export through
re-exports. A local link holds the definition's file ID and span or a
resolution error. External imports keep their slot empty. Changing a
namespace member in the markup also invalidates the page's links.

The MDX scanner associates direct tags with the original binding spans.
When a body or attribute expression may contain JSX, Oxc resolves the
page's imports, exports and expressions together in a temporary TSX module
before linking. Each JSX opening tag maps back to its byte range in the
original expression. Its root symbol identifies the import, so a callback
parameter named `Card` cannot supply props to an imported `Card`. Tags in
export declarations can use imports but do not count as page calls.
The scanner merges calls and islands in source order and discards the
module. If parsing fails, it keeps direct tags and skips nested calls and
unused-import warnings for that page.

`callers` and `references_to` each build a reverse index on the first query.
The indexes belong to one immutable snapshot. Calls return elements in
source order, and references exclude the definition itself. A CLI check
does not allocate either reverse index.

Source reads and parsing share the current Rayon pool. In a large batch,
filesystem contention can increase read latency before parsing has enough
workers. On Apple Silicon macOS with more than four workers and at least
128 sources, refresh uses at most half the pool rounded up, with a minimum
of four readers. Fresh analysis uses one fewer reader to leave more
capacity for parsing. Other batches use the full pool by default. Both
the library and CLI honor [the reader limit](cli.md#profile-a-run).

When the limit is below the available parallelism, each reader takes up to
32 consecutive inputs at a time. It compares retained source bytes before
queuing any parsing and waits for the batch of parses before taking more
inputs. Files larger than 256 KiB are parsed inline to bound the queued
source buffers. Each source owns its output and timing slots, preserving
inventory order across task completion orders. With no reduction in
parallelism, each worker reads and parses a file directly.

Recursive evaluation visits recipes
in source order to keep cycle and depth-limit decisions deterministic.
Once values are fixed, workers can assemble attributes, headings and
links independently for each changed file. Rules share immutable inputs.
Fragment checks share a lazily initialized anchor set per target,
including pages outside the report filters. A case-insensitive lookup table
is built only when a fragment misses the exact set on a fully understood
page. A one-shot check or diff releases large batches of page facts,
native files, link tables and expression recipes on the worker pool.
Ordered inputs and a final sort determine report order.
Hash maps are used for lookup.

### Incremental analysis

An update changes the facts. The next check decides which rules to rerun
and returns a complete report.

1. [`WorkspaceSession::apply`](../crates/astro-diagnostics/src/facts/session.rs)
   records edits and reevaluated importers. Several updates can precede one check.
2. [`DiagnosticCache::recheck_scopes`](../crates/astro-diagnostics/src/analysis/incremental.rs)
   translates the accumulated edits into a list of pages for each
   [rule dependency](../crates/astro-diagnostics/src/analysis/registry.rs).
3. [`run_rules`](../crates/astro-diagnostics/src/analysis.rs) and
   [`Findings::retain`](../crates/astro-diagnostics/src/analysis/findings.rs)
   use the same `Scopes::pages_for` result. The runner rechecks those pages
   and the cache drops their old findings, even if the rule now reports nothing.

#### Updating facts

`WorkspaceSession` retains source text and lowered expressions in memory.
`update` reads the paths supplied by a watcher. `refresh` discovers the
workspace again and compares bytes with the last readable source before
validating UTF-8. Equal timestamps or file sizes cannot hide edits. New
paths, removals and configuration changes trigger discovery. An `update`
resolves the entire watcher batch against the new IDs. It also reads sources
without reusable text, including new files, changes of app or file kind and
previously unreadable inputs. A directory or ambiguous path falls back to a
full comparison. Callers with incomplete notifications must use `refresh`.

When only Markdown, MDX or public asset paths change, the sorted module IDs
stay stable. With the same workspace and app roots and import aliases, the
session moves MDX import lists to their new page IDs and keeps the linked
modules and evaluated values. It clears reverse dependencies, component
usage and diagnostic caches that contain page IDs. Module edits in the same
batch still invalidate dependents. Changes to the set of native modules or
to import aliases within a workspace require a full relink.

For an ordinary source edit, the session follows imports and re-exports
back to their consumers, including imports of previously missing bindings.
It relinks affected MDX imports and reevaluates static values in affected
modules. If a consumer starts or stops mutating an imported
object, its producer and other consumers also need new values.

The evaluator counts references that can mutate an object or pass it to
unknown code, keyed by the defining file ID and span. Before replacing
or relinking a module, the session subtracts the old contributions from
a pending batch. It adds the new contributions after resolution and
applies the net change once. The first such reference makes the object
unsafe to evaluate. Removing the last one restores static evaluation.
Moving the same use between two consumers keeps the count unchanged.
A full relink rebuilds the counts.

#### Which pages does each rule recheck?

The session compiles filters, overrides and rule selection into a check
plan. The plan retains selected file IDs, per-app counts and relative
routes. Each check binds the IDs to current facts, sources and app roots.
This also works across the two directories of a diff. A change in check
options, inventory or import resolution discards the plan and starts a
full pass. With the same plan, an empty page list skips the rule and
keeps its findings. A rule with no page limit runs in full.

| `Dependency` | Pages checked again |
| --- | --- |
| `Local` | Reparsed pages and reevaluated importers |
| `Titles` | Selected content pages in either the old or the new title group, plus pages that lost their title |
| `Fragments` | Edited Markdown or MDX pages and pages linking directly to edited targets, including excluded targets |
| `Components` | Local changes while the component index is valid, all selected pages when shared evidence changes |
| `Routes` | Edited Markdown or MDX sources in eligible apps. A change in route eligibility rechecks all selected Markdown and MDX sources in that app |
| `BuildOutput` | Rendered links in the current build output on every call |

#### How a title edit affects sibling pages

Suppose three sibling pages have titles `A`, `A` and `B`. Changing the middle
page to `B` clears the warning on the first page and creates a warning on
the third. The rule must recheck all three. A page titled `A` in another
directory belongs to a different group.

For each selected page whose title changes, `old_titles` stores its trimmed
title (or its absence) at the last check. If the middle page goes from
`A` to `B` and back to `A` before the next check, the rule can reuse all
three results. If the page loses its title, the rule must still clear its
previous warning.

The first effective title change builds an index of title hashes and
file IDs from the current selected pages. Later batches update the index
only for changed titles. The session checks the actual title, parent
directory and content eligibility of each candidate against the current
facts. A hash collision cannot merge groups. A new plan drops the index.

The [Lean model](../proofs/Incremental/Titles.lean) separates two questions.
`indexed_eq_scheduled` shows that the index selects the same pages as a scan.
`incremental_eq_full` shows that rechecking those pages and keeping the other
findings gives the same result for each page as a full check.

#### Routes, fragments and components

Only apps with selected Markdown or MDX sources need a route index.
The index comes from the inventory, including unselected pages and public
assets. The runner reads the current Astro config for each enumerable
app on every check. If an app becomes ineligible, its old absolute-link
findings are removed even when no sources changed.

The fragment index stores both directions so retargeting a link removes
the previous dependency. A target owns its anchor set. Replacing that
target drops the set. MDX pages that needed JSX analysis reuse its unused
import set. Other pages compute unused imports on demand. The component
index covers all callers, including excluded files.
It is invalidated when an edit changes passed props, bindings or
interactions, or when evaluation reaches additional modules.

#### Reusing findings

Each finding records its source ID, its position in the rule selection
and its suppression status. The runner removes stale findings and merges
new ones into report order. Repeated rule IDs retain distinct positions.
Editing an ignore comment also rechecks suppression for retained findings
on that page. Hidden findings can become visible again.

`check_shared` returns immutable diagnostic handles. Old reports stay valid
across subsequent edits. The CLI caches compact JSON on each handle when
first needed. Replacing a diagnostic replaces its encoding, including when
only the line changed and the fingerprint stayed the same. The session
retains the latest set of findings and their encodings in memory. Callers
holding earlier shared reports keep the corresponding data alive.

A check takes the cache out of the session before scheduling workers and
returns it after the check. Concurrent checks can start cold and use
different options. Updates require exclusive access to the session.

The CLI uses one session for both directories of a `diff`. It reuses parsed
files and resolves imports against each checkout's root. A standalone `check`
still starts from disk. Neither command writes a cache to the project.

### Performance profiles

A recorder follows one invocation through the pipeline. It holds the
current phase, independent of the fact store and diagnostic report.
Parallel source and rule tasks write to disjoint slots in the input order.
Each check has its own counters for the shared component, unused import
and anchor caches. Only the closure that initializes a cache records the
build. Other requests, including concurrent waiters, count as reuses.
Without profiling, the pipeline skips clock reads, timing buffers and
cache counters.

Profile JSON v1 has `schema_version`, `threads` (Rayon pool size) and
`root`. The CLI wraps the library operation in a command phase. The
format is independent of the diagnostic and baseline schemas.

- Each phase has `name` and inclusive `wall_ns`. Each occurrence is a
  separate node. `children` follow execution order. Phase totals include
  coordination and work between instrumented steps.
- `prepare`, `sources` and `rules` also have `work_ns`, the sum of item durations.
  The two branches of `prepare` can overlap and appear in a fixed order.
  All times use monotonic elapsed nanoseconds. Never add
  work to the parent time or interpret it as CPU time.
- `files` gives each relative path, kind, byte count and status
  (`parsed`, `reused`, `unreadable`). Read, byte comparison, UTF-8
  validation, Oxc parsing and semantics, Markdown scanning (`mask_ns`),
  MDX tag scanning (including visits) and remaining extraction time partition the file
  duration. The `sources` phase includes queue waits between reading and
  parsing. Individual files record time spent in the stages themselves.
  `sources.counts.readers` gives the batch's read concurrency limit.
  The scan also collects headings and imports. Reused sources
  only have read and comparison time. Public assets have no source read.
- `rules` preserves repeated IDs and counts findings before suppression.
  `reused` means the rule was skipped entirely. `scoped_pages` counts the
  source pages offered to a rule before its own filters. It is omitted
  for rendered-link checks. Findings include retained results.
  The enclosing analysis counts diagnostics after suppression. The cache
  build durations in `caches` are included in rule time and can overlap.
- `context.counts` reports `plan_reused` (0 or 1) and `selected_pages`.
  On incremental checks, `rules.counts.retained` includes hidden findings.
  `suppress.counts.checked` covers new findings and retained findings with
  potentially changed suppressions. `sort.counts.incoming` counts new
  findings before the merge. `collect` measures building the visible list.
- Phase-specific `counts` include read attempts, source status totals
  and the number of modules evaluated. Updates record `reparsed` and
  `evaluated` from the matching `WorkspaceUpdate`, including attempts
  on unreadable files, plus `rebuilt` (0 or 1) for inventory changes.
  After rediscovery, `update.counts.skipped_sources` counts sources kept
  without a read. The `sources` phase counts a file as `reused` only after
  reading it and confirming that its bytes match.
  During a native update, `recompute/escapes` counts the modules whose
  resolved references were inspected after linking. Empty maps and lists
  are omitted.

### Measuring workspace performance

The benchmark uses 1,024 generated pages and 64 components by default.
Set `ASTRO_BENCH_ROOT` to an absolute path to measure an existing checkout.
It needs no dependency installation in the Astro app.

```sh
RAYON_NUM_THREADS=4 cargo bench --locked -p astro-diagnostics --bench workspace
ASTRO_BENCH_ROOT="$PWD/../docs" RAYON_NUM_THREADS=4 cargo bench --locked -p astro-diagnostics --bench workspace
```

The five samples follow a warm-up. Each measures a fresh `analyze_workspace`,
a batch of caller and reference queries including index construction, the
same batch on the same snapshot, an independent `check` call and a fresh
`WorkspaceSession::open`. The last column includes discovery, reading files,
Markdown and MDX parsing, and module linking. It stops before running rules
or dropping the session. For comparisons, use the
same checkout, thread count and build profile, then compare the CLI JSON
byte for byte. The benchmark also times five checks of an already open
session after a warm-up. Each report must match the independent check.

The generated fixture also measures edits to one page and a settings module
imported by every page. It reports the time to update facts, the combined
time to update and run diagnostics, and the time for a fresh check. Each
edit must produce identical JSON in both runs. The benchmark never edits
a checkout supplied through `ASTRO_BENCH_ROOT`.

Set `ASTRO_BENCH_PROFILE_DIR` to save separate JSON profiles after
the timed benchmark. Use an output directory outside the input checkout.
The benchmark records a one-shot check, opening a session, first and
repeated checks and a refresh. For the generated site it also records the
page and shared-module updates and their checks. The `add_mdx` and
`remove_mdx` profiles verify that the session reads one source on addition
and zero on removal, while retaining the native module graph.

```sh
ASTRO_BENCH_PROFILE_DIR="$PWD/target/profiles" RAYON_NUM_THREADS=4 cargo bench --locked -p astro-diagnostics --bench workspace
```

For overhead comparisons, warm each release binary, then rotate the order
of the previous binary, the new binary and the new binary with `--profile`
over 36 samples with the same inputs and thread count. Compare medians
and quartiles, checking identical diagnostic output and exit codes.
Keep machine-dependent timing thresholds out of CI.

### Sound-first policy

When the analysis cannot *prove* a diagnostic, it stays silent. Concrete
bails: root-absolute links (build-time routing is invisible statically),
dynamic link targets, unknown spread keys, unresolvable/bare import
specifiers, `interface Props extends …`, rest props, `inferSize` images,
link fragments whose target heading can't be confidently slugged.
False negatives are acceptable; false positives erode trust in a CI gate.

## Known gaps (accepted for now)

- MDX expressions contribute component calls and islands. Heading, image
  and link extraction still skips markup inside expressions.
- Dynamic imports and runtime re-exports are outside the module graph.
- `.astro` frontmatter is not parsed into key/values (frontmatter rules are
  effectively md/mdx-only).
- Only MDX uses the template scanner for embedded component markup.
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

### Checking the Lean models

The Lean package uses the compiler pinned in `proofs/lean-toolchain`.
It builds separately from Cargo. The models cover the following decisions.

| Model | What the proof establishes |
| --- | --- |
| [Presence](../proofs/Presence.lean) | Absence requires all evidence to be absent. Batching, reordering or duplicating the same evidence preserves the three-way decision after erasing unknown reasons. |
| [Sources](../proofs/Incremental/Sources.lean) | A selective update agrees with a fresh read exactly when unreported, previously readable files still have the same contents. A failed read differs from an empty file. |
| [Inventory](../proofs/Incremental/Inventory.lean) | Keeping the ordered module prefix preserves native IDs. With unique paths, each retained record has at most one new owner. |
| [Dependencies](../proofs/Incremental/Dependencies.lean) | The worklist terminates and returns exactly the nodes reachable from edits. Cycles, repeated edges and self imports are allowed. |
| [Escapes](../proofs/Incremental/Escapes.lean) | Applying a balanced batch of removed and added references gives the same count as a recount. A change in whether the count is zero determines invalidation. |
| [Fragments](../proofs/Incremental/Fragments.lean) | Replacing outgoing links updates the reverse index. A skipped owner keeps the same findings when its facts and all direct targets are unchanged, even if the targets are excluded from reporting. |
| [Titles](../proofs/Incremental/Titles.lean) | Given a fixed selection and all pending title changes, filtering hash candidates by exact key schedules every affected group. The resulting per-page duplicate finding and count agree with a full check. |

[`recheck_eq_full`](../proofs/Incremental.lean) connects reachability to
diagnostic reuse. It assumes a fixed plan, a complete edit set and a graph
that covers the inputs observed by the rule. Under these assumptions,
recomputing affected owners and retaining other results gives the same
list as running every owner, including repeated entries in the plan.
The parser, filesystem notifications, graph construction, machine integer
bounds and the dependency declarations of individual rules remain outside
the proofs. For example, a watcher that misses an edit must use `refresh`.

CI replays the declarations with Lean's kernel and regenerates two tables.
Cargo tests compare these tables to the production paths. In particular,
`Cases.lean` emits every three-module graph without self loops and all eight
edit subsets. Rust also varies the self loops and duplicates imports, for
4,096 comparisons. Other rows exercise actual session reads, MDX record
moves, fragment scopes and escape-count updates. For duplicate titles,
Lean puts all keys in one hash bucket and emits 81 transitions for two
editable pages. Rust checks the scope size and finding count and compares
the JSON report with a fresh run after intermediate edits. These finite
checks test agreement between the model and Rust.

```sh
mkdir -p target
(cd proofs && lake build && lake env leanchecker -v Presence Incremental)
(cd proofs && lake env lean -DwarningAsError=true --run Main.lean > ../target/decisions.txt)
(cd proofs && lake env lean -DwarningAsError=true --run Cases.lean > ../target/incremental.txt)
diff -u crates/astro-diagnostics/src/facts/decisions.txt target/decisions.txt
diff -u crates/astro-diagnostics/src/facts/incremental.txt target/incremental.txt
cargo test --locked -p astro-diagnostics matches_lean
```

### Checking rendered output

The `astro-reference` job builds a pinned fixture with Node 24.22.3 and
Astro. The Rust test checks headings, slot placement, links and image
attributes against the parsed HTML. Run from the repository root with
Node on the path. Cargo-only runs skip the build comparison.

```sh
mkdir -p target
(cd tests/astro-build && npm ci && npm run build && node reference.mjs > ../../target/astro-reference.json)
ASTRO_REFERENCE="$PWD/target/astro-reference.json" cargo test --locked -p astro-diagnostics --test file_facts -- --ignored
```
