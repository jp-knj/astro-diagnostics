use crate::{
    analysis::{contains_identifier_token, AnalysisContext, AnalyzedFile, Rule, RuleKind},
    Diagnostic, Severity,
};

pub(crate) struct UnusedLocalImportRule;

pub(crate) static UNUSED_LOCAL_IMPORT_RULE: UnusedLocalImportRule = UnusedLocalImportRule;

impl Rule for UnusedLocalImportRule {
    fn kind(&self) -> RuleKind {
        RuleKind::UnusedLocalImport
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.analyzed_files() {
            for import in &entry.facts.imports {
                if !context.is_local_import(&import.source) {
                    continue;
                }

                for local_name in &import.local_names {
                    if identifier_is_used(&entry, local_name) {
                        continue;
                    }

                    diagnostics.push(entry.diagnostic(
                        self.id(),
                        Severity::Warning,
                        import.line,
                        import.span,
                        format!("Local import `{local_name}` is never used."),
                        "Remove the unused import or use it in the template.",
                    ));
                }
            }
        }

        diagnostics
    }
}

fn identifier_is_used(entry: &AnalyzedFile<'_>, identifier: &str) -> bool {
    if let Some(unused) = &entry.facts.unused_imports {
        return !unused.contains(identifier);
    }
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
