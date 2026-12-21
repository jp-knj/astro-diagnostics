# astro-diagnostics

Find broken links, missing image dimensions, unused imports, and hydration
issues in Astro, Markdown, and MDX. Run it alongside `astro check`.

```sh
cargo install --git https://github.com/jp-knj/astro-diagnostics --locked astro-diagnostics-cli
astro-diagnostics check .
```

For prebuilt binaries and local npm installs, see the [CLI guide](docs/cli.md#installation).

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

[CLI and rules](docs/cli.md) · [Rust library](crates/astro-diagnostics/README.md) · [Design](docs/design.md)
