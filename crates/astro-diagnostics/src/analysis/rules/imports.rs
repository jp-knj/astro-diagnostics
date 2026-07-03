use crate::{
    analysis::{AnalysisContext, Rule, RuleKind},
    fingerprint, Diagnostic, Severity,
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
            let usage = source_without_import_statements(entry.source);
            for import in &entry.facts.imports {
                if !context.is_local_import(&import.source) {
                    continue;
                }

                for local_name in &import.local_names {
                    if identifier_is_used(&usage, local_name) {
                        continue;
                    }

                    diagnostics.push(Diagnostic {
                        rule: self.id().into(),
                        severity: Severity::Warning,
                        path: Some(entry.file.relative_path.clone()),
                        line: import.line,
                        message: format!("Local import `{local_name}` is never used."),
                        help: Some("Remove the unused import or use it in the template.".into()),
                        fingerprint: fingerprint::compute(
                            self.id(),
                            &entry.file.relative_path,
                            entry.source,
                            import.span,
                        ),
                    });
                }
            }
        }

        diagnostics
    }
}

fn source_without_import_statements(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut inside_import = false;

    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if inside_import || trimmed.starts_with("import ") {
            inside_import = !import_statement_text_complete(trimmed);
            output.extend(
                line.chars()
                    .map(|ch| if ch == '\n' || ch == '\r' { ch } else { ' ' }),
            );
        } else {
            output.push_str(line);
        }
    }

    output
}

fn import_statement_text_complete(line: &str) -> bool {
    line.contains(';') || line.contains(" from ") && line.matches(['"', '\'']).count() >= 2
}

fn identifier_is_used(source: &str, identifier: &str) -> bool {
    if identifier.is_empty() {
        return false;
    }

    source.match_indices(identifier).any(|(start, _)| {
        let end = start + identifier.len();
        let before = source[..start].chars().next_back();
        let after = source[end..].chars().next();
        !before.is_some_and(is_identifier_char) && !after.is_some_and(is_identifier_char)
    })
}

fn is_identifier_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
}
