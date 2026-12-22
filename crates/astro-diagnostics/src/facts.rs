//! Owned source facts. All spans are half-open UTF-8 byte ranges in the original
//! file. A declaration's identifier span is its file-local identity.
mod evaluate;
pub(crate) mod extract;
mod graph;
mod interaction;
pub(crate) mod presence;
mod session;

pub use graph::{analyze_workspace, WorkspaceAnalysis};
pub(crate) use graph::{FileId, FileIndex};
pub use presence::{Presence, UnknownReason};
pub use session::{WorkspaceSession, WorkspaceUpdate};

use crate::{Error, Span};
use std::{
    collections::BTreeMap,
    num::NonZeroU32,
    path::{Path, PathBuf},
};

/// Keep small batches and sparse edits on the calling thread.
pub(crate) fn parallel_batch(count: usize) -> bool {
    count >= 128 && rayon::current_num_threads() > 1
}

/// Parse in memory. Imports are recorded but no filesystem lookup is attempted.
pub fn analyze_file(path: &Path, source: &str) -> Result<FileFacts, Error> {
    extract::file(path, source, &mut crate::profile::FileClock::default()).map(evaluate::standalone)
}

#[derive(Debug, Clone, PartialEq)]
pub enum StaticValue {
    String(String),
    Number(f64),
    Boolean(bool),
    Null,
    Object(BTreeMap<String, Self>),
    /// Every listed key is present. Other keys may come from a dynamic
    /// spread or computed key. A later spread can obscure a listed value.
    PartialObject {
        properties: BTreeMap<String, Self>,
        unknown: UnknownReason,
    },
    Unknown(UnknownReason),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Location {
    pub path: PathBuf,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub definition: Location,
    /// Import and re-export sites in traversal order.
    pub via: Vec<Location>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseIssue {
    pub span: Span,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileFacts {
    pub path: PathBuf,
    pub module: ModuleFacts,
    pub astro: Option<AstroFacts>,
    pub component: ComponentFacts,
    pub elements: Vec<ElementFact>,
    pub issues: Vec<ParseIssue>,
    pub(crate) lines: Vec<usize>,
    pub(crate) len: usize,
    pub(crate) recipes: BTreeMap<Span, evaluate::Expr>,
    pub(crate) values: BTreeMap<Span, StaticValue>,
}

impl FileFacts {
    /// One-based line number, including the empty line after a final newline.
    pub fn line(&self, offset: usize) -> Option<NonZeroU32> {
        if offset > self.len {
            return None;
        }
        NonZeroU32::new(self.lines.partition_point(|&start| start <= offset) as u32)
    }
    /// Query by declaration identifier, attribute, expression container or heading span.
    pub fn value(&self, span: Span) -> Option<&StaticValue> {
        self.values.get(&span)
    }
    /// False when a workspace file could not be read as UTF-8.
    pub fn is_readable(&self) -> bool {
        !self.lines.is_empty()
    }

    /// Browser script errors do not affect the server module.
    pub(crate) fn server_complete(&self) -> bool {
        self.issues.iter().all(|issue| {
            self.astro.as_ref().is_some_and(|a| {
                a.scripts
                    .iter()
                    .any(|s| s.content.start <= issue.span.start && issue.span.end <= s.content.end)
            })
        })
    }
    pub fn element(&self, id: usize) -> Option<&ElementFact> {
        self.elements.get(id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleFacts {
    pub imports: Vec<Import>,
    pub exports: Vec<Export>,
    pub declarations: Vec<Declaration>,
    pub references: Vec<Reference>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub source: String,
    pub span: Span,
    pub bindings: Vec<ImportBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportBinding {
    pub name: String,
    pub exported: String,
    pub span: Span,
    pub type_only: bool,
    pub escapes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub local: String,
    pub source: Option<String>,
    pub span: Span,
    pub type_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    pub name: String,
    pub span: Span,
    pub root: bool,
    pub initializer: Option<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub name: String,
    pub span: Span,
    pub binding: Option<Span>,
    pub type_only: bool,
    pub(crate) escapes_object: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AstroFacts {
    pub frontmatter: Option<Span>,
    pub expressions: Vec<Span>,
    pub fragments: Vec<Span>,
    pub comments: Vec<Span>,
    pub suppressions: Vec<Span>,
    pub slots: Vec<Slot>,
    pub scripts: Vec<Block>,
    pub styles: Vec<Block>,
    pub headings: Vec<Heading>,
    /// Element IDs in source order.
    pub images: Vec<usize>,
    pub links: Vec<usize>,
    pub ids: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub element: usize,
    pub content: Span,
    /// Only parsed browser scripts have an isolated JS scope.
    pub isolated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub element: usize,
    pub level: u8,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slot {
    Declaration {
        element: usize,
        fallback: Span,
    },
    Assignment {
        element: usize,
        owner: Option<usize>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComponentFacts {
    pub props: Vec<Prop>,
    pub incomplete_props: bool,
    pub interactions: Vec<Interaction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prop {
    pub name: String,
    pub span: Span,
    pub optional: bool,
    pub binding: Option<Span>,
    pub default: Option<Span>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionKind {
    Event,
    Hook,
    Browser,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interaction {
    pub kind: InteractionKind,
    pub span: Span,
    pub declaration: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ElementFact {
    pub id: usize,
    pub parent: Option<usize>,
    pub name: String,
    pub name_span: Span,
    pub span: Span,
    pub opening: Span,
    pub content: Span,
    pub binding: Option<Span>,
    pub attributes: Vec<AttributeFact>,
    /// Includes enclosing conditional, callback and loop expressions.
    pub expressions: Vec<Span>,
    pub(crate) effective: BTreeMap<String, StaticValue>,
    pub(crate) origins: BTreeMap<String, Span>,
    pub(crate) uncertainty: Option<UnknownReason>,
}

impl ElementFact {
    /// Syntactic presence and the evaluated value are independent.
    pub fn presence(&self, name: &str) -> Presence {
        if self.effective.contains_key(name) {
            Presence::Present
        } else {
            self.uncertainty.map_or(Presence::Absent, Presence::Unknown)
        }
    }
    pub fn value(&self, name: &str) -> Option<&StaticValue> {
        self.effective.get(name)
    }
    /// Attribute or spread supplying the key, if its source is known.
    pub fn origin(&self, name: &str) -> Option<Span> {
        self.origins.get(name).copied()
    }
    pub fn properties(&self) -> &BTreeMap<String, StaticValue> {
        &self.effective
    }
    pub fn directives(&self) -> impl Iterator<Item = &AttributeFact> {
        self.attributes
            .iter()
            .filter(|a| a.kind == AttributeKind::Directive)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeKind {
    Named,
    Directive,
    Shorthand,
    Spread,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeFact {
    pub kind: AttributeKind,
    pub name: Option<String>,
    pub span: Span,
    pub value_span: Option<Span>,
}
