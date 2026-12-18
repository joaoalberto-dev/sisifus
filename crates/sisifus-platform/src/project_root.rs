//! The directory a session works on, and the only code that turns a path written by a model
//! into a path on disk. See `docs/adr/0013-project-root.md`.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

/// A directory that confines paths. Holds its canonical form, which is valid UTF-8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRoot {
    canonical: String,
}

/// A path that was proved to be inside a [`ProjectRoot`] when it was resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectPath {
    canonical: PathBuf,
    relative: String,
}

/// Why a directory cannot be opened as a project root.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RootError {
    /// The directory does not exist.
    #[error("{0} does not exist")]
    NotFound(String),
    /// The path names a file, not a directory.
    #[error("{0} is not a directory")]
    NotADirectory(String),
    /// The canonical path is not valid UTF-8, so it could not be shown or recorded.
    #[error("{0} has a name that is not valid UTF-8")]
    NotUtf8(String),
    /// The system could not read the path.
    #[error("could not open {path}: {source}")]
    Io {
        /// The path, as it was given.
        path: String,
        /// What the system reported.
        source: io::Error,
    },
}

/// Why a path cannot be used. The message is written for the model, and never contains an
/// absolute path that the model did not write itself.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PathError {
    /// The path is absolute. If it is inside the root, `inside` is the relative path to use.
    #[error("{}", absolute_message(requested, inside.as_deref()))]
    Absolute {
        /// The path as the model wrote it.
        requested: String,
        /// The same path, relative to the root, when it is inside.
        inside: Option<String>,
    },
    /// The path leaves the root, through `..` or a link.
    #[error("{requested:?} is outside the project. Tools can only read inside it.")]
    Outside {
        /// The path as the model wrote it.
        requested: String,
    },
    /// The path has a NUL byte, a `:`, or a name that ends with a dot or a space.
    #[error("{requested:?} is not a valid path in a project")]
    Invalid {
        /// The path as the model wrote it.
        requested: String,
    },
    /// A name is one that Windows reserves for a device, such as `CON` or `nul.txt`.
    #[error(
        "{requested:?} is a reserved device name on Windows, so tools do not use it on any system"
    )]
    ReservedName {
        /// The path as the model wrote it.
        requested: String,
    },
    /// Nothing exists at the path.
    #[error("{requested:?} does not exist")]
    NotFound {
        /// The path as the model wrote it.
        requested: String,
    },
    /// A name on the way is not valid UTF-8.
    #[error("{requested:?} has a name that is not valid UTF-8")]
    NotUtf8 {
        /// The path, as far as it can be shown.
        requested: String,
    },
    /// The system could not read the path.
    #[error("could not read {requested:?}: {source}")]
    Io {
        /// The path as the model wrote it.
        requested: String,
        /// What the system reported.
        source: io::Error,
    },
}

fn absolute_message(requested: &str, inside: Option<&str>) -> String {
    match inside {
        Some(relative) => format!("use a path relative to the project root: {relative:?}"),
        None => format!("{requested:?} is outside the project. Tools can only read inside it."),
    }
}

/// Why a directory must not be a project root: tools would see far more than a project.
/// The message gives only the reason; the interface says how to choose another root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RefusedRoot {
    /// The root of a file system, such as `/` or `C:\`.
    #[error("the project root is the root of a file system, which would give tools every file")]
    FileSystemRoot,
    /// The home directory of the user.
    #[error("the project root is your home directory, which would give tools all your files")]
    Home,
    /// A directory that contains the configuration or data of Sisifus.
    #[error("the project root contains the settings, keys or session logs of Sisifus")]
    ContainsAppDirectory,
    /// A directory inside the configuration or data of Sisifus.
    #[error("the project root is inside the settings or session logs of Sisifus")]
    InsideAppDirectory,
}

impl ProjectRoot {
    /// Canonicalizes `directory`.
    ///
    /// # Errors
    ///
    /// Fails if it does not exist, is not a directory, or its canonical path is not valid
    /// UTF-8.
    pub fn new(directory: &Path) -> Result<Self, RootError> {
        let shown = || directory.display().to_string();
        let canonical = fs::canonicalize(directory).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => RootError::NotFound(shown()),
            _ => RootError::Io {
                path: shown(),
                source,
            },
        })?;
        let metadata = fs::metadata(&canonical).map_err(|source| RootError::Io {
            path: shown(),
            source,
        })?;
        if !metadata.is_dir() {
            return Err(RootError::NotADirectory(shown()));
        }
        let canonical = canonical
            .into_os_string()
            .into_string()
            .map_err(|_| RootError::NotUtf8(shown()))?;
        Ok(Self { canonical })
    }

    /// The canonical path. On Windows it starts with `\\?\`.
    pub fn as_str(&self) -> &str {
        &self.canonical
    }

    /// The canonical path.
    pub fn path(&self) -> &Path {
        Path::new(&self.canonical)
    }

    /// The last name of the canonical path, such as `sisifus`: the only part of the root
    /// that a model is told. See `docs/adr/0014-tell-the-model-the-project-name.md`.
    pub fn name(&self) -> &str {
        // A root that is the root of a file system has no name; `check_root` refuses it.
        self.path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    }

    /// Resolves a path that a model wrote, relative to the root, with `/` or `\`. `""` and
    /// `"."` name the root itself. The path may start with the [name](Self::name) of the
    /// root, such as `sisifus/README.md`, unless the root holds an entry with that name,
    /// which then wins.
    ///
    /// # Errors
    ///
    /// Fails unless the path names something that exists inside the root. The checks on
    /// the text are the same on every system, so that a test on one proves the others.
    pub fn resolve(&self, requested: &str) -> Result<ProjectPath, PathError> {
        let mut names = check_text(requested, || self.inside(requested))?;
        if names
            .first()
            .is_some_and(|first| self.stands_for_root(first))
        {
            names.remove(0);
        }
        let mut path = self.path().to_path_buf();
        path.extend(names);
        let canonical = fs::canonicalize(&path).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => PathError::NotFound {
                requested: requested.into(),
            },
            _ => PathError::Io {
                requested: requested.into(),
                source,
            },
        })?;
        self.confine(canonical, requested)
    }

    /// Checks a path found while walking the root, such as a directory entry. A link is
    /// followed, and refused if it leads outside.
    ///
    /// # Errors
    ///
    /// Fails if the path does not exist, leaves the root, or is not valid UTF-8.
    pub fn contains(&self, found: &Path) -> Result<ProjectPath, PathError> {
        // Only the part inside the root, or else the last name: a message for the model never
        // contains an absolute path that it did not write.
        let shown = match found.strip_prefix(self.path()) {
            Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
            Err(_) => found
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let canonical = fs::canonicalize(found).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => PathError::NotFound {
                requested: shown.clone(),
            },
            _ => PathError::Io {
                requested: shown.clone(),
                source,
            },
        })?;
        self.confine(canonical, &shown)
    }

    /// Whether the first name of a path stands for the root: it is exactly the name of the
    /// root, and the root holds nothing by that name, so that a path that worked before
    /// keeps its meaning. A model that was told the name tends to write it. See ADR 0014.
    fn stands_for_root(&self, first: &str) -> bool {
        // Only an entry that surely does not exist lets the name stand for the root; any
        // other answer keeps today's meaning of the path.
        first == self.name()
            && fs::symlink_metadata(self.path().join(first))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    }

    /// Accepts a canonical path only if it is inside the root.
    fn confine(&self, canonical: PathBuf, requested: &str) -> Result<ProjectPath, PathError> {
        let relative = relative_text(self.path(), &canonical, requested)?;
        Ok(ProjectPath {
            canonical,
            relative,
        })
    }

    /// The relative form of an absolute path that the model wrote, if it is inside.
    fn inside(&self, requested: &str) -> Option<String> {
        let path = Path::new(requested);
        // Never a network path: on Windows, only looking it up connects to the server and may
        // send it the credentials of the user.
        if !path.is_absolute() || is_network_path(requested) {
            return None;
        }
        let canonical = fs::canonicalize(path).ok()?;
        relative_text(self.path(), &canonical, requested).ok()
    }
}

impl ProjectPath {
    /// The canonical path to open.
    pub fn path(&self) -> &Path {
        &self.canonical
    }

    /// The path relative to the root, with `/` and the names as they are on disk. The only
    /// form ever shown to a model. Empty for the root itself.
    pub fn relative(&self) -> &str {
        &self.relative
    }
}

/// Checks the rules for a project root. Takes plain paths, so that tests never depend on the
/// real home directory. `app_dirs` are the directories of Sisifus; they need not exist.
///
/// # Errors
///
/// Returns the first rule the root breaks.
pub fn check_root(
    root: &ProjectRoot,
    home: Option<&Path>,
    app_dirs: &[&Path],
) -> Result<(), RefusedRoot> {
    let root = root.path();
    if root.parent().is_none() {
        return Err(RefusedRoot::FileSystemRoot);
    }
    if home.is_some_and(|home| canonical_or_given(home) == root) {
        return Err(RefusedRoot::Home);
    }
    for dir in app_dirs.iter().map(|dir| canonical_or_given(dir)) {
        if root.starts_with(&dir) {
            return Err(RefusedRoot::InsideAppDirectory);
        }
        if dir.starts_with(root) {
            return Err(RefusedRoot::ContainsAppDirectory);
        }
    }
    Ok(())
}

/// The canonical form of `path`, or, if it does not exist yet, the canonical form of its
/// nearest existing ancestor followed by the rest.
fn canonical_or_given(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(canonical) = fs::canonicalize(ancestor) {
            return match path.strip_prefix(ancestor) {
                Ok(rest) if !rest.as_os_str().is_empty() => canonical.join(rest),
                _ => canonical,
            };
        }
    }
    path.to_path_buf()
}

/// `canonical` relative to `root`, with `/`, or why it cannot be shown.
fn relative_text(root: &Path, canonical: &Path, requested: &str) -> Result<String, PathError> {
    let relative = canonical
        .strip_prefix(root)
        .map_err(|_| PathError::Outside {
            requested: requested.into(),
        })?;
    let mut text = Vec::new();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(PathError::Outside {
                requested: requested.into(),
            });
        };
        text.push(name.to_str().ok_or_else(|| PathError::NotUtf8 {
            requested: requested.into(),
        })?);
    }
    Ok(text.join("/"))
}

fn is_network_path(requested: &str) -> bool {
    let mut chars = requested.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    )
}

/// The names of a relative path, after the checks that do not need the disk.
fn check_text(
    requested: &str,
    inside: impl FnOnce() -> Option<String>,
) -> Result<Vec<&str>, PathError> {
    let invalid = || PathError::Invalid {
        requested: requested.into(),
    };
    if requested.contains('\0') {
        return Err(invalid());
    }
    if is_absolute_on_any_system(requested) {
        return Err(PathError::Absolute {
            requested: requested.into(),
            inside: inside(),
        });
    }
    let mut names = Vec::new();
    for name in requested.split(['/', '\\']) {
        match name {
            "" | "." => {}
            ".." => {
                return Err(PathError::Outside {
                    requested: requested.into(),
                });
            }
            _ if name.contains(':') || name.ends_with(['.', ' ']) => return Err(invalid()),
            _ if is_reserved_on_windows(name) => {
                return Err(PathError::ReservedName {
                    requested: requested.into(),
                });
            }
            _ => names.push(name),
        }
    }
    Ok(names)
}

/// `/x`, `\x`, `\\server\share`, `\\?\…`, `C:\x` and `C:x`.
fn is_absolute_on_any_system(requested: &str) -> bool {
    let bytes = requested.as_bytes();
    matches!(bytes.first(), Some(b'/' | b'\\'))
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// Windows opens a device for these names, with any extension and in any case.
fn is_reserved_on_windows(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            // `get`, not indexing: the name comes from a model and may split a character.
            matches!(upper.get(..3), Some("COM" | "LPT"))
                && matches!(
                    upper.get(3..),
                    Some(
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::link::{link_directory, link_file};

    /// A temporary directory with `outside/secret.txt` and the root `project/`, which holds
    /// `README.md`, `src/main.rs`, and links `out` to `outside/` and `src-link` to `src/`.
    struct Fixture {
        scratch: TempDir,
        root: ProjectRoot,
    }

    impl Fixture {
        fn new() -> Self {
            let scratch = TempDir::new().unwrap();
            let outside = scratch.path().join("outside");
            let project = scratch.path().join("project");
            fs::create_dir_all(&outside).unwrap();
            fs::create_dir_all(project.join("src")).unwrap();
            fs::write(outside.join("secret.txt"), "OUTSIDE").unwrap();
            fs::write(project.join("README.md"), "readme").unwrap();
            fs::write(project.join("src").join("main.rs"), "fn main() {}").unwrap();
            link_directory(&outside, &project.join("out")).unwrap();
            link_directory(&project.join("src"), &project.join("src-link")).unwrap();
            let root = ProjectRoot::new(&project).unwrap();
            Self { scratch, root }
        }

        fn project(&self) -> PathBuf {
            self.scratch.path().join("project")
        }

        fn relative(&self, requested: &str) -> String {
            match self.root.resolve(requested) {
                Ok(path) => path.relative().to_owned(),
                Err(error) => panic!("{requested:?}: {error}"),
            }
        }

        fn error(&self, requested: &str) -> PathError {
            match self.root.resolve(requested) {
                Ok(path) => panic!("{requested:?} resolved to {:?}", path.relative()),
                Err(error) => error,
            }
        }
    }

    #[test]
    fn resolves_paths_inside() {
        let fixture = Fixture::new();
        assert_eq!(fixture.relative("README.md"), "README.md");
        assert_eq!(fixture.relative("src/main.rs"), "src/main.rs");
        assert_eq!(fixture.relative(r"src\main.rs"), "src/main.rs");
        assert_eq!(fixture.relative("./src//main.rs"), "src/main.rs");
        assert_eq!(fixture.relative(""), "");
        assert_eq!(fixture.relative("."), "");
        let main = fixture.root.resolve("src/main.rs").unwrap();
        assert_eq!(fs::read_to_string(main.path()).unwrap(), "fn main() {}");
    }

    #[test]
    fn the_root_has_the_name_of_its_directory() {
        assert_eq!(Fixture::new().root.name(), "project");
    }

    #[test]
    fn a_path_may_start_with_the_name_of_the_project() {
        let fixture = Fixture::new();
        assert_eq!(fixture.relative("project/README.md"), "README.md");
        assert_eq!(fixture.relative(r"project\src\main.rs"), "src/main.rs");
        assert_eq!(fixture.relative("project"), "");
        assert_eq!(fixture.relative("./project/"), "");
        // Errors show what the model wrote.
        assert_eq!(
            fixture.error("project/missing.md").to_string(),
            r#""project/missing.md" does not exist"#
        );
        // The name is compared exactly, on every system.
        assert!(matches!(
            fixture.error("Project/README.md"),
            PathError::NotFound { .. }
        ));
        // Only the first name.
        assert!(matches!(
            fixture.error("src/project/main.rs"),
            PathError::NotFound { .. }
        ));
        // The checks on the text still apply.
        assert!(matches!(
            fixture.error("project/../outside/secret.txt"),
            PathError::Outside { .. }
        ));
    }

    #[test]
    fn an_entry_named_like_the_project_wins_over_the_name() {
        let scratch = TempDir::new().unwrap();
        let project = scratch.path().join("app");
        fs::create_dir_all(project.join("app")).unwrap();
        fs::write(project.join("README.md"), "readme").unwrap();
        fs::write(project.join("app").join("main.rs"), "fn main() {}").unwrap();
        let root = ProjectRoot::new(&project).unwrap();

        assert_eq!(
            root.resolve("app/main.rs").unwrap().relative(),
            "app/main.rs"
        );
        assert_eq!(root.resolve("app").unwrap().relative(), "app");
        assert!(matches!(
            root.resolve("app/README.md"),
            Err(PathError::NotFound { .. })
        ));
    }

    #[test]
    fn a_link_named_like_the_project_wins_over_the_name() {
        let fixture = Fixture::new();
        link_directory(
            &fixture.project().join("src"),
            &fixture.project().join("project"),
        )
        .unwrap();

        assert_eq!(fixture.relative("project/main.rs"), "src/main.rs");
        assert!(matches!(
            fixture.error("project/README.md"),
            PathError::NotFound { .. }
        ));
    }

    #[test]
    fn refuses_invalid_text_on_every_system() {
        let fixture = Fixture::new();
        for requested in [
            "a\0b",
            "README.md:hidden",
            "src/main.rs.",
            "src/main.rs ",
            "src./main.rs",
        ] {
            assert!(
                matches!(fixture.error(requested), PathError::Invalid { .. }),
                "{requested:?}"
            );
        }
    }

    #[test]
    fn refuses_reserved_device_names_on_every_system() {
        let fixture = Fixture::new();
        for requested in [
            "CON",
            "con",
            "nul.txt",
            "src/aux.c",
            "Com1",
            "lpt9.log",
            "COM¹",
            "conin$",
            "PRN .txt",
        ] {
            assert!(
                matches!(fixture.error(requested), PathError::ReservedName { .. }),
                "{requested:?}"
            );
        }
        // Names that only start like a device are files.
        assert!(!is_reserved_on_windows("console.rs"));
        assert!(!is_reserved_on_windows("com10"));
        assert!(!is_reserved_on_windows("auxiliary"));
        assert!(!is_reserved_on_windows("éé"));
        assert!(!is_reserved_on_windows("Aé1"));
    }

    #[test]
    fn refuses_parent_components() {
        let fixture = Fixture::new();
        for requested in [
            "..",
            "../outside/secret.txt",
            "src/../../outside",
            r"src\..\..",
        ] {
            assert!(
                matches!(fixture.error(requested), PathError::Outside { .. }),
                "{requested:?}"
            );
        }
        // Even when it would stay inside: the rule is about the text.
        assert!(matches!(
            fixture.error("src/../README.md"),
            PathError::Outside { .. }
        ));
    }

    #[test]
    fn refuses_absolute_forms_on_every_system() {
        let fixture = Fixture::new();
        for requested in [
            "/etc/passwd",
            r"\Windows\win.ini",
            r"C:\Windows\win.ini",
            "C:/Windows",
            "C:x",
            r"\\server\share\x",
            "//server/share/x",
            r"\\?\C:\x",
            r"\\.\PhysicalDrive0",
        ] {
            let error = fixture.error(requested);
            assert!(
                matches!(&error, PathError::Absolute { inside: None, .. }),
                "{requested:?}: {error:?}"
            );
            assert!(error.to_string().contains("is outside the project"));
        }
    }

    #[test]
    fn an_absolute_path_inside_gives_the_relative_one() {
        let fixture = Fixture::new();
        // Through the path as the system gave it, which need not be canonical.
        let absolute = fixture.project().join("src").join("main.rs");
        let error = fixture.error(absolute.to_str().unwrap());
        assert!(
            matches!(&error, PathError::Absolute { inside: Some(relative), .. } if relative == "src/main.rs"),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            r#"use a path relative to the project root: "src/main.rs""#
        );
    }

    #[test]
    fn links_out_are_refused_and_links_inside_are_followed() {
        let fixture = Fixture::new();
        for requested in ["out", "out/secret.txt"] {
            let error = fixture.error(requested);
            assert!(
                matches!(error, PathError::Outside { .. }),
                "{requested:?}: {error:?}"
            );
            assert!(!error.to_string().contains("outside/"));
        }
        assert_eq!(fixture.relative("src-link/main.rs"), "src/main.rs");
    }

    #[test]
    fn file_links_out_are_refused() {
        let fixture = Fixture::new();
        let target = fixture.scratch.path().join("outside").join("secret.txt");
        link_file(&target, &fixture.project().join("secret-link.txt")).unwrap();
        link_file(
            &fixture.project().join("README.md"),
            &fixture.project().join("readme-link.md"),
        )
        .unwrap();

        assert!(matches!(
            fixture.error("secret-link.txt"),
            PathError::Outside { .. }
        ));
        assert_eq!(fixture.relative("readme-link.md"), "README.md");
    }

    #[test]
    fn missing_paths_are_not_found() {
        let fixture = Fixture::new();
        for requested in ["missing.txt", "src/missing.rs", "README.md/inside"] {
            assert!(
                matches!(fixture.error(requested), PathError::NotFound { .. }),
                "{requested:?}"
            );
        }
    }

    #[test]
    fn contains_checks_entries_found_while_walking() {
        let fixture = Fixture::new();
        // A walk starts at the canonical root, so its entries share that prefix.
        let project = fixture.root.path().to_path_buf();
        let inside = fixture.root.contains(&project.join("src")).unwrap();
        assert_eq!(inside.relative(), "src");
        assert!(matches!(
            fixture.root.contains(&project.join("out")),
            Err(PathError::Outside { requested }) if requested == "out"
        ));

        // A path that does not start at the root shows only its last name.
        let outside = fixture.scratch.path().join("outside");
        let error = fixture.root.contains(&outside).unwrap_err();
        assert!(
            matches!(&error, PathError::Outside { requested } if requested == "outside"),
            "{error:?}"
        );
        // Through the root as the system gave it, which need not be canonical.
        let error = fixture
            .root
            .contains(&fixture.project().join("out"))
            .unwrap_err();
        assert!(matches!(error, PathError::Outside { .. }), "{error:?}");
        let shown = error.to_string();
        assert!(
            !shown.contains(fixture.scratch.path().to_str().unwrap()),
            "{shown}"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn relative_paths_have_the_case_on_disk() {
        let fixture = Fixture::new();
        assert_eq!(fixture.relative("readme.MD"), "README.md");
        assert_eq!(fixture.relative("SRC/Main.rs"), "src/main.rs");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn short_names_resolve_to_long_names() {
        let fixture = Fixture::new();
        fs::create_dir(fixture.project().join("LongDirectoryName")).unwrap();
        // Short names exist only when the volume creates them.
        match fixture.root.resolve("LONGDI~1") {
            Ok(path) => assert_eq!(path.relative(), "LongDirectoryName"),
            Err(error) => assert!(matches!(error, PathError::NotFound { .. }), "{error:?}"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_utf8_are_refused() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let fixture = Fixture::new();
        let name = OsStr::from_bytes(b"caf\xe9");
        let directory = fixture.project().join(name);
        fs::create_dir(&directory).unwrap();
        assert!(matches!(
            fixture.root.contains(&directory),
            Err(PathError::NotUtf8 { .. })
        ));
        assert!(matches!(
            ProjectRoot::new(&directory),
            Err(RootError::NotUtf8(_))
        ));
    }

    #[test]
    fn a_root_must_be_an_existing_directory() {
        let fixture = Fixture::new();
        assert!(matches!(
            ProjectRoot::new(&fixture.scratch.path().join("missing")),
            Err(RootError::NotFound(_))
        ));
        assert!(matches!(
            ProjectRoot::new(&fixture.project().join("README.md")),
            Err(RootError::NotADirectory(_))
        ));
        // A root reached through a link is the directory it points to.
        let linked = ProjectRoot::new(&fixture.project().join("src-link")).unwrap();
        assert_eq!(
            linked,
            ProjectRoot::new(&fixture.project().join("src")).unwrap()
        );
    }

    #[test]
    fn check_root_refuses_roots_that_hold_too_much() {
        let fixture = Fixture::new();
        let scratch = fixture.scratch.path();
        let home = scratch.join("home");
        let config = home.join(".config").join("sisifus");
        let data = home.join(".local").join("share").join("sisifus");
        fs::create_dir_all(&config).unwrap();
        // The data directory does not exist yet, as on a first run.
        let app_dirs = [config.as_path(), data.as_path()];
        let check =
            |path: &Path| check_root(&ProjectRoot::new(path).unwrap(), Some(&home), &app_dirs);

        assert_eq!(check(&home), Err(RefusedRoot::Home));
        assert_eq!(check(scratch), Err(RefusedRoot::ContainsAppDirectory));
        assert_eq!(
            check(&home.join(".config")),
            Err(RefusedRoot::ContainsAppDirectory)
        );
        assert_eq!(check(&config), Err(RefusedRoot::InsideAppDirectory));
        fs::create_dir_all(data.join("sessions")).unwrap();
        assert_eq!(
            check(&data.join("sessions")),
            Err(RefusedRoot::InsideAppDirectory)
        );
        assert_eq!(check(&fixture.project()), Ok(()));

        // The root of the file system that holds the temporary directory.
        let top = scratch.ancestors().last().unwrap();
        assert_eq!(check(top), Err(RefusedRoot::FileSystemRoot));
    }
}
