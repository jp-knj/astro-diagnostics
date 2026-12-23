# astro-diagnostics-cli

Check an Astro workspace for broken links, image issues, unused imports,
and missing hydration directives.

```sh
cargo install astro-diagnostics-cli --locked
astro-diagnostics check .
```

To check a pull request against a saved report from the main branch, run
`astro-diagnostics check . --baseline baseline.json --fail-on warning`.
Only new or worsened warnings and errors fail this check.

The source checkout adds sessions and profiling after version `0.0.3`.
Run `cargo install --locked --path crates/astro-diagnostics-cli` from the
repository root to use these features.

For repeated checks, `astro-diagnostics session .` accepts newline-delimited
JSON on stdin. Send `{"op":"refresh"}` to scan the workspace, then
`{"op":"update","paths":["src/pages/index.astro"]}` after saving that file.
See [repeated checks](https://github.com/jp-knj/astro-diagnostics/blob/main/docs/cli.md#repeated-checks)
for the change list requirements.

[CLI guide, rules, and configuration](https://github.com/jp-knj/astro-diagnostics/blob/main/docs/cli.md) · [Rust library](https://crates.io/crates/astro-diagnostics)
