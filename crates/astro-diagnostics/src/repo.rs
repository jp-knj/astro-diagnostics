//! Repository discovery and workspace loading.

use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

use crate::Error;
use rayon::prelude::*;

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
    let apps = discover_apps(&workspace_root)?;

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

struct Directory {
    has_config: bool,
    children: Vec<PathBuf>,
    files: Vec<WorkspaceFile>,
}

/// Scan one level at a time. Each worker can use the parent app's root
/// without sharing a mutable file list or nesting Rayon calls on its stack.
fn discover_apps(root: &Path) -> Result<Vec<App>, Error> {
    let mut apps: Vec<App> = Vec::new();
    let mut pending = vec![(root.to_path_buf(), None::<usize>)];
    while !pending.is_empty() {
        let read = |(dir, owner): &(PathBuf, Option<usize>)| {
            read_directory(root, dir, owner.map(|i| apps[i].root.as_path()))
        };
        // Avoid a round trip through the pool for narrow directory levels.
        let batch: Vec<_> = if pending.len() < 4 {
            pending.iter().map(read).collect()
        } else {
            pending.par_iter().map(read).collect()
        };
        let mut next = Vec::new();
        for ((dir, inherited), result) in pending.into_iter().zip(batch) {
            let Directory {
                has_config,
                children,
                files,
            } = result?;
            let owner = if has_config {
                let id = apps.len();
                apps.push(App {
                    relative_root: relative_path(root, &dir)?,
                    root: dir,
                    files,
                });
                Some(id)
            } else {
                if let Some(id) = inherited {
                    apps[id].files.extend(files);
                }
                inherited
            };
            next.extend(children.into_iter().map(|path| (path, owner)));
        }
        pending = next;
    }
    // File numbers and public ordering follow component-wise path order.
    apps.sort_unstable_by(|a, b| a.root.cmp(&b.root));
    for app in &mut apps {
        app.files
            .par_sort_by_cached_key(|file| file_sort_key(&file.relative_path));
    }
    Ok(apps)
}

/// Discovery constructs relative paths from directory entry names. Each
/// separator must sort before every filename byte so e.g. a/b precedes
/// a.md. NUL cannot occur in a filename. Build this key once per file
/// instead of walking path components on every comparison.
fn file_sort_key(path: &Path) -> Vec<u8> {
    let mut key = path.as_os_str().as_encoded_bytes().to_vec();
    for byte in &mut key {
        if std::path::is_separator(char::from(*byte)) {
            *byte = 0;
        }
    }
    key
}

/// Identify a nested app before classifying any files in its directory.
fn read_directory(
    workspace_root: &Path,
    dir: &Path,
    inherited: Option<&Path>,
) -> Result<Directory, Error> {
    let io_error = |error: std::io::Error| Error::Io {
        path: dir.to_path_buf(),
        message: error.to_string(),
    };
    let mut children = Vec::new();
    let mut names = Vec::new();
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
            children.push(entry.path());
        } else if kind.is_file() {
            has_config |= name
                .to_str()
                .is_some_and(|s| ASTRO_CONFIG_NAMES.contains(&s));
            names.push(name);
        }
    }

    // Keep the next batch deterministic, including its first I/O error.
    children.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    let mut files = Vec::new();
    let owner = if has_config { Some(dir) } else { inherited };
    if let Some(owner) = owner {
        // All siblings share the same workspace prefix and app boundary.
        // Only index markup inside src/ and assets inside public/. A nested
        // config resets the boundary even when the parent was a source dir.
        let app_dir = strip_root(owner, dir)?;
        let top = app_dir.iter().next();
        let relative = strip_root(workspace_root, dir)?;
        for name in names {
            let kind = match top.unwrap_or(&name).to_str() {
                Some("public") => WorkspaceFileKind::PublicAsset,
                Some("src") => {
                    let Some(kind) = WorkspaceFileKind::from_source(Path::new(&name)) else {
                        continue;
                    };
                    kind
                }
                _ => continue,
            };
            files.push(WorkspaceFile {
                relative_path: relative.join(&name),
                absolute_path: dir.join(name),
                kind,
            });
        }
    }
    Ok(Directory {
        has_config,
        children,
        files,
    })
}

fn strip_root<'a>(root: &Path, path: &'a Path) -> Result<&'a Path, Error> {
    path.strip_prefix(root).map_err(|_| {
        Error::Repo(format!(
            "path {} is not under the workspace root {}",
            path.display(),
            root.display()
        ))
    })
}

fn relative_path(root: &Path, path: &Path) -> Result<PathBuf, Error> {
    let relative = strip_root(root, path)?;
    if relative.as_os_str().is_empty() {
        Ok(PathBuf::from("."))
    } else {
        Ok(relative.to_path_buf())
    }
}

impl WorkspaceFileKind {
    fn from_source(path: &Path) -> Option<Self> {
        match path.extension().and_then(OsStr::to_str) {
            Some("astro") => Some(Self::Astro),
            Some("md") => Some(Self::Markdown),
            Some("mdx") => Some(Self::Mdx),
            Some("jsx" | "tsx" | "ts" | "js" | "mjs") => Some(Self::Component),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_keys_match_component_order() {
        // Sibling names can sort on either side of the separator byte.
        let mut paths = Vec::new();
        for dir in ["api", "api!", "api-tools", "api.v2", "api2", "仕様"] {
            for name in ["index.md", "index", "index.astro", "β.mdx"] {
                paths.push(Path::new("src").join(dir).join(name));
            }
            paths.push(Path::new("src").join(format!("{dir}.mdx")));
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            paths.push(Path::new("src").join(OsStr::from_bytes(b"api\xff.md")));
            paths.push(Path::new("src").join(r"api\intro.md"));
        }
        let mut expected = paths.clone();
        expected.sort_unstable();
        paths.sort_by_cached_key(|path| file_sort_key(path));
        assert_eq!(paths, expected);
    }
}
