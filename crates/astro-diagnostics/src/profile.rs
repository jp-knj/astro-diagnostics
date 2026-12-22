//! Opt-in wall-clock profiles for workspace checks and incremental operations.
//! A profile belongs to one call. Parallel file and rule durations may overlap.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        OnceLock,
    },
    time::Instant,
};

use serde::Serialize;

use crate::{
    pipeline, repo::WorkspaceFile, CheckReport, CheckRequest, DiffReport, DiffRequest, Error,
};

/// A normal result paired with the timings of the same invocation.
#[derive(Debug)]
pub struct Profiled<T> {
    pub value: T,
    pub profile: Profile,
}

/// Versioned separately from diagnostic reports. Durations are nanoseconds.
#[derive(Debug, Serialize)]
pub struct Profile {
    pub schema_version: u32,
    pub threads: usize,
    pub root: Phase,
}

/// A timed region, inclusive of its children. Only parallel batches have
/// `work_ns`, the sum of individual item durations (including any waits).
#[derive(Debug, Default, Serialize)]
pub struct Phase {
    pub name: &'static str,
    pub wall_ns: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_ns: Option<u64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub counts: BTreeMap<&'static str, usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Self>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileTiming>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<RuleTiming>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub caches: BTreeMap<&'static str, CacheTiming>,
}

/// One source read. The named steps partition `wall_ns`, excluding time
/// waiting in the parse queue between stages. Extraction includes
/// remaining work such as lowering, walks and constructing owned facts.
#[derive(Debug, Default, Serialize)]
pub struct FileTiming {
    pub path: String,
    pub kind: &'static str,
    pub bytes: usize,
    pub status: &'static str,
    pub wall_ns: u64,
    pub read_ns: u64,
    pub compare_ns: u64,
    pub validate_ns: u64,
    pub parse_ns: u64,
    pub semantic_ns: u64,
    pub mask_ns: u64,
    pub template_ns: u64,
    pub extract_ns: u64,
}

/// One invocation in selection order, including repeated rule IDs.
#[derive(Debug, Serialize)]
pub struct RuleTiming {
    pub id: &'static str,
    pub wall_ns: u64,
    /// Source pages offered to the rule. Externally sourced rules have no page scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scoped_pages: Option<usize>,
    /// True when the rule did not run and its previous findings were reused.
    pub reused: bool,
    /// Findings before report suppression, including retained findings.
    pub findings: usize,
}

/// Reuses include readers waiting for another worker's initialization.
#[derive(Debug, Serialize)]
pub struct CacheTiming {
    pub builds: u64,
    pub reuses: u64,
    pub build_ns: u64,
}

/// Run a fresh check with timings.
pub fn check(request: &CheckRequest) -> Result<Profiled<CheckReport>, Error> {
    record("check", |r| pipeline::check(request, r))
}

/// Compare checkouts with separate profiles for the base, refresh and head.
pub fn diff(request: &DiffRequest) -> Result<Profiled<DiffReport>, Error> {
    record("diff", |r| pipeline::diff(request, r))
}

pub(crate) fn record<T>(
    name: &'static str,
    run: impl FnOnce(&mut Recorder<'_>) -> Result<T, Error>,
) -> Result<Profiled<T>, Error> {
    let mut root = Phase {
        name,
        ..Phase::default()
    };
    let start = Instant::now();
    let value = run(&mut Recorder(Some(&mut root)))?;
    root.wall_ns = elapsed(start);
    Ok(Profiled {
        value,
        profile: Profile {
            schema_version: 1,
            threads: rayon::current_num_threads(),
            root,
        },
    })
}

pub(crate) fn elapsed(start: Instant) -> u64 {
    start.elapsed().as_nanos() as u64
}

/// Pass the current destination down the call tree, never through global or
/// thread-local state. Disabled calls borrow no storage and read no clocks.
#[derive(Default)]
pub(crate) struct Recorder<'a>(pub(crate) Option<&'a mut Phase>);

impl Recorder<'_> {
    fn timed<T>(name: &'static str, run: impl FnOnce(&mut Recorder<'_>) -> T) -> (T, Phase) {
        let mut child = Phase {
            name,
            ..Phase::default()
        };
        let start = Instant::now();
        let result = run(&mut Recorder(Some(&mut child)));
        child.wall_ns = elapsed(start);
        (result, child)
    }

    pub(crate) fn phase<T>(
        &mut self,
        name: &'static str,
        run: impl FnOnce(&mut Recorder<'_>) -> T,
    ) -> T {
        let Some(parent) = &mut self.0 else {
            return run(self);
        };
        let (result, child) = Self::timed(name, run);
        parent.children.push(child);
        result
    }

    /// Run two independent operations on the current pool. Each branch owns
    /// its profile, and the parent records both in a stable order.
    pub(crate) fn join<A: Send, B: Send>(
        &mut self,
        left_name: &'static str,
        left: impl FnOnce(&mut Recorder<'_>) -> A + Send,
        right_name: &'static str,
        right: impl FnOnce(&mut Recorder<'_>) -> B + Send,
    ) -> (A, B) {
        let Some(parent) = &mut self.0 else {
            return rayon::join(
                || left(&mut Recorder::default()),
                || right(&mut Recorder::default()),
            );
        };
        let ((a, first), (b, second)) = rayon::join(
            || Self::timed(left_name, left),
            || Self::timed(right_name, right),
        );
        parent.work_ns = Some(first.wall_ns + second.wall_ns);
        parent.children.extend([first, second]);
        (a, b)
    }

    pub(crate) fn count(&mut self, name: &'static str, value: usize) {
        if let Some(phase) = &mut self.0 {
            phase.counts.insert(name, value);
        }
    }

    // Each source owns its slot even when the previous facts are reused.
    pub(crate) fn files<T>(
        &mut self,
        len: usize,
        readers: usize,
        run: impl FnOnce(Option<&mut [FileTiming]>) -> T,
    ) -> T {
        self.phase("sources", |r| {
            let Some(phase) = &mut r.0 else {
                return run(None);
            };
            phase.files.resize_with(len, FileTiming::default);
            let result = run(Some(&mut phase.files));
            phase.files.sort_by(|a, b| a.path.cmp(&b.path));
            phase.work_ns = Some(phase.files.iter().map(|f| f.wall_ns).sum());
            phase.counts.insert("read", len);
            phase.counts.insert("readers", readers);
            for status in ["parsed", "reused", "unreadable"] {
                phase.counts.insert(
                    status,
                    phase.files.iter().filter(|f| f.status == status).count(),
                );
            }
            result
        })
    }
}

#[derive(Default)]
pub(crate) struct FileClock<'a>(pub(crate) Option<&'a mut FileTiming>);

impl FileClock<'_> {
    pub(crate) fn read(&mut self, file: &WorkspaceFile) -> std::io::Result<Vec<u8>> {
        use crate::repo::WorkspaceFileKind;
        let Some(t) = &mut self.0 else {
            return std::fs::read(&file.absolute_path);
        };
        t.path = file.relative_path.to_string_lossy().into_owned();
        t.kind = match file.kind {
            WorkspaceFileKind::Astro => "astro",
            WorkspaceFileKind::Component => "component",
            WorkspaceFileKind::Markdown => "markdown",
            WorkspaceFileKind::Mdx => "mdx",
            WorkspaceFileKind::PublicAsset => unreachable!("assets have no source facts"),
        };
        t.status = "parsed";
        let start = Instant::now();
        let input = std::fs::read(&file.absolute_path);
        t.read_ns = elapsed(start);
        t.bytes = input.as_ref().map_or(0, Vec::len);
        input
    }

    pub(crate) fn reused(&mut self) {
        if let Some(t) = &mut self.0 {
            t.status = "reused";
            t.wall_ns = t.read_ns + t.compare_ns;
        }
    }

    pub(crate) fn extract<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        if self.0.is_none() {
            return run(self);
        }
        let start = Instant::now();
        let result = run(self);
        let t = self.0.as_mut().expect("timed source");
        // A queued parse may start on another worker. Its wait belongs
        // to the enclosing sources phase, not to the extractor's work.
        t.wall_ns = t.read_ns + t.compare_ns + elapsed(start);
        t.extract_ns = t.wall_ns.saturating_sub(
            t.read_ns
                + t.compare_ns
                + t.validate_ns
                + t.parse_ns
                + t.semantic_ns
                + t.mask_ns
                + t.template_ns,
        );
        result
    }

    pub(crate) fn time<T>(
        &mut self,
        field: fn(&mut FileTiming) -> &mut u64,
        run: impl FnOnce() -> T,
    ) -> T {
        let Some(t) = &mut self.0 else { return run() };
        let start = Instant::now();
        let value = run();
        *field(t) += elapsed(start);
        value
    }
}

/// Shared only by rules in a single check. Count the winning initializer
/// inside `OnceLock`, since a miss on `get()` doesn't imply that we built it.
#[derive(Default)]
pub(crate) struct CacheCounter {
    lookups: AtomicU64,
    builds: AtomicU64,
    build_ns: AtomicU64,
}

impl CacheCounter {
    pub(crate) fn snapshot(&self) -> CacheTiming {
        let builds = self.builds.load(Relaxed);
        CacheTiming {
            builds,
            reuses: self.lookups.load(Relaxed) - builds,
            build_ns: self.build_ns.load(Relaxed),
        }
    }
}

pub(crate) fn cached<'a, T>(
    cell: &'a OnceLock<T>,
    counter: Option<&CacheCounter>,
    build: impl FnOnce() -> T,
) -> &'a T {
    let Some(counter) = counter else {
        return cell.get_or_init(build);
    };
    counter.lookups.fetch_add(1, Relaxed);
    cell.get_or_init(|| {
        let start = Instant::now();
        let value = build();
        counter.build_ns.fetch_add(elapsed(start), Relaxed);
        counter.builds.fetch_add(1, Relaxed);
        value
    })
}
