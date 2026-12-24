use crate::{analysis::RuleContext, astro::view::PageView, Diagnostic, Severity};

pub(crate) fn unused_local_import(
    context: &RuleContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for entry in context.analyzed_files() {
        let counter = context.caches.as_ref().map(|c| &c.imports);
        let local = |source: &str| {
            context
                .facts
                .analysis
                .is_local_import(&entry.file.relative_path, source)
        };
        let mut report = |local_name: &str, line, span| {
            diagnostics.push(entry.diagnostic(
                rule_id,
                Severity::Warning,
                line,
                span,
                format!("Local import `{local_name}` is never used."),
                "Use or remove this binding. Keep a side-effect import if the module must still run.",
            ));
        };
        match entry.facts {
            PageView::Astro(file, meta) => {
                if !file.server_complete() {
                    continue;
                }
                for import in &file.module.imports {
                    if !local(&import.source) {
                        continue;
                    }
                    let unused = crate::profile::cached(&meta.unused_imports, counter, || {
                        crate::astro::native::unused(file)
                    });
                    for binding in &import.bindings {
                        if unused.contains(&binding.span) {
                            report(&binding.name, file.line(import.span.start), import.span);
                        }
                    }
                }
            }
            PageView::Markdown(page) => {
                for import in page.imports.iter().filter(|i| local(&i.source)) {
                    let unused = crate::profile::cached(&page.unused_imports, counter, || {
                        page.unused_mdx_imports(entry.source)
                    });
                    for binding in &import.bindings {
                        if unused.contains(&binding.span) {
                            report(&binding.name, import.line, import.span);
                        }
                    }
                }
            }
        }
    }
}
