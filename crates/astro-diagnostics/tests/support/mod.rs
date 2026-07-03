use std::path::{Path, PathBuf};

use astro_diagnostics::{
    CheckOptions, CheckReport, CheckRequest, DiffReport, DiffRequest, GlobPattern, RuleFilter,
    RuleId, Severity,
};
use serde_json::Value;

pub(crate) fn fixture_root(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

pub(crate) fn fixture(name: &str) -> Fixture {
    Fixture {
        root: fixture_root(name),
        options: default_options(),
    }
}

pub(crate) fn diff_fixture(base: &str, head: &str) -> DiffFixture {
    DiffFixture {
        base: fixture_root(base),
        head: fixture_root(head),
        options: default_options(),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Fixture {
    root: PathBuf,
    options: CheckOptions,
}

impl Fixture {
    pub(crate) fn all_rules(mut self) -> Self {
        self.options.rules = RuleFilter::All;
        self
    }

    pub(crate) fn only_rule(mut self, rule_id: &str) -> Self {
        self.options.rules = RuleFilter::Only(vec![RuleId::new(rule_id)]);
        self
    }

    pub(crate) fn include(mut self, pattern: &str) -> Self {
        self.options.include.push(GlobPattern::new(pattern));
        self
    }

    pub(crate) fn exclude(mut self, pattern: &str) -> Self {
        self.options.exclude.push(GlobPattern::new(pattern));
        self
    }

    pub(crate) fn check(self) -> CheckReport {
        astro_diagnostics::check(&CheckRequest {
            root: self.root,
            options: self.options,
        })
        .expect("fixture check should succeed")
    }

    pub(crate) fn check_err(self) -> astro_diagnostics::Error {
        astro_diagnostics::check(&CheckRequest {
            root: self.root,
            options: self.options,
        })
        .expect_err("fixture check should fail")
    }

    pub(crate) fn check_json(self) -> Value {
        parse_json(&astro_diagnostics::render_json(&self.check()))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DiffFixture {
    base: PathBuf,
    head: PathBuf,
    options: CheckOptions,
}

impl DiffFixture {
    pub(crate) fn all_rules(mut self) -> Self {
        self.options.rules = RuleFilter::All;
        self
    }

    pub(crate) fn diff(self) -> DiffReport {
        astro_diagnostics::diff(&DiffRequest {
            base: self.base,
            head: self.head,
            options: self.options,
        })
        .expect("fixture diff should succeed")
    }

    pub(crate) fn diff_json(self) -> Value {
        parse_json(&astro_diagnostics::render_diff_json(&self.diff()))
    }
}

pub(crate) fn default_options() -> CheckOptions {
    CheckOptions {
        rules: RuleFilter::All,
        include: Vec::new(),
        exclude: Vec::new(),
        fail_on: Severity::Error,
        thresholds: astro_diagnostics::Thresholds::default(),
        overrides: Vec::new(),
    }
}

fn parse_json(json: &str) -> Value {
    serde_json::from_str(json).expect("report JSON must parse")
}
