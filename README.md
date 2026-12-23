# astro-diagnostics

Check Astro, Markdown and MDX files together. Find broken links, missing
image dimensions, unused imports and hydration issues. In CI, compare two
reports to see which problems a pull request introduced.

## Try a heading change

Renaming a heading in `guide.md` can break a link in `index.md` even when
the pull request never touches `index.md`. Try it from this repository root
with Rust installed. The sample needs no Astro build.

```sh
cargo run --quiet --locked -- diff --base examples/base --head examples/head
```

```text
new      src/pages/index.md:3 warning [broken-link-fragment] Link fragment `#what-to-pack` does not match any heading or anchor id in `src/pages/guide.md`.
  help: Fix the fragment or add the missing heading/id, or silence with `<!-- astro-diagnostics-ignore broken-link-fragment -->`.

1 new, 0 worsened, 0 improved, 1 unchanged
```

Both versions already skip a heading level. The summary counts that warning
as unchanged. [Run the examples](examples/README.md) to fix the link, try a
saved baseline, or watch a Node.js client recheck each edit.

## Check your site

With Node.js and the [npm preview archive](npm/README.md), run this from
your Astro project. The package includes the CLI, so you can skip Rust.

```sh
npx --offline --yes file:/path/to/astro-diagnostics-0.0.3-preview.tgz check
```

To install the released CLI with Cargo, run

```sh
cargo install astro-diagnostics-cli --locked
astro-diagnostics check .
```

If your app has a fresh `dist/`, the same command also checks rendered links.

## Catch regressions in CI

Save a baseline on the main branch and make it available to the pull request.

```sh
# On main
astro-diagnostics check . --save-baseline baseline.json

# On the pull request
astro-diagnostics check . --baseline baseline.json --fail-on warning
```

This flags new or worsened warnings and errors. Existing findings can stay in the baseline.

## Recheck after edits

The source checkout also includes [sessions](docs/cli.md#repeated-checks)
for editors and file watchers and [profiling](docs/cli.md#profile-a-run)
for inspecting the work each check performs. These features were added after
the `0.0.3` release. With Node.js and Rust installed, run the demo from this
repository root.

```sh
node examples/session.mjs
```

The demo opens the sample once, renames the heading, then fixes the link.
It edits a temporary copy and prints a report after each step.

[CLI and rules](docs/cli.md) · [Rust library](crates/astro-diagnostics/README.md) · [How checks work](docs/design.md#architecture) · [Incremental analysis](docs/design.md#incremental-analysis)
