use crate::{
    analysis::{contains_identifier_token, RuleContext},
    astro::{view::PageView, Facts},
    Diagnostic, Severity,
};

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
                        if unused.contains(binding.name.as_str()) {
                            report(&binding.name, file.line(import.span.start), import.span);
                        }
                    }
                }
            }
            PageView::Markdown(page) => {
                for (import, _) in context
                    .facts
                    .analysis
                    .local_mdx_imports(entry.id, &page.imports)
                {
                    let unused = crate::profile::cached(&page.unused_imports, counter, || {
                        page.imports
                            .iter()
                            .flat_map(|i| &i.local_names)
                            .filter(|name| !identifier_is_used(page, entry.source, name))
                            .cloned()
                            .collect()
                    });
                    for name in &import.local_names {
                        if unused.contains(name) {
                            report(name, import.line, import.span);
                        }
                    }
                }
            }
        }
    }
}

fn identifier_is_used(page: &Facts, source: &str, identifier: &str) -> bool {
    // Import spans are source-absolute and ordered. Skip only those ranges:
    // a side-effect import can end without a semicolon or a "from" clause.
    // Try the body after the last import first. Most component uses
    // are there, so a hit avoids a separate search per preceding gap.
    let mut end = source.len();
    for import in page.imports.iter().rev() {
        if contains_identifier_token(&source[import.span.end..end], identifier) {
            return true;
        }
        end = import.span.start;
    }
    contains_identifier_token(&source[..end], identifier)
}
