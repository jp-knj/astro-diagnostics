use crate::{
    analysis::{contains_identifier_token, AnalysisContext, AnalyzedFile},
    facts::{FileFacts, Presence},
    Diagnostic, Severity,
};

pub(crate) fn unused_local_import(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for entry in context
        .analyzed_files()
        .filter(|e| !e.facts.imports.is_empty())
    {
        let complete = context
            .facts
            .analysis
            .file(&entry.file.relative_path)
            .is_none_or(FileFacts::server_complete);
        for import in &entry.facts.imports {
            if !context
                .facts
                .analysis
                .is_local_import(&entry.file.relative_path, &import.source)
            {
                continue;
            }

            // Native pages already have semantic results. For MDX, scan the
            // source once per name, independent of the current alias config.
            let unused = crate::profile::cached(
                &entry.facts.unused_imports,
                context.caches.as_ref().map(|c| &c.imports),
                || {
                    entry
                        .facts
                        .imports
                        .iter()
                        .flat_map(|i| &i.local_names)
                        .filter(|name| !identifier_is_used(&entry, name))
                        .cloned()
                        .collect()
                },
            );
            for local_name in &import.local_names {
                if !Presence::known(!unused.contains(local_name)).report_missing(complete) {
                    continue;
                }

                diagnostics.push(entry.diagnostic(
                    rule_id,
                    Severity::Warning,
                    import.line,
                    import.span,
                    format!("Local import `{local_name}` is never used."),
                    "Remove the unused import or use it in the template.",
                ));
            }
        }
    }
}

fn identifier_is_used(entry: &AnalyzedFile<'_>, identifier: &str) -> bool {
    // Import spans are source-absolute and ordered. Skip only those ranges:
    // a side-effect import can end without a semicolon or a "from" clause.
    let mut start = 0;
    for import in &entry.facts.imports {
        if contains_identifier_token(&entry.source[start..import.span.start], identifier) {
            return true;
        }
        start = import.span.end;
    }
    contains_identifier_token(&entry.source[start..], identifier)
}
