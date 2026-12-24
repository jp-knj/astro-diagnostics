# CLI guide

Run commands from an Astro project or a workspace containing multiple
Astro apps. [Try the examples](../examples/README.md) for a small project
with a known regression.

- Install the released CLI with `cargo install astro-diagnostics-cli --locked`.
  Version `0.0.3` supports `check`, `diff` and saved baselines.
- Use the [npm preview](../npm/README.md) with Node.js to try this checkout
  without Rust. The preview and source builds support `--version` and default
  to the current directory when you omit the path from `check` or `session`.
- For `session` and profiling, build this checkout with
  `cargo install --locked --path crates/astro-diagnostics-cli` from the
  repository root. To run without installing, use
  `cargo run --quiet --locked -- check examples/head` and replace the
  arguments after `--` with the command you want.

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

## Repeated checks

An editor or file watcher can run `astro-diagnostics session .` once and
keep the process open. It reads one JSON object per line from stdin and
flushes one compact JSON reply per line on stdout. For example, run
`astro-diagnostics session .`, enter the first line, save the page and
then enter the second line.

```jsonl
{"op":"refresh"}
{"op":"update","paths":["src/pages/index.astro"]}
```

The first valid request opens and checks the whole workspace. Subsequent
requests reuse parsed sources, indexes and diagnostic results in memory. The session has no
background watcher and writes no cache to disk.

- **`update`** takes the complete list of changed workspace-relative paths
  since the previous successful reply. Include both paths of a rename.
  Unknown paths, removals and config files trigger rediscovery. The session
  then reads the listed sources and any new, reclassified or previously
  unreadable sources. A directory event triggers a full comparison. An
  empty list means no sources changed. Omitted edits can leave stale facts
  even when rediscovery runs.
- **`refresh`** rediscovers files and compares their contents. Use it when
  events may have been missed or an external tsconfig dependency changes.

Both operations return a complete workspace report. A page edit can also
affect incoming fragment links, sibling titles and component usage.
The session rechecks those dependencies and reuses unaffected findings.
Changes to the inventory, import resolution or check options trigger a full
diagnostic pass. Each request reloads `astro-diagnostics.toml`. Route
eligibility is checked against the current Astro config and rendered-link
checks read current build output. The session reuses JSON for unchanged
findings and still sends the full report in every reply.
The flags `--rule`, `--include`, `--exclude` and `--fail-on` work as in `check`.

The reply includes `report` (the same JSON object as `check --json -`),
`exit_code` (0 or 1 using the configured severity) and `update`. An initial
open returns `"update":null`. Subsequent replies include counts for
`reparsed` and `evaluated`, and a `rebuilt` flag for inventory changes.
Adding a Markdown page can set `rebuilt` to true with zero modules evaluated.
Invalid requests and failed checks return `exit_code` 2 and an `error`
string. The next valid request starts from disk so a missed edit cannot
survive a failed request. Closing stdin ends the process with status 0.
Read each reply's `exit_code` to decide whether a check passed.

Use `--profile` for a summary per request on stderr. With
`--profile-json FILE`, each successful request replaces the previous
profile. Timing includes report serialization and excludes time waiting
for input or writing the reply.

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

## Profile a run

Use `--profile` for a timing tree on stderr. Each parallel batch lists up
to five slow files or rules. Use `--profile-json FILE` for every source,
rule invocation and cache counter. The flags can be combined.

```sh
astro-diagnostics check . --profile
astro-diagnostics check . --profile-json timings.json --json -
astro-diagnostics diff --base ../main-checkout --head . --profile --profile-json diff-times.json
```

If source reads dominate, try limiting simultaneous file reads while
keeping the same number of Rayon workers for parsing and rules.

```sh
RAYON_NUM_THREADS=8 ASTRO_DIAGNOSTICS_MAX_READERS=3 astro-diagnostics check . --profile
```

`ASTRO_DIAGNOSTICS_MAX_READERS` sets a positive integer limit per source
batch for checks, diffs and sessions. The limit cannot exceed the pool
size or file count. An unset, zero or invalid value selects the automatic
setting. For example, on Apple Silicon with eight workers and at least
128 sources, the default allows three simultaneous reads during initial
analysis and four during refresh. See `readers` in the `sources` row for
the effective limit. Directory discovery and reading config files are
independent of this setting.

The CLI measures from loading configuration through rendering and writing
the requested reports. It excludes process startup, argument parsing and
output of the profile itself. A saved baseline adds loading and comparison
to the tree. A directory diff shows both checks and the refresh in between.

Read the parent time to see how long a phase took. **Work** adds durations
of tasks that can run concurrently, so it can exceed that time. For
example, two rules that each run for 5 ms can finish together in 5 ms.
Rule times include waiting for shared indexes. The cache rows count each
build once, even if several rules needed the result. In the JSON profile
of a directory diff, inspect `head_check` for each rule’s `reused` flag
and `scoped_pages` count. A reused rule can still have findings in the report.
On a repeated session check, `context.counts.plan_reused` shows whether
the filters and file selection were reused. `sort.counts.incoming` shows
how many findings the runner merged into the previous results.

The profile file contains workspace-relative filenames and timings. It
omits source text and diagnostic messages. Choose a separate path from
baselines and report files. `-` is reserved for diagnostic JSON. Findings
that cause exit code 1 still produce a profile. An invalid profile path or
failed write gives exit code 2. See the [profile format](design.md#performance-profiles)
for the fields and timing boundaries.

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
| `unused-local-import` | A local import binding with no detected use in the file |
| `unused-component-prop` | A declared prop that no known call site passes |
| `parse-warning` | Unreadable source or syntax the parser recovered from |

The island check looks for hooks, event handlers, and browser globals in
imported components. In MDX, the island and component prop checks also
inspect JSX inside expressions such as `{items.map(x => <Card title={x} />)}`
and `<Layout header={<Menu client:idle />} />`. Each tag counts once,
regardless of how many items the loop renders. See the
[design notes](design.md) for analysis limits.

`unused-local-import` checks individual bindings. In MDX, a component tag,
an export or a JavaScript expression can use an import. Prose, code examples,
comments and a callback parameter with the same name do not count. Review
the module before removing its last binding. For example, if a module
registers a custom element at load time, keep `import './register.js'` so
the registration still runs.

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
