# astro-diagnostics

Analyze Astro, Markdown, and MDX files from Rust. For the command-line tool,
install [astro-diagnostics-cli](https://crates.io/crates/astro-diagnostics-cli).

```rust
use astro_diagnostics::{check, render_text, CheckRequest, Error};

fn main() -> Result<(), Error> {
    let report = check(&CheckRequest {
        root: ".".into(),
        options: Default::default(),
    })?;
    print!("{}", render_text(&report));
    Ok(())
}
```

Use `diff` to compare two workspaces or `diff_reports` to compare saved results.

[API documentation](https://docs.rs/astro-diagnostics/) · [Rules](https://github.com/jp-knj/astro-diagnostics/blob/main/docs/cli.md#rules)
