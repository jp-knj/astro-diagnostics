# astro-diagnostics-cli

Check an Astro workspace for broken links, image issues, unused imports,
and missing hydration directives.

```sh
cargo install --git https://github.com/jp-knj/astro-diagnostics --locked astro-diagnostics-cli
astro-diagnostics check .
```

To check a pull request against a saved report from the main branch, run
`astro-diagnostics check . --baseline baseline.json --fail-on warning`.
Only new or worsened warnings and errors fail this check.

[CLI guide, rules, and configuration](https://github.com/jp-knj/astro-diagnostics/blob/main/docs/cli.md) · [Rust library](https://crates.io/crates/astro-diagnostics)
