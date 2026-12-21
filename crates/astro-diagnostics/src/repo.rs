//! Repository discovery and workspace loading.

use std::{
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
    let mut apps = Vec::new();
    collect_directory(&workspace_root, &workspace_root, None, &mut apps)?;

    if apps.is_empty() {
        return Err(Error::Repo(format!(
            "No Astro app roots found under {} (looked for {} in every directory except {})",
            workspace_root.display(),
            ASTRO_CONFIG_NAMES.join(", "),
            IGNORED_DIR_NAMES.join(", "),
        )));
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

/// Read each directory once. Identify the owner before descending, so a
/// nested app takes over its entire subtree regardless of directory order.
fn collect_directory(
    workspace_root: &Path,
    dir: &Path,
    inherited: Option<usize>,
    apps: &mut Vec<App>,
) -> Result<(), Error> {
    let io_error = |error: std::io::Error| Error::Io {
        path: dir.to_path_buf(),
        message: error.to_string(),
    };
    let mut entries = Vec::new();
    let mut has_config = false;
    for entry in fs::read_dir(dir).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let kind = entry.file_type().map_err(|error| Error::Io {
            path: entry.path(),
            message: error.to_string(),
        })?;
        let name = entry.file_name();
        // DirEntry::file_type does not follow symlinks. Skip them even if
        // the target would be a config file or a nested app root.
        if kind.is_dir() {
            if name
                .to_str()
                .is_some_and(|s| IGNORED_DIR_NAMES.contains(&s))
            {
                continue;
            }
        } else if kind.is_file() {
            has_config |= name
                .to_str()
                .is_some_and(|s| ASTRO_CONFIG_NAMES.contains(&s));
        } else {
            continue;
        }
        entries.push((name, kind));
    }

    let owner = if has_config {
        let id = apps.len();
        apps.push(App {
            root: dir.to_path_buf(),
            relative_root: relative_path(workspace_root, dir)?,
            files: Vec::new(),
        });
        Some(id)
    } else {
        inherited
    };

    // Depth-first traversal of sorted names yields component-wise Path order
    // for both apps and files, including paths split across subdirectories.
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (name, kind) in entries {
        let path = dir.join(name);
        if kind.is_dir() {
            collect_directory(workspace_root, &path, owner, apps)?;
        } else if let Some(id) = owner {
            let app = &mut apps[id];
            if let Some(kind) = WorkspaceFileKind::from_app_path(&app.root, &path) {
                app.files.push(WorkspaceFile {
                    relative_path: relative_path(workspace_root, &path)?,
                    absolute_path: path,
                    kind,
                });
            }
        }
    }
    Ok(())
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
