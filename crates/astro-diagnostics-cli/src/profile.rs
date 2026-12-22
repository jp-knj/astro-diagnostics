//! CLI-only timings wrap the library operation. Printing the profile itself
//! happens after the last timestamp and never uses diagnostic stdout.
use std::{
    cmp::Reverse,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use astro_diagnostics::{
    profile::{Phase, Profile, Profiled},
    Error,
};

use crate::cli::{AnalysisOptions, CommonOptions, JsonOutputTarget};

pub(crate) struct CommandTimer {
    start: Option<Instant>,
    phases: Vec<Phase>,
    library: Option<Profile>,
}

impl CommandTimer {
    pub(crate) fn for_reports(
        options: &CommonOptions,
        baselines: &[Option<&Path>],
    ) -> Result<Self, Error> {
        let json = match &options.json {
            Some(JsonOutputTarget::File(p)) => Some(p.as_path()),
            _ => None,
        };
        let outputs = [json, options.html.as_deref()]
            .into_iter()
            .chain(baselines.iter().copied())
            .flatten();
        Self::new(&options.analysis, outputs)
    }

    pub(crate) fn new<'a>(
        options: &AnalysisOptions,
        outputs: impl IntoIterator<Item = &'a Path>,
    ) -> Result<Self, Error> {
        if let Some(path) = &options.profile_json {
            if path == Path::new("-") || outputs.into_iter().any(|p| same_path(path, p)) {
                return Err(Error::Analysis(
                    "--profile-json requires a separate file from reports and baselines".into(),
                ));
            }
        }
        Ok(Self {
            start: (options.profile || options.profile_json.is_some()).then(Instant::now),
            phases: Vec::new(),
            library: None,
        })
    }

    pub(crate) fn phase<T>(&mut self, name: &'static str, run: impl FnOnce() -> T) -> T {
        if self.start.is_none() {
            return run();
        }
        let start = Instant::now();
        let value = run();
        self.phases.push(Phase {
            name,
            wall_ns: start.elapsed().as_nanos() as u64,
            ..Phase::default()
        });
        value
    }

    pub(crate) fn analyze<S, T>(
        &mut self,
        state: S,
        plain: impl FnOnce(S) -> Result<T, Error>,
        measured: impl FnOnce(S) -> Result<Profiled<T>, Error>,
    ) -> Result<T, Error> {
        if self.start.is_none() {
            return plain(state);
        }
        let Profiled { value, mut profile } = measured(state)?;
        self.phases.push(std::mem::take(&mut profile.root));
        self.library = Some(profile);
        Ok(value)
    }

    pub(crate) fn finish(self, options: &AnalysisOptions, name: &'static str) -> Result<(), Error> {
        let (Some(start), Some(mut profile)) = (self.start, self.library) else {
            return Ok(());
        };
        profile.root = Phase {
            name,
            wall_ns: start.elapsed().as_nanos() as u64,
            children: self.phases,
            ..Phase::default()
        };
        if options.profile {
            eprint!("{}", summary(&profile));
        }
        if let Some(path) = &options.profile_json {
            let bytes = serde_json::to_vec(&profile).map_err(|e| Error::Analysis(e.to_string()))?;
            fs::write(path, bytes).map_err(|error| Error::Io {
                path: path.clone(),
                message: error.to_string(),
            })?;
        }
        Ok(())
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    fn normalized(path: &Path) -> PathBuf {
        path.canonicalize()
            .or_else(|_| {
                let absolute = std::path::absolute(path)?;
                match (absolute.parent(), absolute.file_name()) {
                    (Some(parent), Some(name)) => parent.canonicalize().map(|p| p.join(name)),
                    _ => Ok(absolute),
                }
            })
            .unwrap_or_else(|_| path.to_owned())
    }
    #[cfg(unix)]
    if let (Ok(a), Ok(b)) = (a.metadata(), b.metadata()) {
        use std::os::unix::fs::MetadataExt;
        return a.dev() == b.dev() && a.ino() == b.ino();
    }
    normalized(a) == normalized(b)
}

fn ms(ns: u64) -> f64 {
    Duration::from_nanos(ns).as_secs_f64() * 1000.0
}

fn summary(profile: &Profile) -> String {
    let mut out = format!("Performance profile ({} threads)\n", profile.threads);
    render_phase(&mut out, &profile.root, 0);
    out.push_str("Work sums overlapping task times. Rule times include cache waits.\n");
    out
}

fn render_phase(out: &mut String, phase: &Phase, depth: usize) {
    let indent = "  ".repeat(depth);
    write!(
        out,
        "{indent}{:<23} {:>9.3} ms",
        phase.name,
        ms(phase.wall_ns)
    )
    .unwrap();
    if let Some(work) = phase.work_ns {
        write!(out, "  work {:.3} ms", ms(work)).unwrap();
    }
    for (name, count) in &phase.counts {
        write!(out, "  {name}={count}").unwrap();
    }
    out.push('\n');
    for child in &phase.children {
        render_phase(out, child, depth + 1);
    }
    for (name, cache) in &phase.caches {
        writeln!(
            out,
            "{indent}  {name} cache  built={}  reused={}  build {:.3} ms",
            cache.builds,
            cache.reuses,
            ms(cache.build_ns)
        )
        .unwrap();
    }
    if !phase.rules.is_empty() {
        writeln!(out, "{indent}  Slowest rules").unwrap();
        let mut rules: Vec<_> = phase.rules.iter().collect();
        rules.sort_by_key(|r| Reverse(r.wall_ns));
        for rule in rules.into_iter().take(5) {
            writeln!(
                out,
                "{indent}    {:>9.3} ms  {}  findings={}",
                ms(rule.wall_ns),
                rule.id,
                rule.findings
            )
            .unwrap();
        }
    }
    if !phase.files.is_empty() {
        writeln!(out, "{indent}  Source work (ms)").unwrap();
        let mut files: Vec<_> = phase.files.iter().collect();
        let sum = |field: fn(&astro_diagnostics::profile::FileTiming) -> u64| {
            ms(phase.files.iter().map(field).sum())
        };
        writeln!(
            out,
            "{indent}    read {:.3}  compare {:.3}  UTF-8 {:.3}  Oxc parse {:.3}  semantic {:.3}",
            sum(|f| f.read_ns),
            sum(|f| f.compare_ns),
            sum(|f| f.validate_ns),
            sum(|f| f.parse_ns),
            sum(|f| f.semantic_ns)
        )
        .unwrap();
        writeln!(
            out,
            "{indent}    mask {:.3}  template {:.3}  extract {:.3}",
            sum(|f| f.mask_ns),
            sum(|f| f.template_ns),
            sum(|f| f.extract_ns)
        )
        .unwrap();
        writeln!(out, "{indent}  Slowest files").unwrap();
        files.sort_unstable_by_key(|f| (Reverse(f.wall_ns), &f.path));
        for file in files.into_iter().take(5) {
            writeln!(
                out,
                "{indent}    {:>9.3} ms  {}  {}",
                ms(file.wall_ns),
                file.status,
                file.path
            )
            .unwrap();
        }
    }
}
