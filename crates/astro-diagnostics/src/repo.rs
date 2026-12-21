//! Repository discovery and workspace loading.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

use crate::Error;

pub(crate) const ASTRO_CONFIG_NAMES: &[&str] = &[
    "astro.config.ts",
    "astro.config.js",
    "astro.config.mjs",
    "astro.config.cjs",
    "astro.config.mts",
    "astro.config.cts",
];

const IGNORED_DIR_NAMES: &[&str] = &[".astro", ".git", "dist", "node_modules", "target"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub root: PathBuf,
    pub apps: Vec<App>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub root: PathBuf,
    pub relative_root: PathBuf,
    pub files: Vec<WorkspaceFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFile {
    pub absolute_path: PathBuf,
    pub relative_path: PathBuf,
    pub kind: WorkspaceFileKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceFileKind {
    Astro,
    Markdown,
    Mdx,
    PublicAsset,
    /// JSX/TSX framework component under `src/`. Indexed so island rules can
    /// resolve and analyze it from the fact store instead of re-reading disk;
    /// not analyzed as a page itself.
    Component,
}

pub fn load_workspace(root: &Path) -> Result<Workspace, Error> {
    let workspace_root = canonicalize_dir(root)?;
    let app_roots = discover_app_roots(&workspace_root)?;

    if app_roots.is_empty() {
        return Err(Error::Repo(format!(
            "No Astro app roots found under {} (looked for {} in every directory except {})",
            workspace_root.display(),
            ASTRO_CONFIG_NAMES.join(", "),
            IGNORED_DIR_NAMES.join(", "),
        )));
    }

    let app_root_set = app_roots.iter().cloned().collect::<BTreeSet<_>>();
    let mut apps = Vec::with_capacity(app_roots.len());

    for app_root in app_roots {
        apps.push(collect_app(&workspace_root, &app_root, &app_root_set)?);
    }

    Ok(Workspace {
        root: workspace_root,
        apps,
    })
}

impl Workspace {
    pub fn file_count(&self) -> usize {
        self.apps.iter().map(App::file_count).sum()
    }
}

impl App {
    pub fn file_count(&self) -> usize {
        self.files.len()
    }
}

fn canonicalize_dir(path: &Path) -> Result<PathBuf, Error> {
    let canonical = fs::canonicalize(path).map_err(|error| Error::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;

    let metadata = fs::metadata(&canonical).map_err(|error| Error::Io {
        path: canonical.clone(),
        message: error.to_string(),
    })?;

    if !metadata.is_dir() {
        return Err(Error::Repo(format!(
            "Workspace root is not a directory: {}",
            canonical.display()
        )));
    }

    Ok(canonical)
}

fn discover_app_roots(root: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut app_roots = Vec::new();
    visit_directories(root, &mut |dir| {
        if is_astro_app_root(dir)? {
            app_roots.push(dir.to_path_buf());
        }
        Ok(())
    })?;

    app_roots.sort();
    Ok(app_roots)
}

fn visit_directories(
    dir: &Path,
    visitor: &mut impl FnMut(&Path) -> Result<(), Error>,
) -> Result<(), Error> {
    visitor(dir)?;

    for entry in read_dir_sorted(dir)? {
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| Error::Io {
            path: path.clone(),
            message: error.to_string(),
        })?;

        // Symlinks are deliberately not followed (`file_type` is the link
        // itself): following them risks cycles and escaping the workspace
        // root, whose canonical prefix every collected path must share.
        if file_type.is_dir() && !is_ignored_dir(&path) {
            visit_directories(&path, visitor)?;
        }
    }

    Ok(())
}

fn is_astro_app_root(dir: &Path) -> Result<bool, Error> {
    for entry in read_dir_sorted(dir)? {
        let file_type = entry.file_type().map_err(|error| Error::Io {
            path: entry.path(),
            message: error.to_string(),
        })?;

        if file_type.is_file() {
            let file_name = entry.file_name();
            if ASTRO_CONFIG_NAMES
                .iter()
                .any(|candidate| file_name == OsStr::new(candidate))
            {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

fn collect_app(
    workspace_root: &Path,
    app_root: &Path,
    app_root_set: &BTreeSet<PathBuf>,
) -> Result<App, Error> {
    let mut files = Vec::new();
    collect_candidate_files(workspace_root, app_root, app_root, app_root_set, &mut files)?;
    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));

    Ok(App {
        root: app_root.to_path_buf(),
        relative_root: relative_path(workspace_root, app_root)?,
        files,
    })
}

fn collect_candidate_files(
    workspace_root: &Path,
    app_root: &Path,
    current_dir: &Path,
    app_root_set: &BTreeSet<PathBuf>,
    files: &mut Vec<WorkspaceFile>,
) -> Result<(), Error> {
    for entry in read_dir_sorted(current_dir)? {
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| Error::Io {
            path: path.clone(),
            message: error.to_string(),
        })?;

        // Symlinks are deliberately skipped, mirroring `visit_directories`.
        if file_type.is_symlink() {
            continue;
        }

        if file_type.is_dir() {
            if is_ignored_dir(&path) || is_nested_app_root(&path, app_root, app_root_set) {
                continue;
            }

            collect_candidate_files(workspace_root, app_root, &path, app_root_set, files)?;
            continue;
        }

        if !file_type.is_file() {
            continue;
        }

        if let Some(kind) = WorkspaceFileKind::from_app_path(app_root, &path) {
            files.push(WorkspaceFile {
                absolute_path: path.clone(),
                relative_path: relative_path(workspace_root, &path)?,
                kind,
            });
        }
    }

    Ok(())
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<fs::DirEntry>, Error> {
    let mut entries = fs::read_dir(dir)
        .map_err(|error| Error::Io {
            path: dir.to_path_buf(),
            message: error.to_string(),
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Error::Io {
            path: dir.to_path_buf(),
            message: error.to_string(),
        })?;

    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

fn relative_path(root: &Path, path: &Path) -> Result<PathBuf, Error> {
    let relative = path.strip_prefix(root).map_err(|_| {
        Error::Repo(format!(
            "path {} is not under the workspace root {}",
            path.display(),
            root.display()
        ))
    })?;

    if relative.as_os_str().is_empty() {
        Ok(PathBuf::from("."))
    } else {
        Ok(relative.to_path_buf())
    }
}

fn is_ignored_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| IGNORED_DIR_NAMES.contains(&name))
}

fn is_nested_app_root(
    candidate_dir: &Path,
    app_root: &Path,
    app_root_set: &BTreeSet<PathBuf>,
) -> bool {
    candidate_dir != app_root
        && candidate_dir.starts_with(app_root)
        && app_root_set.contains(candidate_dir)
}

impl WorkspaceFileKind {
    fn from_app_path(app_root: &Path, path: &Path) -> Option<Self> {
        if path.starts_with(app_root.join("public")) {
            return Some(Self::PublicAsset);
        }

        // Only markup under `src/` is Astro source. Restricting here keeps
        // repo-meta markdown (README, CONTRIBUTING, `.github/`, `config/`, …)
        // out of analysis so it isn't misreported as broken Astro content.
        if !path.starts_with(app_root.join("src")) {
            return None;
        }

        match path.extension().and_then(OsStr::to_str) {
            Some("astro") => Some(Self::Astro),
            Some("md") => Some(Self::Markdown),
            Some("mdx") => Some(Self::Mdx),
            Some("jsx" | "tsx" | "ts" | "js" | "mjs") => Some(Self::Component),
            _ => None,
        }
    }
}
