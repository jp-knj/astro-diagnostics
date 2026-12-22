# astro-diagnostics

Analyze Astro, Markdown, and MDX files from Rust. For the command-line tool,
install [astro-diagnostics-cli](https://crates.io/crates/astro-diagnostics-cli).

```rust,no_run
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

## Inspect file facts

`analyze_file` accepts an in-memory source string and uses the extension to
select Astro, JS, MJS, TS, JSX or TSX. It performs no filesystem lookup.
Inspect `issues` for syntax errors, including those the parser recovered from.

```rust
use astro_diagnostics::{analyze_file, facts::{Presence, StaticValue}, Error};
use std::path::Path;

fn main() -> Result<(), Error> {
    let source = r#"<img {...props} width={320} />"#;
    let file = analyze_file(Path::new("Photo.astro"), source)?;
    let image = &file.elements[0];
    assert_eq!(image.opening.slice(source), source);
    assert_eq!(image.presence("width"), Presence::Present);
    assert!(matches!(image.presence("alt"), Presence::Unknown(_)));
    assert!(matches!(image.value("width"), Some(StaticValue::Unknown(_))));
    Ok(())
}
```

An earlier spread could supply the first HTML `width` attribute. Put
`width={320}` before the spread to make its value known. Component props
use the last supplied value.

Use `analyze_workspace` to follow bindings and constants through imports and
re-exports. Paths in the snapshot are relative to the workspace root.

```rust,no_run
use astro_diagnostics::{analyze_workspace, Error};
use std::path::Path;

fn main() -> Result<(), Error> {
    let workspace = analyze_workspace(Path::new("."))?;
    for file in workspace.files() {
        for element in &file.elements {
            if let Ok(target) = workspace.resolve(&file.path, element.name_span) {
                let definition = &target.definition;
                println!("{} -> {} ({} callers)", element.name,
                    definition.path.display(), workspace.callers(definition).count());
            }
        }
    }
    Ok(())
}
```

`Resolution::via` lists import and re-export locations. Use `references_to`
for other resolved uses and `value(path, span)` for a static value. Locations
and element IDs belong to one snapshot. Source spans are half-open UTF-8 byte
ranges. `FileFacts::line` gives the one-based line at a byte offset.
The synthetic default export of an Astro component uses `Span::empty(0)`.

## Recheck after edits

Keep a `WorkspaceSession` open when processing repeated edits. It retains
source text and parsed expressions in memory. Pass every changed path
relative to the workspace root, including both paths of a rename.

```rust,no_run
use astro_diagnostics::{CheckOptions, Error, WorkspaceSession};
use std::path::Path;

fn main() -> Result<(), Error> {
    let mut session = WorkspaceSession::open(Path::new("."))?;
    // After a watcher reports a change on disk:
    let update = session.update(["src/settings.ts"])?;
    println!("Parsed {:?}, evaluated {:?}", update.parsed, update.evaluated);
    let report = session.check(&CheckOptions::default())?;
    println!("{} diagnostics", report.diagnostics.len());
    Ok(())
}
```

Additions, removals and config changes trigger rediscovery. Even then,
`update` relies on your list for edits to existing files. It also reads
new, reclassified and previously unreadable sources during rediscovery.
If the list is incomplete, call `session.refresh()?` to discover files
and compare all source contents. Use `session.analysis()` to query the
updated facts. Each `session.check()` returns a full report and reuses
unaffected findings. Edits can invalidate unchanged pages through imports,
incoming fragment links, sibling titles and component usage. The session
checks the current route configuration and build output on each call when
those rules are selected.
Changing the check options, inventory or import resolution starts a full
diagnostic pass.

For an editor that keeps multiple snapshots, `session.check_shared(&options)`
returns a `CheckReport<SharedDiagnostic>`. Each entry dereferences to a
`Diagnostic`. Unchanged entries share memory across reports. Old reports
remain readable after edits. Use `render_json(&report)` for the normal
report format, or `diagnostic.compact_json()?` for a cached JSON fragment.
`check_shared_profiled` measures the same operation. The existing
`session.check()` continues to return owned diagnostics.

[API documentation](https://docs.rs/astro-diagnostics/) · [Rules](https://github.com/jp-knj/astro-diagnostics/blob/main/docs/cli.md#rules)

## Profile a check

A profiled call returns the result in `value` and an independent, serializable
`profile`. You can request timings on any call without changing the session
or the diagnostic options.

```rust,no_run
use astro_diagnostics::{CheckOptions, Error, WorkspaceSession};
use std::path::Path;

fn main() -> Result<(), Error> {
    let opened = WorkspaceSession::open_profiled(Path::new("."))?;
    let mut session = opened.value;
    let update = session.update_profiled(["src/settings.ts"])?;
    let check = session.check_profiled(&CheckOptions::default())?;
    println!("{} evaluated in {} ns", update.value.evaluated.len(), update.profile.root.wall_ns);
    println!("{} findings", check.value.diagnostics.len());
    println!("{}", serde_json::to_string(&check.profile).unwrap());
    Ok(())
}
```

Use `profile::check` and `profile::diff` for one-shot operations, or
`session.refresh_profiled()` to rediscover the workspace. The CLI also
measures configuration and report output. Parallel task durations can
overlap. Use the root's `wall_ns` for the elapsed time of the operation.

In a diff profile, `prepare` groups `base_open` and `head_discovery` on
the same Rayon pool. Its `work_ns` sums the two branch durations. The
`head_refresh` phase compares source bytes and reports how many files were
reused. When both checkouts have the same inventory, `compare_imports`
checks whether existing import targets still resolve to the same files.
