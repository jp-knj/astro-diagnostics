//! Run with `RAYON_NUM_THREADS=4 cargo bench --locked -p astro-diagnostics --bench workspace`.
//! Set `ASTRO_BENCH_ROOT` to measure an existing checkout instead.
//! Set `ASTRO_BENCH_PROFILE_DIR` to save profiles outside the timed samples.
use astro_diagnostics::{
    analyze_workspace, check,
    facts::Location,
    profile::{self, Profiled},
    render_json, CheckOptions, CheckRequest, Span, WorkspaceSession,
};
use std::{
    fmt::Write,
    fs,
    hint::black_box,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const PAGES: usize = 1024;
const COMPONENTS: usize = 64;

fn fixture(root: &Path) -> Vec<Location> {
    let pages = root.join("src/pages");
    let ui = root.join("src/ui");
    fs::create_dir_all(&pages).unwrap();
    fs::create_dir_all(&ui).unwrap();
    fs::write(root.join("astro.config.mjs"), "export default {};").unwrap();
    fs::write(
        root.join("src/settings.ts"),
        "export const attrs = { width: 40, height: 20, alt: 'Icon' };",
    )
    .unwrap();
    let mut exports = String::new();
    let mut targets = Vec::new();
    for i in 0..COMPONENTS {
        let path = format!("src/ui/Card{i}.astro");
        fs::write(
            root.join(&path),
            "---
interface Props { title: string }
const { title } = Astro.props;
---
<article><h2>{title}</h2><slot /></article>",
        )
        .unwrap();
        writeln!(
            exports,
            "export {{default as Card{i}}} from './Card{i}.astro';"
        )
        .unwrap();
        targets.push(Location {
            path: path.into(),
            span: Span::empty(0),
        });
    }
    fs::write(ui.join("index.ts"), exports).unwrap();
    for i in 0..PAGES {
        let a = i % COMPONENTS;
        let b = (i + 1) % COMPONENTS;
        let source = format!(
            r##"---
import {{ Card{a} as A, Card{b} as B }} from "../ui";
import {{ attrs }} from "../settings";
const title = "Page {i}";
---
<main><h1>{{title}}</h1>
  <A {{title}}><img {{...attrs}} src="/icon.svg" /></A>
  <B title={{title + "!"}}><a href="#next">Next</a></B>
  <footer id="next"></footer>
</main>"##
        );
        fs::write(pages.join(format!("page{i}.astro")), source).unwrap();
    }
    targets
}

fn time<T>(run: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let result = black_box(run());
    (result, start.elapsed())
}

fn main() {
    if let Some(path) = std::env::var_os("ASTRO_BENCH_ROOT") {
        let root = PathBuf::from(path);
        let targets: Vec<_> = analyze_workspace(&root)
            .unwrap()
            .files()
            .filter(|f| f.astro.is_some())
            .map(|f| Location {
                path: f.path.clone(),
                span: Span::empty(0),
            })
            .collect();
        assert!(!targets.is_empty(), "No Astro components found");
        measure(&root, &targets, None);
        save_profiles(&root, false);
        return;
    }

    let root = std::env::temp_dir().join(format!("astro-facts-bench-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let targets = fixture(&root);
    // Each component use has an import, an opening name and a closing name.
    // Each component also has one re-export.
    measure(&root, &targets, Some((PAGES * 2, PAGES * 6 + COMPONENTS)));
    measure_edits(&root);
    save_profiles(&root, true);
    fs::remove_dir_all(root).unwrap();
}

const EDITS: [(&str, &str, &str, &str, usize); 2] = [
    (
        "page",
        "src/pages/page0.astro",
        "id=\"next\"",
        "id=\"last\"",
        1,
    ),
    ("shared", "src/settings.ts", "width: 40,", "", PAGES + 1),
];

fn save_profiles(root: &Path, generated: bool) {
    let Some(dir) = std::env::var_os("ASTRO_BENCH_PROFILE_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    fs::create_dir_all(&dir).unwrap();
    let request = CheckRequest {
        root: root.into(),
        options: CheckOptions::default(),
    };
    let expected = save(&dir, "check", profile::check(&request).unwrap());
    let mut session = save(&dir, "open", WorkspaceSession::open_profiled(root).unwrap());
    for name in ["first_check", "repeat_check"] {
        let report = save(
            &dir,
            name,
            session.check_profiled(&request.options).unwrap(),
        );
        assert_eq!(render_json(&report), render_json(&expected));
    }
    save(&dir, "refresh", session.refresh_profiled().unwrap());
    if !generated {
        return;
    }

    for (name, file, find, replacement, affected) in EDITS {
        let path = root.join(file);
        let original = fs::read_to_string(&path).unwrap();
        fs::write(&path, original.replace(find, replacement)).unwrap();
        let change = save(&dir, name, session.update_profiled([file]).unwrap());
        assert_eq!(change.evaluated.len(), affected);
        let report = save(
            &dir,
            &format!("{name}_check"),
            session.check_profiled(&request.options).unwrap(),
        );
        assert_eq!(render_json(&report), render_json(&check(&request).unwrap()));
        fs::write(&path, original).unwrap();
        session.update([file]).unwrap();
    }

    let page = "src/pages/added.mdx";
    for (name, add) in [("add_mdx", true), ("remove_mdx", false)] {
        if add {
            fs::write(root.join(page), "# New page\n\n[link](./missing.md)").unwrap();
        } else {
            fs::remove_file(root.join(page)).unwrap();
        }
        let update = session.update_profiled([page]).unwrap();
        let sources = update
            .profile
            .root
            .children
            .iter()
            .find(|p| p.name == "sources")
            .unwrap();
        assert_eq!(sources.counts["read"], usize::from(add));
        let change = save(&dir, name, update);
        assert!(change.rebuilt && change.evaluated.is_empty());
        let report = session.check(&request.options).unwrap();
        assert_eq!(render_json(&report), render_json(&check(&request).unwrap()));
    }
}

fn save<T>(dir: &Path, name: &str, result: Profiled<T>) -> T {
    let output = dir.join(format!("{name}.json"));
    fs::write(output, serde_json::to_vec(&result.profile).unwrap()).unwrap();
    result.value
}

// Only edit the generated fixture. ASTRO_BENCH_ROOT is always read-only.
fn measure_edits(root: &Path) {
    let request = CheckRequest {
        root: root.to_owned(),
        options: CheckOptions::default(),
    };
    let mut session = WorkspaceSession::open(root).unwrap();
    for (_, file, find, replacement, affected) in EDITS {
        let path = root.join(file);
        let original = fs::read_to_string(&path).unwrap();
        let edited = original.replace(find, replacement);
        println!("{file} ({affected} evaluated) update update+check check (milliseconds)");
        for i in 0..6 {
            fs::write(&path, if i % 2 == 0 { &edited } else { &original }).unwrap();
            let (change, update) = time(|| session.update([file]).unwrap());
            assert_eq!(change.parsed, [Path::new(file)]);
            assert_eq!(change.evaluated.len(), affected);
            let (report, diagnostics) = time(|| session.check(&request.options).unwrap());
            let (fresh, full) = time(|| check(&request).unwrap());
            assert_eq!(render_json(&report), render_json(&fresh));
            if i != 0 {
                for duration in [update, update + diagnostics, full] {
                    print!("{:.4} ", duration.as_secs_f64() * 1000.0);
                }
                println!();
            }
        }
    }
}

fn measure(root: &Path, targets: &[Location], mut expected: Option<(usize, usize)>) {
    let request = CheckRequest {
        root: root.to_owned(),
        options: CheckOptions::default(),
    };
    // Warm the filesystem and Rayon before collecting independent samples.
    let report = check(&request).unwrap();
    println!(
        "{} targets, {} diagnostics",
        targets.len(),
        report.diagnostics.len()
    );
    println!("analyze first_batch repeat_batch check session_open (milliseconds)");
    for _ in 0..5 {
        let (ws, analyze) = time(|| analyze_workspace(root).unwrap());
        let batch = || {
            let mut counts = (0, 0);
            for def in targets {
                for (path, element) in ws.callers(def) {
                    black_box((path, element.opening));
                    counts.0 += 1;
                }
                for reference in ws.references_to(def) {
                    black_box((&reference.path, reference.span));
                    counts.1 += 1;
                }
            }
            counts
        };
        let (counts, first) = time(batch);
        let (again, repeat) = time(batch);
        assert_eq!(counts, again);
        assert_eq!(counts, *expected.get_or_insert(counts));
        drop(ws);
        let (_, diagnostics) = time(|| check(&request).unwrap());
        // Opening a fresh session includes Markdown and MDX parsing and
        // module linking, independent of rule execution and report rendering.
        let (session, open) = time(|| WorkspaceSession::open(root).unwrap());
        drop(session);
        for duration in [analyze, first, repeat, diagnostics, open] {
            print!("{:.4} ", duration.as_secs_f64() * 1000.0);
        }
        println!();
    }
    let (callers, references) = expected.unwrap();
    println!("{callers} callers, {references} references");

    let session = WorkspaceSession::open(root).unwrap();
    let expected = render_json(&report);
    assert_eq!(
        render_json(&session.check(&request.options).unwrap()),
        expected
    );
    println!("repeat session check (milliseconds)");
    for _ in 0..5 {
        let (again, elapsed) = time(|| session.check(&request.options).unwrap());
        assert_eq!(render_json(&again), expected);
        println!("{:.4}", elapsed.as_secs_f64() * 1000.0);
    }
}
