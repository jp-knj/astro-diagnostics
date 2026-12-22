//! HTML and JSON report rendering.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::{
    analysis, CheckReport, Diagnostic, DiagnosticChange, DiagnosticChangeKind, DiffReport,
};

pub(crate) fn render_html(report: &CheckReport) -> String {
    let grouped = group_diagnostics(report);
    let unscoped = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.path.is_none())
        .collect::<Vec<_>>();

    let mut html = String::new();
    html.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    html.push_str("<title>Astro Diagnostics Check Report</title>");
    html.push_str("<style>");
    html.push_str(
        "body{font-family:ui-sans-serif,system-ui,sans-serif;margin:2rem;background:#f7f4ee;color:#1f2937;}\
         h1,h2,h3{margin:0 0 .75rem;}\
         .summary{display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:1rem;margin:1.5rem 0;}\
         .card{background:#fff;border:1px solid #d6d3d1;border-radius:12px;padding:1rem;}\
         .diagnostic{border-top:1px solid #e7e5e4;padding:.75rem 0;}\
         .diagnostic:first-child{border-top:0;padding-top:0;}\
         .meta{font-size:.9rem;color:#57534e;margin-bottom:.25rem;}\
         .sev{display:inline-block;padding:.1rem .45rem;border-radius:999px;font-size:.75rem;font-weight:700;text-transform:uppercase;letter-spacing:.04em;}\
         .sev-info{background:#dbeafe;color:#1d4ed8;}\
         .sev-warning{background:#fef3c7;color:#b45309;}\
         .sev-error{background:#fee2e2;color:#b91c1c;}\
         code{font-family:ui-monospace,SFMono-Regular,monospace;font-size:.9em;}\
         .file-group{margin-top:1rem;padding-top:1rem;border-top:1px solid #d6d3d1;}\
         .file-group:first-of-type{border-top:0;padding-top:0;}\
         .empty{color:#78716c;font-style:italic;}",
    );
    html.push_str("</style></head><body>");
    html.push_str("<h1>Astro Diagnostics Check Report</h1>");
    html.push_str(&format!(
        "<p>Workspace: <code>{}</code></p>",
        escape_html(&report.workspace.root.display().to_string())
    ));
    html.push_str("<div class=\"summary\">");
    html.push_str(&format!(
        "<div class=\"card\"><h2>Diagnostics</h2><p>{}</p></div>",
        report.diagnostics.len()
    ));
    html.push_str(&format!(
        "<div class=\"card\"><h2>Apps</h2><p>{}</p></div>",
        report.workspace.apps.len()
    ));
    html.push_str(&format!(
        "<div class=\"card\"><h2>Files</h2><p>{}</p></div>",
        report.workspace.file_count
    ));
    html.push_str("</div>");

    if report.diagnostics.is_empty() {
        html.push_str("<p class=\"empty\">No diagnostics.</p>");
    }

    for (app_name, file_groups) in grouped {
        html.push_str(&format!(
            "<section class=\"card\"><h2>{}</h2>",
            escape_html(&app_name)
        ));
        for (file_path, diagnostics) in file_groups {
            html.push_str("<div class=\"file-group\">");
            html.push_str(&format!(
                "<h3><code>{}</code></h3>",
                escape_html(&file_path)
            ));
            for diagnostic in diagnostics {
                html.push_str(&render_diagnostic(diagnostic));
            }
            html.push_str("</div>");
        }
        html.push_str("</section>");
    }

    if !unscoped.is_empty() {
        html.push_str("<section class=\"card\"><h2>Workspace Diagnostics</h2>");
        for diagnostic in unscoped {
            html.push_str(&render_diagnostic(diagnostic));
        }
        html.push_str("</section>");
    }

    html.push_str("</body></html>");
    html
}

pub(crate) fn render_json<D: serde::Serialize>(report: &CheckReport<D>) -> String {
    serde_json::to_string_pretty(report).expect("check report should serialize")
}

pub(crate) fn render_diff_html(report: &DiffReport) -> String {
    let change_kinds = [
        (DiagnosticChangeKind::New, "New"),
        (DiagnosticChangeKind::Worsened, "Worsened"),
        (DiagnosticChangeKind::Unchanged, "Unchanged"),
        (DiagnosticChangeKind::Improved, "Improved"),
    ];
    let mut html = String::new();
    html.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    html.push_str("<title>Astro Diagnostics Diff Report</title>");
    html.push_str("<style>");
    html.push_str(
        "body{font-family:ui-sans-serif,system-ui,sans-serif;margin:2rem;background:#f7f4ee;color:#1f2937;}\
         h1,h2,h3{margin:0 0 .75rem;}\
         .summary{display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:1rem;margin:1.5rem 0;}\
         .card{background:#fff;border:1px solid #d6d3d1;border-radius:12px;padding:1rem;}\
         .diagnostic{border-top:1px solid #e7e5e4;padding:.75rem 0;}\
         .diagnostic:first-child{border-top:0;padding-top:0;}\
         .meta{font-size:.9rem;color:#57534e;margin-bottom:.25rem;}\
         .sev{display:inline-block;padding:.1rem .45rem;border-radius:999px;font-size:.75rem;font-weight:700;text-transform:uppercase;letter-spacing:.04em;}\
         .sev-info{background:#dbeafe;color:#1d4ed8;}\
         .sev-warning{background:#fef3c7;color:#b45309;}\
         .sev-error{background:#fee2e2;color:#b91c1c;}\
         .change{display:inline-block;padding:.1rem .45rem;border-radius:999px;font-size:.75rem;font-weight:700;text-transform:uppercase;letter-spacing:.04em;background:#e7e5e4;color:#44403c;margin-right:.35rem;}\
         code{font-family:ui-monospace,SFMono-Regular,monospace;font-size:.9em;}\
         .empty{color:#78716c;font-style:italic;}",
    );
    html.push_str("</style></head><body>");
    html.push_str("<h1>Astro Diagnostics Diff Report</h1>");
    html.push_str(&format!(
        "<p>Base: <code>{}</code><br>Head: <code>{}</code></p>",
        escape_html(&report.base.root.display().to_string()),
        escape_html(&report.head.root.display().to_string())
    ));
    html.push_str("<div class=\"summary\">");
    html.push_str(&format!(
        "<div class=\"card\"><h2>Changes</h2><p>{}</p></div>",
        report.changes.len()
    ));
    for (kind, label) in change_kinds {
        html.push_str(&format!(
            "<div class=\"card\"><h2>{}</h2><p>{}</p></div>",
            label,
            report
                .changes
                .iter()
                .filter(|change| change.kind == kind)
                .count()
        ));
    }
    html.push_str("</div>");

    if report.changes.is_empty() {
        html.push_str("<p class=\"empty\">No changes.</p>");
    }

    for (kind, label) in change_kinds {
        let changes = report
            .changes
            .iter()
            .filter(|change| change.kind == kind)
            .collect::<Vec<_>>();

        if changes.is_empty() {
            continue;
        }

        html.push_str(&format!("<section class=\"card\"><h2>{label}</h2>"));
        for change in changes {
            html.push_str(&render_diff_change(change));
        }
        html.push_str("</section>");
    }

    html.push_str("</body></html>");
    html
}

pub(crate) fn render_diff_json(report: &DiffReport) -> String {
    serde_json::to_string_pretty(report).expect("diff report should serialize")
}

pub(crate) fn render_text(report: &CheckReport) -> String {
    let mut out = String::new();

    for diagnostic in &report.diagnostics {
        out.push_str(&diagnostic_text_line(diagnostic));
    }

    if !report.diagnostics.is_empty() {
        out.push('\n');
    }
    out.push_str(&format!(
        "{} checked: {}\n",
        count_noun(report.workspace.file_count, "file"),
        severity_tally(report.diagnostics.iter())
    ));
    out
}

pub(crate) fn render_diff_text(report: &DiffReport) -> String {
    let mut out = String::new();
    let mut shown = 0usize;

    for change in &report.changes {
        // Unchanged diagnostics stay in JSON/HTML but are noise in a terminal.
        if change.kind == DiagnosticChangeKind::Unchanged {
            continue;
        }
        out.push_str(&format!("{:9}", change_kind_label(change.kind)));
        out.push_str(&diagnostic_text_line(&change.diagnostic));
        shown += 1;
    }

    if shown > 0 {
        out.push('\n');
    }
    let count_of = |kind| {
        report
            .changes
            .iter()
            .filter(|change| change.kind == kind)
            .count()
    };
    out.push_str(&format!(
        "{} new, {} worsened, {} improved, {} unchanged\n",
        count_of(DiagnosticChangeKind::New),
        count_of(DiagnosticChangeKind::Worsened),
        count_of(DiagnosticChangeKind::Improved),
        count_of(DiagnosticChangeKind::Unchanged),
    ));
    out
}

/// `path:line severity [rule] message` plus an indented help line.
fn diagnostic_text_line(diagnostic: &Diagnostic) -> String {
    let location = diagnostic.path.as_ref().map_or_else(
        || "(workspace)".to_owned(),
        |path| {
            let path = path.to_string_lossy().replace('\\', "/");
            diagnostic
                .line
                .map_or_else(|| path.clone(), |line| format!("{path}:{line}"))
        },
    );

    let mut out = format!(
        "{location} {} [{}] {}\n",
        diagnostic.severity_label(),
        diagnostic.rule,
        diagnostic.message
    );
    if let Some(help) = &diagnostic.help {
        out.push_str(&format!("  help: {help}\n"));
    }
    out
}

fn severity_tally<'a>(diagnostics: impl Iterator<Item = &'a Diagnostic>) -> String {
    let (mut errors, mut warnings, mut infos) = (0usize, 0usize, 0usize);
    for diagnostic in diagnostics {
        match diagnostic.severity {
            crate::Severity::Error => errors += 1,
            crate::Severity::Warning => warnings += 1,
            crate::Severity::Info => infos += 1,
        }
    }

    if errors + warnings + infos == 0 {
        return "no diagnostics".to_owned();
    }
    let mut parts = Vec::new();
    if errors > 0 {
        parts.push(count_noun(errors, "error"));
    }
    if warnings > 0 {
        parts.push(count_noun(warnings, "warning"));
    }
    if infos > 0 {
        parts.push(count_noun(infos, "info"));
    }
    parts.join(", ")
}

fn count_noun(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

fn render_diagnostic(diagnostic: &Diagnostic) -> String {
    let severity_class = match diagnostic.severity {
        crate::Severity::Info => "sev-info",
        crate::Severity::Warning => "sev-warning",
        crate::Severity::Error => "sev-error",
    };

    let mut html = String::new();
    html.push_str("<article class=\"diagnostic\">");
    html.push_str(&format!(
        "<div class=\"meta\"><span class=\"sev {}\">{}</span> <code>{}</code>{}</div>",
        severity_class,
        diagnostic.severity_label(),
        escape_html(diagnostic.rule.as_str()),
        diagnostic
            .line
            .map(|line| format!(" line {line}"))
            .unwrap_or_default()
    ));
    html.push_str(&format!("<p>{}</p>", escape_html(&diagnostic.message)));
    html.push_str(&format!(
        "<p class=\"meta\">{}</p>",
        escape_html(analysis::describe_rule(&diagnostic.rule))
    ));
    if let Some(help) = &diagnostic.help {
        html.push_str(&format!("<p class=\"meta\">{}</p>", escape_html(help)));
    }
    html.push_str("</article>");
    html
}

fn render_diff_change(change: &DiagnosticChange) -> String {
    let diagnostic = &change.diagnostic;
    let severity_class = match diagnostic.severity {
        crate::Severity::Info => "sev-info",
        crate::Severity::Warning => "sev-warning",
        crate::Severity::Error => "sev-error",
    };

    let mut html = String::new();
    html.push_str("<article class=\"diagnostic\">");
    html.push_str(&format!(
        "<div class=\"meta\"><span class=\"change\">{}</span><span class=\"sev {}\">{}</span> <code>{}</code>{}{}</div>",
        change_kind_label(change.kind),
        severity_class,
        diagnostic.severity_label(),
        escape_html(diagnostic.rule.as_str()),
        diagnostic
            .path
            .as_ref()
            .map(|path| format!(" <code>{}</code>", escape_html(&path.to_string_lossy())))
            .unwrap_or_default(),
        diagnostic
            .line
            .map(|line| format!(" line {line}"))
            .unwrap_or_default()
    ));
    html.push_str(&format!("<p>{}</p>", escape_html(&diagnostic.message)));
    html.push_str(&format!(
        "<p class=\"meta\">{}</p>",
        escape_html(analysis::describe_rule(&diagnostic.rule))
    ));
    if let Some(help) = &diagnostic.help {
        html.push_str(&format!("<p class=\"meta\">{}</p>", escape_html(help)));
    }
    html.push_str("</article>");
    html
}

fn change_kind_label(kind: DiagnosticChangeKind) -> &'static str {
    match kind {
        DiagnosticChangeKind::New => "new",
        DiagnosticChangeKind::Worsened => "worsened",
        DiagnosticChangeKind::Unchanged => "unchanged",
        DiagnosticChangeKind::Improved => "improved",
    }
}

/// Diagnostics grouped by app name, then by file path.
type GroupedDiagnostics<'a> = Vec<(String, Vec<(String, Vec<&'a Diagnostic>)>)>;

fn group_diagnostics(report: &CheckReport) -> GroupedDiagnostics<'_> {
    let app_relative_roots = report
        .workspace
        .apps
        .iter()
        .map(|app| {
            (
                app.name.clone(),
                relative_root(&report.workspace.root, &app.root),
            )
        })
        .collect::<Vec<_>>();

    let mut grouped = BTreeMap::<String, BTreeMap<String, Vec<&Diagnostic>>>::new();

    for diagnostic in &report.diagnostics {
        let Some(path) = &diagnostic.path else {
            continue;
        };

        let Some(app_name) = owning_app_name(path, &app_relative_roots) else {
            continue;
        };

        grouped
            .entry(app_name.to_owned())
            .or_default()
            .entry(path.to_string_lossy().replace('\\', "/"))
            .or_default()
            .push(diagnostic);
    }

    grouped
        .into_iter()
        .map(|(app_name, files)| (app_name, files.into_iter().collect()))
        .collect()
}

fn owning_app_name<'a>(
    path: &Path,
    app_relative_roots: &'a [(String, PathBuf)],
) -> Option<&'a str> {
    app_relative_roots
        .iter()
        .filter(|(_, relative_root)| path_matches_app(path, relative_root))
        .max_by_key(|(_, relative_root)| {
            if *relative_root == Path::new(".") {
                0
            } else {
                relative_root.components().count()
            }
        })
        .map(|(name, _)| name.as_str())
}

fn path_matches_app(path: &Path, relative_root: &Path) -> bool {
    relative_root == Path::new(".") || path.starts_with(relative_root)
}

fn relative_root(workspace_root: &Path, app_root: &Path) -> PathBuf {
    match app_root.strip_prefix(workspace_root) {
        Ok(path) if !path.as_os_str().is_empty() => path.to_path_buf(),
        Ok(_) | Err(_) => PathBuf::from("."),
    }
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

trait SeverityLabel {
    fn severity_label(&self) -> &'static str;
}

impl SeverityLabel for Diagnostic {
    fn severity_label(&self) -> &'static str {
        match self.severity {
            crate::Severity::Info => "info",
            crate::Severity::Warning => "warning",
            crate::Severity::Error => "error",
        }
    }
}
