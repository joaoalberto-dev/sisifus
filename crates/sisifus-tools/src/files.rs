//! The only way tools reach the disk. Everything every tool needs is applied here, once: the
//! limit of the project root, sensitive files, ignored files, limits and cancellation. Writes go
//! through `ProjectWriter`, which only tools of the level `WriteProject` receive. See
//! `docs/adr/0013-project-root.md` and `docs/adr/0015-ask-before-writing.md`.

#![expect(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "this module is the one place in the crate that may reach the disk"
)]

use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, File, Permissions},
    io::{self, BufRead, BufReader, Read, Write},
    ops::{ControlFlow, Range},
    path::{Path, PathBuf},
    time::Instant,
};

use globset::{GlobBuilder, GlobMatcher};
use ignore::{
    Match, WalkBuilder,
    gitignore::{Gitignore, GitignoreBuilder},
};
use sisifus_platform::{NewPath, PathError, ProjectPath, ProjectRoot, canonical_or_given};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

use crate::{
    contract::{ToolError, WriteProject},
    limits::Limits,
};

/// How often long loops check for cancellation, in lines.
const CANCEL_CHECK_LINES: u32 = 1000;

/// Why a file cannot be used. Each message is written for the model, and names the path only
/// as it is inside the project.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FileError {
    #[error(transparent)]
    Path(#[from] PathError),
    #[error("{path:?} is protected: {reason}")]
    Protected { path: String, reason: &'static str },
    #[error("{path:?} is ignored by .gitignore, so tools do not read it")]
    Ignored { path: String },
    #[error("{path:?} is a directory. Use list_directory.")]
    Directory { path: String },
    #[error("{path:?} is a file. Use read_file.")]
    File { path: String },
    #[error("{path:?} is not a regular file")]
    NotAFile { path: String },
    #[error("{path:?} looks binary and cannot be read as text")]
    Binary { path: String },
    #[error("could not read {path:?}: {source}")]
    Io { path: String, source: io::Error },
    #[error("the call was cancelled")]
    Cancelled,
    #[error("{path:?} is not valid UTF-8, so tools do not change it")]
    NotUtf8 { path: String },
    #[error("{path:?} is read-only, so tools do not change it")]
    ReadOnly { path: String },
    #[error("{path:?} is larger than {}, the most a tool edits", size(*limit))]
    TooLarge { path: String, limit: usize },
    #[error("the edit would make {path:?} larger than {}, the most a tool edits", size(*limit))]
    ResultTooLarge { path: String, limit: usize },
    #[error("the content is larger than {}, the most a tool writes at once", size(*limit))]
    ContentTooLarge { limit: usize },
    #[error("could not edit {path:?}: {error}")]
    Edit { path: String, error: EditError },
    #[error("{path:?} was moved while it was written, so nothing was changed. Try again.")]
    Moved { path: String },
    #[error("could not write {path:?}: {source}")]
    Write { path: String, source: io::Error },
}

/// Why an edit cannot be found in a file. Each message tells the model what to do next.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum EditError {
    #[error(
        "old_text is empty. Give the text to replace, with enough lines around it to occur once."
    )]
    Empty,
    #[error("old_text and new_text are the same, so nothing would change")]
    Unchanged,
    #[error("old_text is not in the file. Read the file again, and copy old_text exactly from it.")]
    NotFound,
    #[error(
        "old_text occurs {count} times in the file. Include more of the lines around it, so that it occurs once."
    )]
    Several { count: usize },
}

/// A size in bytes, as a person writes it: `4 MiB`, `256 KiB` or `100 bytes`.
pub(crate) fn size(bytes: usize) -> String {
    const KIB: usize = 1024;
    const MIB: usize = 1024 * KIB;
    if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= KIB && bytes.is_multiple_of(KIB) {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} bytes")
    }
}

impl From<FileError> for ToolError {
    fn from(error: FileError) -> Self {
        ToolError::ExecutionFailed(error.to_string())
    }
}

/// The files of one project, as tools may see them.
#[derive(Debug)]
pub(crate) struct ProjectFiles {
    root: ProjectRoot,
    /// The directories of Sisifus: canonical, or, for one that does not exist yet, its
    /// deepest existing ancestor canonical, followed by the rest.
    protected: Vec<PathBuf>,
    /// Whether the user's global Git ignore file applies. Off in tests, so that they do not
    /// depend on the machine.
    global_ignore: bool,
    limits: Limits,
}

impl ProjectFiles {
    pub(crate) fn new(
        root: ProjectRoot,
        protected: &[PathBuf],
        global_ignore: bool,
        limits: Limits,
    ) -> Self {
        // A directory that does not exist yet must still compare equal to the canonical paths
        // under it once it is created, so its existing ancestors are canonicalized too.
        let protected = protected
            .iter()
            .map(|path| canonical_or_given(path))
            .collect();
        Self {
            root,
            protected,
            global_ignore,
            limits,
        }
    }

    /// Resolves a path that the model wrote, and refuses it if it is sensitive or ignored.
    /// The checks run in a fixed order, and the first refusal gives the message: the limit
    /// of the root, the sensitive list, the ignore rules.
    pub(crate) fn resolve(&self, requested: &str) -> Result<ProjectPath, FileError> {
        let path = self.root.resolve(requested)?;
        self.check_sensitive(path.path(), path.relative())?;
        if !self.is_visible(&path) {
            return Err(FileError::Ignored {
                path: path.relative().to_owned(),
            });
        }
        Ok(path)
    }

    /// Opens a text file that the model asked for.
    pub(crate) fn open_text(
        &self,
        requested: &str,
        cancel: &CancellationToken,
    ) -> Result<TextFile, FileError> {
        let path = self.resolve(requested)?;
        check(cancel)?;
        let shown = || path.relative().to_owned();
        let io_error = |source| FileError::Io {
            path: shown(),
            source,
        };
        let metadata = fs::metadata(path.path()).map_err(io_error)?;
        if metadata.is_dir() {
            return Err(FileError::Directory { path: shown() });
        }
        // Opening a named pipe or a device could block for ever.
        if !metadata.is_file() {
            return Err(FileError::NotAFile { path: shown() });
        }
        self.open_checked(path.path(), shown())
    }

    /// Opens a file that `walk` found, to search it. `None` for a file that is binary or
    /// larger than the limit of a search, which the caller counts as skipped.
    pub(crate) fn open_found(
        &self,
        file: &WalkedFile<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<TextFile>, FileError> {
        check(cancel)?;
        let shown = file.relative.to_owned();
        let metadata = fs::metadata(file.path).map_err(|source| FileError::Io {
            path: shown.clone(),
            source,
        })?;
        if !metadata.is_file() || metadata.len() > self.limits.search_file_bytes {
            return Ok(None);
        }
        match self.open_checked(file.path, shown) {
            Ok(text) => Ok(Some(text)),
            Err(FileError::Binary { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Opens a regular file that the checks of the root, the sensitive list and the ignore
    /// rules already accepted, and refuses it if it looks binary.
    fn open_checked(&self, path: &Path, shown: String) -> Result<TextFile, FileError> {
        let io_error = |source| FileError::Io {
            path: shown.clone(),
            source,
        };
        let mut file = File::open(path).map_err(io_error)?;
        let mut probe = Vec::new();
        (&mut file)
            .take(self.limits.binary_probe_bytes as u64)
            .read_to_end(&mut probe)
            .map_err(io_error)?;
        if probe.contains(&0) {
            return Err(FileError::Binary { path: shown });
        }
        let reader = BufReader::new(io::Cursor::new(probe).chain(file));
        Ok(TextFile {
            path: shown,
            reader,
            line_chars: self.limits.line_chars,
            lines_read: 0,
            invalid_utf8: false,
            buffer: Vec::new(),
        })
    }

    /// The entries of one directory that the model asked for, without sensitive and ignored
    /// ones, which are counted. Stops at the time limit with what it found.
    pub(crate) fn list(
        &self,
        requested: &str,
        cancel: &CancellationToken,
    ) -> Result<Listing, FileError> {
        let deadline = Instant::now() + self.limits.walk_time;
        let directory = self.resolve(requested)?;
        let shown = || directory.relative().to_owned();
        let io_error = |source| FileError::Io {
            path: shown(),
            source,
        };
        let metadata = fs::metadata(directory.path()).map_err(io_error)?;
        if metadata.is_file() {
            return Err(FileError::File { path: shown() });
        }
        if !metadata.is_dir() {
            return Err(FileError::NotAFile { path: shown() });
        }

        let visible = self.visible_children(&directory, cancel)?;
        let mut listing = Listing::default();
        for entry in fs::read_dir(directory.path()).map_err(io_error)? {
            check(cancel)?;
            if Instant::now() >= deadline {
                listing.stopped = true;
                break;
            }
            let entry = entry.map_err(io_error)?;
            let name = entry.file_name();
            let Some(text) = name.to_str() else {
                listing.hidden.not_utf8 += 1;
                continue;
            };
            let relative = if directory.relative().is_empty() {
                text.to_owned()
            } else {
                format!("{}/{text}", directory.relative())
            };
            let in_sisifus = self
                .protected
                .iter()
                .any(|dir| entry.path().starts_with(dir));
            if in_sisifus || sensitive_reason(&relative).is_some() {
                listing.hidden.protected += 1;
                continue;
            }
            if !visible.contains(&name) {
                listing.hidden.ignored += 1;
                continue;
            }
            // Does not follow links: a link is listed as a link, whatever it points to.
            let kind = match entry.file_type().map_err(io_error)? {
                kind if kind.is_symlink() => EntryKind::Link,
                kind if kind.is_dir() => EntryKind::Directory,
                _ => EntryKind::File,
            };
            listing.entries.push(Entry {
                name: text.to_owned(),
                kind,
            });
        }
        listing.entries.sort_by(|a, b| {
            (a.kind != EntryKind::Directory, &a.name)
                .cmp(&(b.kind != EntryKind::Directory, &b.name))
        });
        Ok(listing)
    }

    /// Visits the files under the path the model asked for, in walk order: depth first, by
    /// name. Sensitive and ignored files are left out, and links are not followed. Stops when
    /// `visit` breaks or fails, or at the time limit, which the result reports.
    pub(crate) fn walk(
        &self,
        requested: &str,
        cancel: &CancellationToken,
        mut visit: impl FnMut(&WalkedFile<'_>) -> Result<ControlFlow<()>, FileError>,
    ) -> Result<WalkEnd, FileError> {
        let deadline = Instant::now() + self.limits.walk_time;
        let start = self.resolve(requested)?;
        let start_path = start.path().to_path_buf();
        let start_relative = start.relative().to_owned();
        let depth = start_path
            .strip_prefix(self.root.path())
            .map_or(0, |relative| relative.components().count());

        let root = self.root.path().to_path_buf();
        let protected = self.protected.clone();
        let keep = start_path.clone();
        let walk = self
            .walker(self.root.path())
            .filter_entry(move |entry| {
                let path = entry.path();
                if keep.starts_with(path) {
                    return true;
                }
                if !path.starts_with(&keep) {
                    return false;
                }
                // Never descends into a sensitive directory, such as `.git/`.
                let sensitive = protected.iter().any(|dir| path.starts_with(dir))
                    || relative_text(&root, path)
                        .is_some_and(|text| sensitive_reason(&text).is_some());
                !sensitive
            })
            .build();

        for entry in walk {
            check(cancel)?;
            if Instant::now() >= deadline {
                return Ok(WalkEnd { stopped: true });
            }
            let Ok(entry) = entry else { continue };
            if entry.depth() < depth || !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let Some(relative) = relative_text(self.root.path(), entry.path()) else {
                continue;
            };
            if sensitive_reason(&relative).is_some() {
                continue;
            }
            let from_start = if start_relative.is_empty() {
                relative.as_str()
            } else {
                relative
                    .strip_prefix(&start_relative)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .unwrap_or_else(|| relative.rsplit('/').next().unwrap_or(&relative))
            };
            let file = WalkedFile {
                path: entry.path(),
                relative: &relative,
                from_start,
            };
            if visit(&file)?.is_break() {
                break;
            }
        }
        Ok(WalkEnd { stopped: false })
    }

    /// The names in `directory` that the ignore rules let a walk reach. The walk starts at
    /// the root, like `is_visible`, and keeps only the ancestors of `directory` and its
    /// children, so that a listing and a read always agree.
    fn visible_children(
        &self,
        directory: &ProjectPath,
        cancel: &CancellationToken,
    ) -> Result<HashSet<OsString>, FileError> {
        let target = directory.path().to_path_buf();
        let depth = target
            .strip_prefix(self.root.path())
            .map_or(0, |relative| relative.components().count());
        let keep = target.clone();
        let mut names = HashSet::new();
        let walk = self
            .walker(self.root.path())
            .max_depth(Some(depth + 1))
            .filter_entry(move |entry| {
                keep.starts_with(entry.path()) || entry.path().parent() == Some(keep.as_path())
            })
            .build();
        for entry in walk.filter_map(Result::ok) {
            check(cancel)?;
            if entry.path().parent() == Some(target.as_path())
                && let Some(name) = entry.path().file_name()
            {
                names.insert(name.to_os_string());
            }
        }
        Ok(names)
    }

    /// Refuses a path under a directory of Sisifus, or with a sensitive name. `canonical` is
    /// where the path is on disk, or would be, and `relative` is how the model sees it.
    fn check_sensitive(&self, canonical: &Path, relative: &str) -> Result<(), FileError> {
        let protected = |reason| FileError::Protected {
            path: relative.to_owned(),
            reason,
        };
        if self.protected.iter().any(|dir| canonical.starts_with(dir)) {
            return Err(protected("it belongs to Sisifus"));
        }
        match sensitive_reason(relative) {
            Some(reason) => Err(protected(reason)),
            None => Ok(()),
        }
    }

    /// Whether the ignore rules let a walk reach `path`. The walk is restricted to the
    /// ancestors of `path`, so it reads one directory per level. All precedence between
    /// rules stays inside `ignore`, and the names it compares are the names on disk.
    fn is_visible(&self, path: &ProjectPath) -> bool {
        let target = path.path().to_path_buf();
        if target == self.root.path() {
            return true;
        }
        let ancestors = target.clone();
        self.walker(self.root.path())
            .filter_entry(move |entry| ancestors.starts_with(entry.path()))
            .build()
            .filter_map(Result::ok)
            .any(|entry| entry.path() == target)
    }

    /// Reads a file to edit and finds the edit in it, with every refusal of an edit, and writes
    /// nothing. Both the proposal shown to the user and the edit itself start here, so that
    /// the two cannot disagree.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the first writing tool comes with plan 0004, step 7"
        )
    )]
    pub(crate) fn prepare_edit(
        &self,
        requested: &str,
        old: &str,
        new: &str,
    ) -> Result<PreparedEdit, FileError> {
        let path = self.resolve(requested)?;
        let shown = || path.relative().to_owned();
        let io_error = |source| FileError::Io {
            path: shown(),
            source,
        };
        let limit = self.limits.edit_file_bytes;
        let metadata = fs::metadata(path.path()).map_err(io_error)?;
        if !metadata.is_file() {
            return Err(FileError::NotAFile { path: shown() });
        }
        // On Unix a rename would replace a read-only file anyway, and on Windows it would
        // fail: one rule keeps both systems the same.
        if metadata.permissions().readonly() {
            return Err(FileError::ReadOnly { path: shown() });
        }
        let too_large = || FileError::TooLarge {
            path: shown(),
            limit,
        };
        if metadata.len() > limit as u64 {
            return Err(too_large());
        }
        // The file may grow after the check above: read one byte more than the limit, at most.
        let mut bytes = Vec::new();
        File::open(path.path())
            .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
            .map_err(io_error)?;
        if bytes.len() > limit {
            return Err(too_large());
        }
        if bytes.contains(&0) {
            return Err(FileError::Binary { path: shown() });
        }
        let before = String::from_utf8(bytes).map_err(|_| FileError::NotUtf8 { path: shown() })?;
        let edit = find_edit(&before, old, new).map_err(|error| FileError::Edit {
            path: shown(),
            error,
        })?;
        if edit.content.len() > limit {
            return Err(FileError::ResultTooLarge {
                path: shown(),
                limit,
            });
        }
        Ok(PreparedEdit {
            permissions: metadata.permissions(),
            path,
            before,
            edit,
        })
    }

    /// Checks a path for a new file and its content, with every refusal of a creation, and
    /// creates nothing.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the first writing tool comes with plan 0004, step 7"
        )
    )]
    pub(crate) fn check_new(&self, requested: &str, content: &str) -> Result<NewPath, FileError> {
        // Every line of the content is shown to the user before it is written.
        let limit = self.limits.proposal_bytes;
        // Checked before the path, which the message therefore does not name.
        if content.len() > limit {
            return Err(FileError::ContentTooLarge { limit });
        }
        let new = self.root.resolve_new(requested)?;
        let mut target = new.parent().path().to_path_buf();
        target.extend(new.missing());
        self.check_sensitive(&target, new.relative())?;
        if !self.is_visible(new.parent())
            || IgnoreRules::new(new.parent().path(), self.global_ignore).ignores_new(
                new.parent().path(),
                new.missing(),
                false,
            )
        {
            return Err(FileError::Ignored {
                path: new.relative().to_owned(),
            });
        }
        Ok(new)
    }

    /// Checks that `directory` is still where it was resolved: a link put in its place, or in
    /// place of a directory above it, would make it resolve elsewhere.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the first writing tool comes with plan 0004, step 7"
        )
    )]
    fn check_unmoved(&self, directory: &Path, shown: &str) -> Result<(), FileError> {
        match fs::canonicalize(directory) {
            Ok(canonical) if canonical == directory => Ok(()),
            _ => Err(FileError::Moved {
                path: shown.to_owned(),
            }),
        }
    }

    /// The walker that applies the ignore rules, configured in one place.
    pub(crate) fn walker(&self, start: &Path) -> WalkBuilder {
        let mut walker = WalkBuilder::new(start);
        walker
            .hidden(false)
            .parents(true)
            .ignore(true)
            .git_ignore(true)
            .git_exclude(true)
            .git_global(self.global_ignore)
            .require_git(false)
            .follow_links(false)
            .sort_by_file_name(Ord::cmp);
        walker
    }
}

/// A file read and an edit found in it, before anything is written.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
pub(crate) struct PreparedEdit {
    /// The file, resolved and checked.
    pub(crate) path: ProjectPath,
    /// Its permissions, which the new content keeps.
    pub(crate) permissions: Permissions,
    /// Its content before the edit.
    pub(crate) before: String,
    /// The edit.
    pub(crate) edit: Edit,
}

/// The only type that changes files of the project. Only `ToolContext<WriteProject>` builds
/// one, because it needs a value of `WriteProject`, which only `contract.rs` can make.
///
/// Every write goes to a temporary file in the directory of the target, which is then renamed
/// over it, so that a crash leaves the old file or the new one, never half of each.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
pub(crate) struct ProjectWriter<'a> {
    files: &'a ProjectFiles,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
impl<'a> ProjectWriter<'a> {
    pub(crate) fn new(files: &'a ProjectFiles, _level: WriteProject) -> Self {
        Self { files }
    }

    /// Replaces the one occurrence of `old` in a file with `new`. The edit is found again in
    /// the file as it is now, with the same code that built the proposal.
    pub(crate) fn replace_text(
        &self,
        requested: &str,
        old: &str,
        new: &str,
        cancel: &CancellationToken,
    ) -> Result<Replaced, FileError> {
        let prepared = self.files.prepare_edit(requested, old, new)?;
        let target = prepared.path.path();
        let shown = prepared.path.relative();
        let write_error = |source| FileError::Write {
            path: shown.to_owned(),
            source,
        };
        let directory = target.parent().ok_or_else(|| FileError::NotAFile {
            path: shown.to_owned(),
        })?;
        let mut temporary = NamedTempFile::new_in(directory).map_err(write_error)?;
        temporary
            .write_all(prepared.edit.content.as_bytes())
            .map_err(write_error)?;
        temporary
            .as_file()
            .set_permissions(prepared.permissions)
            .map_err(write_error)?;
        temporary.as_file().sync_all().map_err(write_error)?;
        self.files.check_unmoved(directory, shown)?;
        check(cancel)?;
        // The commit point: from here on, the call completes even if it is cancelled.
        temporary
            .persist(target)
            .map_err(|error| write_error(error.error))?;
        Ok(Replaced {
            path: shown.to_owned(),
            first_line: prepared.edit.before.start,
            removed: prepared.edit.before.len(),
            added: prepared.edit.after.len(),
        })
    }

    /// Creates a file that does not exist yet, and the directories missing above it. Never
    /// replaces a file.
    pub(crate) fn create(
        &self,
        requested: &str,
        content: &str,
        cancel: &CancellationToken,
    ) -> Result<Created, FileError> {
        let new = self.files.check_new(requested, content)?;
        let shown = new.relative();
        let write_error = |source| FileError::Write {
            path: shown.to_owned(),
            source,
        };
        let Some((name, directories)) = new.missing().split_last() else {
            return Err(FileError::Path(PathError::Exists {
                requested: requested.to_owned(),
            }));
        };
        let mut directory = new.parent().path().to_path_buf();
        // One at a time, each confined again once created, so that a link put in place of
        // one of them by another program cannot lead out of the root.
        for missing in directories {
            directory.push(missing);
            fs::create_dir(&directory).map_err(write_error)?;
            self.files.check_unmoved(&directory, shown)?;
            check(cancel)?;
        }
        let mut temporary = NamedTempFile::new_in(&directory).map_err(write_error)?;
        temporary
            .write_all(content.as_bytes())
            .map_err(write_error)?;
        temporary.as_file().sync_all().map_err(write_error)?;
        self.files.check_unmoved(&directory, shown)?;
        check(cancel)?;
        persist_new(temporary, &directory.join(name), shown)?;
        Ok(Created {
            path: shown.to_owned(),
            lines: content.lines().count(),
        })
    }
}

/// Renames a temporary file to `target` only if nothing has that name, even a file created
/// a moment before.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
fn persist_new(temporary: NamedTempFile, target: &Path, shown: &str) -> Result<(), FileError> {
    temporary
        .persist_noclobber(target)
        .map(drop)
        .map_err(|error| match error.error.kind() {
            io::ErrorKind::AlreadyExists => FileError::Path(PathError::Exists {
                requested: shown.to_owned(),
            }),
            _ => FileError::Write {
                path: shown.to_owned(),
                source: error.error,
            },
        })
}

/// What an edit changed.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
pub(crate) struct Replaced {
    /// The file, as inside the project.
    pub(crate) path: String,
    /// The first line that changed, numbered from 1.
    pub(crate) first_line: usize,
    /// How many lines were removed, and how many were added in their place.
    pub(crate) removed: usize,
    pub(crate) added: usize,
}

/// What a creation made.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
pub(crate) struct Created {
    /// The file, as inside the project.
    pub(crate) path: String,
    /// How many lines it has.
    pub(crate) lines: usize,
}

/// An edit found in the content of a file.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
pub(crate) struct Edit {
    /// The whole content after the edit.
    pub(crate) content: String,
    /// The lines the edit touches in the content before it, numbered from 1, whole: from the
    /// line where the replaced text starts to the line where the file is the same again.
    pub(crate) before: Range<usize>,
    /// The same lines in the content after the edit. They start at the same line, and may be
    /// fewer or more. Empty when the edit removes whole lines.
    pub(crate) after: Range<usize>,
    /// Whether the file uses `\r\n` line endings.
    pub(crate) crlf: bool,
}

/// Finds the one place where `old` occurs in `content` and replaces it with `new`.
///
/// Matches that overlap count: `aa` occurs twice in `aaa`. If `old` is not found and the file
/// uses `\r\n`, it is searched again with every line ending of `old` and `new` as `\r\n`,
/// because models often write `\n` for a file with Windows line endings.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
pub(crate) fn find_edit(content: &str, old: &str, new: &str) -> Result<Edit, EditError> {
    if old.is_empty() {
        return Err(EditError::Empty);
    }
    if old == new {
        return Err(EditError::Unchanged);
    }
    let crlf = content.contains("\r\n");
    let (start, old, new) = match occurrences(content, old) {
        (1, Some(start)) => (start, old.to_owned(), new.to_owned()),
        (0, _) if crlf && old.contains('\n') => {
            let (old, new) = (to_crlf(old), to_crlf(new));
            match occurrences(content, &old) {
                (1, Some(start)) => (start, old, new),
                (0, _) => return Err(EditError::NotFound),
                (count, _) => return Err(EditError::Several { count }),
            }
        }
        (0, _) => return Err(EditError::NotFound),
        (count, _) => return Err(EditError::Several { count }),
    };
    let end_before = start + old.len();
    let end_after = start + new.len();
    let mut after = String::with_capacity(content.len() - old.len() + new.len());
    after.push_str(&content[..start]);
    after.push_str(&new);
    after.push_str(&content[end_before..]);

    // The lines touched start where the line of the replaced text starts, and end where both
    // contents reach the end of a line at the same place in the text that follows the edit.
    let line_start = content[..start].rfind('\n').map_or(0, |at| at + 1);
    let at_line_end = |text: &str, at: usize| at == 0 || text.as_bytes()[at - 1] == b'\n';
    let rest = &content[end_before..];
    let extra = if at_line_end(content, end_before) && at_line_end(&after, end_after) {
        0
    } else {
        rest.find('\n').map_or(rest.len(), |at| at + 1)
    };
    let first = 1 + content[..line_start].matches('\n').count();
    let removed = line_count(&content[line_start..end_before + extra]);
    let added = line_count(&after[line_start..end_after + extra]);
    Ok(Edit {
        content: after,
        before: first..first + removed,
        after: first..first + added,
        crlf,
    })
}

/// How many times `pattern` occurs in `content`, counting overlaps, and where it first does.
fn occurrences(content: &str, pattern: &str) -> (usize, Option<usize>) {
    // A match starts at a character boundary, and so does the next possible one, one
    // character of the pattern further.
    let step = pattern.chars().next().map_or(1, char::len_utf8);
    let mut count = 0;
    let mut first = None;
    let mut from = 0;
    while let Some(at) = content.get(from..).and_then(|rest| rest.find(pattern)) {
        let at = from + at;
        first.get_or_insert(at);
        count += 1;
        from = at + step;
    }
    (count, first)
}

/// `text` with every line ending as `\r\n`.
fn to_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// The number of lines in `text`, where a last line without `\n` counts.
fn line_count(text: &str) -> usize {
    let newlines = text.matches('\n').count();
    if text.is_empty() || text.ends_with('\n') {
        newlines
    } else {
        newlines + 1
    }
}

/// The ignore rules that apply to entries under one directory, from the same sources as the
/// walker of `ignore`, for paths that do not exist yet: a walk cannot reach those, so
/// `is_visible` cannot answer for them. Directories that do not exist yet hold no ignore files,
/// so only the files in the directory and above it apply.
///
/// The precedence is the walker's (`ignore::dir::Ignore::matched_ignore`): for each kind of
/// file, the deepest that matches wins, whether it ignores or whitelists; then `.ignore` wins
/// over `.gitignore`, which wins over `.git/info/exclude`, which wins over the global file.
/// The walker reads them in every directory up to the root of the file system, because it is
/// built with `parents(true)`, and here too. A test checks that the two agree on every
/// existing path of the fixture.
struct IgnoreRules {
    /// From the directory up to the root of the file system.
    levels: Vec<Level>,
    global: Gitignore,
}

/// The ignore files of one directory.
struct Level {
    ignore: Gitignore,
    gitignore: Gitignore,
    exclude: Gitignore,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
impl IgnoreRules {
    /// The rules for entries under `directory`, a canonical path. `global` says whether the
    /// user's global ignore file applies, as for the walker.
    fn new(directory: &Path, global: bool) -> Self {
        let levels = directory
            .ancestors()
            .map(|dir| Level {
                ignore: ignore_file(dir, &dir.join(".ignore")),
                gitignore: ignore_file(dir, &dir.join(".gitignore")),
                exclude: git_directory(dir).map_or_else(Gitignore::empty, |git| {
                    ignore_file(dir, &git.join("info").join("exclude"))
                }),
            })
            .collect();
        // As the walker: errors in the global file leave the rules that could be read.
        let global = if global {
            Gitignore::global().0
        } else {
            Gitignore::empty()
        };
        Self { levels, global }
    }

    /// Whether a walk would skip `directory` joined with `missing`, or any directory on the
    /// way. Every missing name but the last is a directory; the last is one if `last_is_dir`.
    fn ignores_new(&self, directory: &Path, missing: &[String], last_is_dir: bool) -> bool {
        let mut path = directory.to_path_buf();
        missing.iter().enumerate().any(|(index, name)| {
            path.push(name);
            let is_dir = index + 1 < missing.len() || last_is_dir;
            self.matched(&path, is_dir).is_ignore()
        })
    }

    fn matched(&self, path: &Path, is_dir: bool) -> Match<()> {
        let deepest = |kind: fn(&Level) -> &Gitignore| {
            self.levels
                .iter()
                .map(|level| kind(level).matched(path, is_dir).map(drop))
                .find(|found| !found.is_none())
                .unwrap_or(Match::None)
        };
        deepest(|level| &level.ignore)
            .or(deepest(|level| &level.gitignore))
            .or(deepest(|level| &level.exclude))
            .or(self.global.matched(path, is_dir).map(drop))
    }
}

/// The rules of one ignore file, matched against paths under `directory`. A file that does not
/// exist gives no rules, and a file with invalid lines gives the rules of the others, as for
/// the walker.
fn ignore_file(directory: &Path, file: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(directory);
    if file.is_file() {
        // Partial errors still add the valid lines.
        drop(builder.add(file));
    }
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// Where `directory` keeps the files of Git, as the walker finds it: `.git` itself, or, when
/// `.git` is a file, as in a worktree, the common directory it names. `None` for a worktree
/// whose files cannot be read, which then has no exclude file, as for the walker.
fn git_directory(directory: &Path) -> Option<PathBuf> {
    let dot_git = directory.join(".git");
    if !dot_git.is_file() {
        return Some(dot_git);
    }
    let first_line = |path: &Path| {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| text.lines().next().map(str::to_owned))
    };
    let git_dir = PathBuf::from(first_line(&dot_git)?.strip_prefix("gitdir: ")?);
    let common = first_line(&git_dir.join("commondir"))?;
    Some(if common.starts_with('.') {
        git_dir.join(common)
    } else {
        PathBuf::from(common)
    })
}

/// The path of a found entry relative to the root, with `/`. `None` if it is not UTF-8,
/// which a model could not write anyway.
fn relative_text(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?.to_str()?;
    Some(relative.replace('\\', "/"))
}

/// The one glob rule of every tool: a pattern without `/` matches the file name at any
/// depth (`*.rs`), and a pattern with `/` matches the path relative to where the walk
/// started (`src/**/test_*.py`). `*` and `?` do not cross `/`; `**` does. Case matters on
/// every system.
pub(crate) struct Glob {
    matcher: GlobMatcher,
    whole_path: bool,
}

impl Glob {
    pub(crate) fn new(pattern: &str) -> Result<Self, ToolError> {
        if pattern.is_empty() {
            return Err(ToolError::InvalidArguments("the pattern is empty".into()));
        }
        let matcher = GlobBuilder::new(pattern)
            .literal_separator(true)
            .case_insensitive(false)
            .build()
            .map_err(|error| ToolError::InvalidArguments(format!("invalid pattern: {error}")))?
            .compile_matcher();
        Ok(Self {
            matcher,
            whole_path: pattern.contains('/'),
        })
    }

    pub(crate) fn matches(&self, file: &WalkedFile<'_>) -> bool {
        if self.whole_path {
            self.matcher.is_match(file.from_start)
        } else {
            let name = file.relative.rsplit('/').next().unwrap_or(file.relative);
            self.matcher.is_match(name)
        }
    }
}

/// A file found by `walk`.
pub(crate) struct WalkedFile<'a> {
    /// Where it is on disk, inside the root.
    pub(crate) path: &'a Path,
    /// Relative to the root, as shown to the model.
    pub(crate) relative: &'a str,
    /// Relative to where the walk started; the file name if the walk started at the file.
    pub(crate) from_start: &'a str,
}

/// How a walk ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WalkEnd {
    /// Whether the time limit ended it.
    pub(crate) stopped: bool,
}

/// The entries of one directory, directories first, then the rest, each group by name.
#[derive(Debug, Default)]
pub(crate) struct Listing {
    pub(crate) entries: Vec<Entry>,
    pub(crate) hidden: Hidden,
    /// Whether the time limit ended the listing.
    pub(crate) stopped: bool,
}

/// One entry of a directory.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) kind: EntryKind,
}

/// What an entry is, without following links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Directory,
    File,
    Link,
}

/// Entries left out of a listing, by reason.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Hidden {
    pub(crate) ignored: usize,
    pub(crate) protected: usize,
    pub(crate) not_utf8: usize,
}

impl Hidden {
    /// The note that says what was left out, if anything was, such as `(14 entries hidden:
    /// 12 ignored by .gitignore, 2 protected)`. A model that does not know `target/` exists
    /// may conclude the project was never built.
    pub(crate) fn note(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.ignored, "ignored by .gitignore"),
            (self.protected, "protected"),
            (self.not_utf8, "with a name that is not UTF-8"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, reason)| format!("{count} {reason}"))
        .collect();
        let total = self.ignored + self.protected + self.not_utf8;
        let noun = if total == 1 { "entry" } else { "entries" };
        (total > 0).then(|| format!("({total} {noun} hidden: {})", parts.join(", ")))
    }
}

/// Returns an error if the call was cancelled.
pub(crate) fn check(cancel: &CancellationToken) -> Result<(), FileError> {
    if cancel.is_cancelled() {
        Err(FileError::Cancelled)
    } else {
        Ok(())
    }
}

/// Why a path is sensitive, if it is. `relative` uses `/`. Matching ignores ASCII case on
/// every system and applies at any depth.
fn sensitive_reason(relative: &str) -> Option<&'static str> {
    const KEYS: &str = "it may contain keys or passwords";
    const DIRECTORIES: [&str; 7] = [
        ".git", ".ssh", ".gnupg", ".aws", ".azure", ".kube", ".docker",
    ];
    const NAMES: [&str; 11] = [
        "credentials.json",
        ".env",
        ".envrc",
        ".git-credentials",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".pgpass",
        ".htpasswd",
        ".vault-token",
        ".terraformrc",
    ];
    const EXTENSIONS: [&str; 8] = [
        "pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "tfvars",
    ];
    const SSH_KEYS: [&str; 4] = ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];

    let lower = relative.to_ascii_lowercase();
    let names: Vec<&str> = lower.split('/').filter(|name| !name.is_empty()).collect();
    let (Some(last), directories) = names
        .split_last()
        .map_or((None, &[][..]), |(last, rest)| (Some(*last), rest))
    else {
        return None;
    };

    // `.docker/` is sensitive only for its `config.json`.
    let sensitive_directory = |name: &&str| DIRECTORIES.contains(name) && *name != ".docker";
    if directories.iter().any(sensitive_directory) || sensitive_directory(&last) {
        return Some(KEYS);
    }
    if directories.last() == Some(&".docker") && last == "config.json" {
        return Some(KEYS);
    }
    if NAMES.contains(&last) || last.starts_with(".env.") {
        return Some(KEYS);
    }
    if last
        .rsplit_once('.')
        .is_some_and(|(stem, extension)| !stem.is_empty() && EXTENSIONS.contains(&extension))
    {
        return Some(KEYS);
    }
    if SSH_KEYS.iter().any(|key| last.starts_with(key)) && !last.ends_with(".pub") {
        return Some(KEYS);
    }
    None
}

/// A text file open for reading, line by line.
pub(crate) struct TextFile {
    path: String,
    reader: BufReader<io::Chain<io::Cursor<Vec<u8>>, File>>,
    line_chars: usize,
    lines_read: u32,
    invalid_utf8: bool,
    buffer: Vec<u8>,
}

/// One line of a text file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Line {
    /// Numbered from 1.
    pub(crate) number: u32,
    /// Without its line ending, and cut at the limit.
    pub(crate) text: String,
    /// Whether the line was longer than the limit.
    pub(crate) cut: bool,
}

impl TextFile {
    /// The next line, or `None` at the end. Never holds more than a few times the longest
    /// line allowed in memory, however long the line on disk.
    pub(crate) fn next_line(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<Line>, FileError> {
        if self.lines_read.is_multiple_of(CANCEL_CHECK_LINES) {
            check(cancel)?;
        }
        // Four bytes per character is the most UTF-8 needs.
        let keep = self.line_chars.saturating_mul(4).saturating_add(4);
        self.buffer.clear();
        let mut seen_any = false;
        let mut overflowed = false;
        loop {
            let available = self.reader.fill_buf().map_err(|source| FileError::Io {
                path: self.path.clone(),
                source,
            })?;
            if available.is_empty() {
                break;
            }
            seen_any = true;
            let (chunk, found_end) = match available.iter().position(|&byte| byte == b'\n') {
                Some(end) => (&available[..=end], true),
                None => (available, false),
            };
            let room = keep.saturating_sub(self.buffer.len());
            if chunk.len() > room {
                overflowed = true;
            }
            self.buffer
                .extend_from_slice(&chunk[..chunk.len().min(room)]);
            let consumed = chunk.len();
            self.reader.consume(consumed);
            if found_end {
                break;
            }
        }
        if !seen_any {
            return Ok(None);
        }
        self.lines_read = self.lines_read.saturating_add(1);

        let mut bytes = &self.buffer[..];
        if !overflowed {
            bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
            bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
        }
        if self.lines_read == 1 {
            bytes = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes);
        }
        // A line cut in the middle of a character is not invalid UTF-8: drop the piece.
        if overflowed
            && let Err(error) = std::str::from_utf8(bytes)
            && error.error_len().is_none()
        {
            bytes = &bytes[..error.valid_up_to()];
        }
        let text = String::from_utf8_lossy(bytes);
        if matches!(text, std::borrow::Cow::Owned(_)) {
            self.invalid_utf8 = true;
        }
        let mut text: String = text.into_owned();
        let cut = overflowed || text.chars().count() > self.line_chars;
        if cut {
            text = text.chars().take(self.line_chars).collect();
        }
        Ok(Some(Line {
            number: self.lines_read,
            text,
            cut,
        }))
    }

    /// How many lines were read so far.
    pub(crate) fn lines_read(&self) -> u32 {
        self.lines_read
    }

    /// Whether a line read so far had bytes that are not valid UTF-8.
    pub(crate) fn invalid_utf8(&self) -> bool {
        self.invalid_utf8
    }

    /// The path inside the project, as shown to the model.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

/// A result, built line by line within a byte budget, that ends with the note telling the
/// model what was left out and how to get it.
pub(crate) struct Output {
    text: String,
    budget: usize,
}

impl Output {
    pub(crate) fn new(limits: &Limits) -> Self {
        Self {
            text: String::new(),
            budget: limits.output_bytes,
        }
    }

    /// Adds a line. Returns `false`, and adds nothing, when the line would not fit: the
    /// caller then stops, so that the final note describes the last line returned.
    pub(crate) fn push(&mut self, line: &str) -> bool {
        let separator = usize::from(!self.text.is_empty());
        if self.text.len() + separator + line.len() > self.budget {
            return false;
        }
        if separator == 1 {
            self.text.push('\n');
        }
        self.text.push_str(line);
        true
    }

    /// Ends the result with the notes, each on its own line.
    pub(crate) fn finish(mut self, notes: &[String]) -> String {
        for note in notes {
            if !self.text.is_empty() {
                self.text.push('\n');
            }
            self.text.push_str(note);
        }
        self.text
    }
}

#[cfg(test)]
mod tests {
    use sisifus_platform::link_file;

    use super::*;
    use crate::fixture::Fixture;

    fn files(fixture: &Fixture, limits: Limits) -> ProjectFiles {
        let environment = fixture.environment(limits.clone()).unwrap();
        ProjectFiles::new(
            environment.project.unwrap(),
            &environment.protected,
            false,
            limits,
        )
    }

    fn refusal(files: &ProjectFiles, path: &str) -> String {
        match files.resolve(path) {
            Ok(resolved) => panic!("{path} resolved to {}", resolved.relative()),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn sensitive_files_are_refused_through_links_and_in_any_case() {
        let fixture = Fixture::new().unwrap();
        fixture.write("sub/.env", b"KEY=1").unwrap();
        // A file whose name on disk is in capitals; a separate directory, so that this works on
        // file systems that ignore case too.
        fixture.write("upper/.ENV", b"KEY=1").unwrap();
        link_file(
            &fixture.project().join(".env"),
            &fixture.project().join("settings.txt"),
        )
        .unwrap();
        let files = files(&fixture, Limits::default());
        for path in [
            ".env",
            "upper/.ENV",
            "sub/.env",
            "settings.txt",
            ".git/config",
            "credentials.json",
        ] {
            assert!(refusal(&files, path).contains("is protected"), "{path}");
        }
        // The message names the file as it is on disk, not the link.
        assert_eq!(
            refusal(&files, "settings.txt"),
            r#"".env" is protected: it may contain keys or passwords"#
        );
    }

    #[test]
    fn the_directories_of_sisifus_are_refused() {
        let fixture = Fixture::new().unwrap();
        fixture.write("app-data/config.toml", b"x").unwrap();
        let files = files(&fixture, Limits::default());
        assert_eq!(
            refusal(&files, "app-data/config.toml"),
            r#""app-data/config.toml" is protected: it belongs to Sisifus"#
        );
    }

    #[test]
    fn a_directory_of_sisifus_created_later_is_refused() {
        let fixture = Fixture::new().unwrap();
        let environment = fixture.environment(Limits::default()).unwrap();
        // Not canonical, like a temporary directory under `/var` on macOS, and missing when
        // the files are built, like the data directory on a first run.
        let protected = fixture.project().join("src").join("..").join("app-data");
        let files = ProjectFiles::new(
            environment.project.unwrap(),
            &[protected],
            false,
            Limits::default(),
        );
        fixture.write("app-data/config.toml", b"x").unwrap();

        assert_eq!(
            refusal(&files, "app-data/config.toml"),
            r#""app-data/config.toml" is protected: it belongs to Sisifus"#
        );
    }

    #[test]
    fn every_source_of_ignore_rules_applies() {
        let fixture = Fixture::new().unwrap();
        fixture
            .write("deep/.gitignore", b"generated/\n*.tmp\n!keep.tmp\n")
            .unwrap();
        fixture.write("deep/generated/out.rs", b"x").unwrap();
        fixture.write("deep/scratch.tmp", b"x").unwrap();
        fixture.write("deep/keep.tmp", b"x").unwrap();
        fixture.write(".ignore", b"notes.md\n").unwrap();
        fixture.write("notes.md", b"x").unwrap();
        fixture.write(".git/info/exclude", b"private/\n").unwrap();
        fixture.write("private/plan.md", b"x").unwrap();
        let files = files(&fixture, Limits::default());

        for path in [
            "local/secret.txt",
            "deep/generated/out.rs",
            "deep/scratch.tmp",
            "notes.md",
            "private/plan.md",
            "link-ignored/secret.txt",
        ] {
            let message = refusal(&files, path);
            assert!(
                message.contains("is ignored") || message.contains("outside"),
                "{path}: {message}"
            );
        }
        assert!(files.resolve("deep/keep.tmp").is_ok());
        assert!(files.resolve("src/main.rs").is_ok());
        assert!(files.resolve("").is_ok());
    }

    #[test]
    fn gitignore_applies_without_git() {
        let fixture = Fixture::new().unwrap();
        let files = files(&fixture, Limits::default());
        fixture.write("no-git/.gitignore", b"out/\n").unwrap();
        fixture.write("no-git/out/x.txt", b"x").unwrap();
        assert!(refusal(&files, "no-git/out/x.txt").contains("is ignored"));
    }

    #[test]
    fn a_walk_shows_a_file_exactly_when_it_can_be_read() {
        let fixture = Fixture::new().unwrap();
        fixture.write("deep/.gitignore", b"*.tmp\n").unwrap();
        fixture.write("deep/scratch.tmp", b"x").unwrap();
        fixture.write("deep/kept.rs", b"x").unwrap();
        let files = files(&fixture, Limits::default());
        let root = files.root.path().to_path_buf();

        let walked: Vec<String> = files
            .walker(&root)
            .build()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
            .filter_map(|entry| {
                let relative = entry.path().strip_prefix(&root).ok()?;
                Some(relative.to_str()?.replace('\\', "/"))
            })
            .filter(|path| sensitive_reason(path).is_none())
            .collect();
        for path in &walked {
            assert!(files.resolve(path).is_ok(), "walked but refused: {path}");
        }
        for path in ["deep/scratch.tmp", "local/secret.txt", ".env"] {
            assert!(!walked.contains(&path.to_owned()), "{path}");
            assert!(files.resolve(path).is_err(), "{path}");
        }
        assert!(walked.contains(&"deep/kept.rs".to_owned()));
    }

    #[test]
    fn every_file_a_walk_finds_can_be_read_and_the_rest_cannot() {
        let fixture = Fixture::new().unwrap();
        fixture.write("deep/.gitignore", b"*.tmp\n").unwrap();
        fixture.write("deep/scratch.tmp", b"x").unwrap();
        fixture.write("deep/kept.rs", b"x").unwrap();
        fixture.write("vendor/x/.git/config", b"GIT").unwrap();
        let files = files(&fixture, Limits::default());
        let mut found = Vec::new();
        let end = files
            .walk("", &CancellationToken::new(), |file| {
                found.push(file.relative.to_owned());
                Ok(ControlFlow::Continue(()))
            })
            .unwrap();
        assert!(!end.stopped);
        for path in &found {
            assert!(files.resolve(path).is_ok(), "found but refused: {path}");
        }
        for path in [
            "deep/scratch.tmp",
            "local/secret.txt",
            ".env",
            "credentials.json",
            ".git/config",
            "vendor/x/.git/config",
            "link-outside/secret.txt",
        ] {
            assert!(!found.contains(&path.to_owned()), "{path}: {found:?}");
        }
        assert!(found.contains(&"deep/kept.rs".to_owned()));
        // Depth first, by name.
        let mut sorted = found.clone();
        sorted.sort_by_key(|path| path.split('/').map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(found, sorted);
    }

    #[test]
    fn a_cancelled_walk_stops_at_the_next_entry() {
        let fixture = Fixture::new().unwrap();
        for n in 0..2000 {
            fixture.write(&format!("many/{n:04}.txt"), b"").unwrap();
        }
        let files = files(&fixture, Limits::default());
        let cancel = CancellationToken::new();
        let mut visited = 0;
        let result = files.walk("many", &cancel, |_| {
            visited += 1;
            cancel.cancel();
            Ok(ControlFlow::Continue(()))
        });
        assert!(matches!(result, Err(FileError::Cancelled)), "{result:?}");
        assert_eq!(visited, 1);
    }

    #[test]
    fn a_cancelled_read_stops() {
        let fixture = Fixture::new().unwrap();
        let files = files(&fixture, Limits::default());
        let cancel = CancellationToken::new();
        let mut file = files.open_text("long.txt", &cancel).unwrap();
        cancel.cancel();
        let mut read = 0;
        let stopped = loop {
            match file.next_line(&cancel) {
                Ok(Some(_)) => read += 1,
                Ok(None) => break false,
                Err(FileError::Cancelled) => break true,
                Err(error) => panic!("{error}"),
            }
        };
        assert!(stopped);
        assert!(read < CANCEL_CHECK_LINES as usize, "{read}");
    }

    #[test]
    fn sensitive_names_at_any_depth_and_in_any_case() {
        for path in [
            ".env",
            "sub/.env",
            ".ENV",
            ".env.local",
            ".env.example",
            ".envrc",
            "credentials.json",
            "a/b/Credentials.JSON",
            ".git",
            ".git/config",
            "vendor/x/.git/config",
            ".git-credentials",
            ".ssh/id_ed25519",
            ".aws/credentials",
            ".kube/config",
            ".docker/config.json",
            ".netrc",
            ".npmrc",
            ".pypirc",
            ".pgpass",
            ".htpasswd",
            ".vault-token",
            ".terraformrc",
            "terraform.tfvars",
            "prod.tfvars",
            "id_rsa",
            "keys/id_ed25519_work",
            "server.pem",
            "tls/server.KEY",
            "store.p12",
            "store.pfx",
            "app.jks",
            "app.keystore",
            "passwords.kdbx",
        ] {
            assert!(sensitive_reason(path).is_some(), "{path}");
        }
        for path in [
            "",
            "README.md",
            "src/env.rs",
            "environment.md",
            ".github/workflows/ci.yml",
            ".gitignore",
            ".docker/Dockerfile",
            "id_rsa.pub",
            "keys/id_ed25519.pub",
            "key",
            "keyboard.rs",
            ".key",
            "docs/credentials.md",
        ] {
            assert!(sensitive_reason(path).is_none(), "{path}");
        }
    }

    #[test]
    fn output_keeps_to_its_budget_and_ends_with_notes() {
        let limits = Limits {
            output_bytes: 10,
            ..Limits::default()
        };
        let mut output = Output::new(&limits);
        assert!(output.push("12345"));
        assert!(output.push("1234"));
        assert!(!output.push("1"));
        assert_eq!(output.finish(&["(more)".into()]), "12345\n1234\n(more)");

        let output = Output::new(&limits);
        assert_eq!(output.finish(&["(empty file)".into()]), "(empty file)");
    }

    fn lines(edit: &Edit) -> (Range<usize>, Range<usize>) {
        (edit.before.clone(), edit.after.clone())
    }

    #[test]
    fn find_edit_replaces_the_one_occurrence() {
        let edit = find_edit(
            "fn parse() {}\nparse();\n",
            "fn parse",
            "fn parse_arguments",
        )
        .unwrap();
        assert_eq!(edit.content, "fn parse_arguments() {}\nparse();\n");
        assert_eq!(lines(&edit), (1..2, 1..2));
        assert!(!edit.crlf);
    }

    #[test]
    fn find_edit_needs_exactly_one_occurrence() {
        assert_eq!(find_edit("abc\n", "x", "y"), Err(EditError::NotFound));
        assert_eq!(
            find_edit("parse();\nparse();\n", "parse", "run"),
            Err(EditError::Several { count: 2 })
        );
        // Matches that overlap count.
        assert_eq!(
            find_edit("aaa", "aa", "b"),
            Err(EditError::Several { count: 2 })
        );
        assert_eq!(
            find_edit("ééé", "éé", "e"),
            Err(EditError::Several { count: 2 })
        );
        assert_eq!(find_edit("abc", "", "x"), Err(EditError::Empty));
        assert_eq!(find_edit("abc", "b", "b"), Err(EditError::Unchanged));
        // The messages tell the model what to do.
        assert!(
            EditError::NotFound
                .to_string()
                .contains("Read the file again")
        );
        assert!(
            EditError::Several { count: 3 }
                .to_string()
                .contains("occurs 3 times")
        );
    }

    #[test]
    fn find_edit_accepts_lf_for_a_crlf_file() {
        let content = "one\r\ntwo\r\nthree\r\n";
        let edit = find_edit(content, "one\ntwo\n", "1\n2\n").unwrap();
        assert_eq!(edit.content, "1\r\n2\r\nthree\r\n");
        assert_eq!(lines(&edit), (1..3, 1..3));
        assert!(edit.crlf);
        // Text already written with `\r\n` is found as it is.
        let edit = find_edit(content, "two\r\n", "2\r\n").unwrap();
        assert_eq!(edit.content, "one\r\n2\r\nthree\r\n");
        // Only a file with `\r\n` is searched again.
        assert_eq!(
            find_edit("one\ntwo\n", "one\r\ntwo", "x"),
            Err(EditError::NotFound)
        );
    }

    #[test]
    fn find_edit_reports_the_whole_lines_it_touches() {
        let content = "a\nb\nc\nd\n";
        // Inside one line.
        assert_eq!(
            lines(&find_edit(content, "b", "x\ny").unwrap()),
            (2..3, 2..4)
        );
        // Two lines become one.
        let edit = find_edit(content, "b\nc", "bc").unwrap();
        assert_eq!(edit.content, "a\nbc\nd\n");
        assert_eq!(lines(&edit), (2..4, 2..3));
        // A whole line removed: the line after it is the same.
        let edit = find_edit(content, "b\n", "").unwrap();
        assert_eq!(edit.content, "a\nc\nd\n");
        assert_eq!(lines(&edit), (2..3, 2..2));
        // A line joined to the next one touches both.
        let edit = find_edit(content, "b\n", "z").unwrap();
        assert_eq!(edit.content, "a\nzc\nd\n");
        assert_eq!(lines(&edit), (2..4, 2..3));
        // Lines inserted before a line.
        let edit = find_edit(content, "c\n", "x\nc\n").unwrap();
        assert_eq!(lines(&edit), (3..4, 3..5));
        // The last line, without a line ending.
        let edit = find_edit("a\nb", "b", "c\nd").unwrap();
        assert_eq!(edit.content, "a\nc\nd");
        assert_eq!(lines(&edit), (2..3, 2..4));
    }

    #[test]
    fn preparing_an_edit_reads_and_writes_nothing() {
        let fixture = Fixture::new().unwrap();
        let files = files(&fixture, Limits::default());
        let before = tree(&fixture);
        let prepared = files.prepare_edit("src/lib.rs", "42", "43").unwrap();
        assert_eq!(prepared.path.relative(), "src/lib.rs");
        assert_eq!(prepared.before, "pub fn answer() -> u32 {\n    42\n}\n");
        assert_eq!(
            prepared.edit.content,
            "pub fn answer() -> u32 {\n    43\n}\n"
        );
        assert_eq!(read(&fixture, "src/lib.rs"), prepared.before);
        assert_eq!(tree(&fixture), before);
    }

    fn writer(files: &ProjectFiles) -> ProjectWriter<'_> {
        ProjectWriter::new(files, WriteProject::for_tests())
    }

    /// Every path under the scratch directory of the fixture, inside the project and outside,
    /// without following links.
    fn tree(fixture: &Fixture) -> Vec<String> {
        fn visit(directory: &Path, scratch: &Path, found: &mut Vec<String>) {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                found.push(
                    path.strip_prefix(scratch)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    visit(&path, scratch, found);
                }
            }
        }
        let scratch = fixture.project().parent().unwrap().to_path_buf();
        let mut found = Vec::new();
        visit(&scratch, &scratch, &mut found);
        found.sort();
        found
    }

    fn read(fixture: &Fixture, path: &str) -> String {
        fs::read_to_string(fixture.project().join(path)).unwrap()
    }

    #[test]
    fn an_edit_replaces_the_file() {
        let fixture = Fixture::new().unwrap();
        let files = files(&fixture, Limits::default());
        let before = tree(&fixture);
        let replaced = writer(&files)
            .replace_text(
                "src/lib.rs",
                "    42\n",
                "    43\n    + 1\n",
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(
            replaced,
            Replaced {
                path: "src/lib.rs".into(),
                first_line: 2,
                removed: 1,
                added: 2,
            }
        );
        assert_eq!(
            read(&fixture, "src/lib.rs"),
            "pub fn answer() -> u32 {\n    43\n    + 1\n}\n"
        );
        // No temporary file is left.
        assert_eq!(tree(&fixture), before);
    }

    #[test]
    fn an_edit_refuses_files_it_cannot_change() {
        let fixture = Fixture::new().unwrap();
        let limits = Limits {
            edit_file_bytes: 64,
            ..Limits::default()
        };
        let files = files(&fixture, limits);
        let edit = |path: &str, old: &str, new: &str| {
            writer(&files)
                .replace_text(path, old, new, &CancellationToken::new())
                .unwrap_err()
        };
        assert!(matches!(edit("src", "a", "b"), FileError::NotAFile { .. }));
        assert!(matches!(
            edit("binary.bin", "ELF", "x"),
            FileError::Binary { .. }
        ));
        assert!(matches!(
            edit("latin1.txt", "caf", "x"),
            FileError::NotUtf8 { .. }
        ));
        assert_eq!(
            edit("long.txt", "line 1\n", "x").to_string(),
            r#""long.txt" is larger than 64 bytes, the most a tool edits"#
        );
        assert!(matches!(
            edit("README.md", "tests", &"x".repeat(64)),
            FileError::ResultTooLarge { .. }
        ));
        assert!(matches!(
            edit("README.md", "missing", "x"),
            FileError::Edit {
                error: EditError::NotFound,
                ..
            }
        ));
        assert_eq!(
            read(&fixture, "README.md"),
            "# Fixture\n\nA project for tests.\n"
        );
    }

    #[test]
    fn an_edit_refuses_a_read_only_file() {
        let fixture = Fixture::new().unwrap();
        let path = fixture.project().join("README.md");
        let original = fs::metadata(&path).unwrap().permissions();
        let mut read_only = original.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&path, read_only).unwrap();
        let files = files(&fixture, Limits::default());
        let error = writer(&files)
            .replace_text("README.md", "tests", "x", &CancellationToken::new())
            .unwrap_err();
        // So that the temporary directory can be removed on Windows.
        fs::set_permissions(&path, original).unwrap();
        assert_eq!(
            error.to_string(),
            r#""README.md" is read-only, so tools do not change it"#
        );
        assert_eq!(
            read(&fixture, "README.md"),
            "# Fixture\n\nA project for tests.\n"
        );
    }

    #[test]
    fn an_edit_keeps_the_permissions_of_the_file() {
        let fixture = Fixture::new().unwrap();
        let path = fixture.project().join("src/main.rs");
        sisifus_platform::set_unix_mode(&path, 0o751).unwrap();
        let mode = sisifus_platform::unix_mode(&path).unwrap();
        let permissions = fs::metadata(&path).unwrap().permissions();
        let files = files(&fixture, Limits::default());
        writer(&files)
            .replace_text(
                "src/main.rs",
                "fn main",
                "pub fn main",
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions(), permissions);
        assert_eq!(sisifus_platform::unix_mode(&path).unwrap(), mode);
    }

    #[test]
    fn a_cancelled_edit_changes_nothing_and_leaves_no_temporary_file() {
        let fixture = Fixture::new().unwrap();
        let files = files(&fixture, Limits::default());
        let before = tree(&fixture);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = writer(&files).replace_text("src/lib.rs", "42", "43", &cancel);
        assert!(matches!(result, Err(FileError::Cancelled)), "{result:?}");
        assert_eq!(
            read(&fixture, "src/lib.rs"),
            "pub fn answer() -> u32 {\n    42\n}\n"
        );
        assert_eq!(tree(&fixture), before);
    }

    #[test]
    fn create_makes_the_file_and_its_directories() {
        let fixture = Fixture::new().unwrap();
        let files = files(&fixture, Limits::default());
        let created = writer(&files)
            .create(
                "notes/2026/todo.md",
                "one\ntwo\n",
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(
            created,
            Created {
                path: "notes/2026/todo.md".into(),
                lines: 2,
            }
        );
        assert_eq!(read(&fixture, "notes/2026/todo.md"), "one\ntwo\n");
        // In an existing directory, and named as the project.
        writer(&files)
            .create("project/src/new.rs", "", &CancellationToken::new())
            .unwrap();
        assert_eq!(read(&fixture, "src/new.rs"), "");
    }

    #[test]
    fn create_never_replaces_a_file() {
        let fixture = Fixture::new().unwrap();
        let files = files(&fixture, Limits::default());
        let error = writer(&files)
            .create("README.md", "x", &CancellationToken::new())
            .unwrap_err();
        assert_eq!(error.to_string(), r#""README.md" already exists"#);
        assert_eq!(
            read(&fixture, "README.md"),
            "# Fixture\n\nA project for tests.\n"
        );
    }

    #[test]
    fn create_does_not_replace_a_file_that_appears_before_the_rename() {
        let fixture = Fixture::new().unwrap();
        let mut temporary = NamedTempFile::new_in(fixture.project()).unwrap();
        temporary.write_all(b"new").unwrap();
        // Another program creates the file after the checks.
        fixture.write("race.txt", b"first").unwrap();
        let before = tree(&fixture);
        let target = fixture.project().join("race.txt");
        let error = persist_new(temporary, &target, "race.txt").unwrap_err();
        assert!(
            matches!(&error, FileError::Path(PathError::Exists { requested }) if requested == "race.txt"),
            "{error:?}"
        );
        assert_eq!(read(&fixture, "race.txt"), "first");
        // The temporary file is removed with the error.
        let after = tree(&fixture);
        assert!(after.len() < before.len(), "{after:?}");
        assert!(after.iter().all(|path| !path.contains(".tmp")), "{after:?}");
    }

    #[test]
    fn create_refuses_content_over_the_limit_of_a_proposal() {
        let fixture = Fixture::new().unwrap();
        let limits = Limits {
            proposal_bytes: 16,
            ..Limits::default()
        };
        let files = files(&fixture, limits);
        let before = tree(&fixture);
        let error = writer(&files)
            .create("notes/big.txt", &"x".repeat(17), &CancellationToken::new())
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the content is larger than 16 bytes, the most a tool writes at once"
        );
        assert_eq!(tree(&fixture), before);
    }

    #[test]
    fn a_cancelled_create_writes_no_file() {
        let fixture = Fixture::new().unwrap();
        let files = files(&fixture, Limits::default());
        let mut expected = tree(&fixture);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = writer(&files).create("a/b/c.txt", "x", &cancel);
        assert!(matches!(result, Err(FileError::Cancelled)), "{result:?}");
        // The first directory was created before the check, and stays: an accepted limit.
        expected.push("project/a".into());
        expected.sort();
        assert_eq!(tree(&fixture), expected);
        // Before any directory to create, the temporary file is removed.
        let result = writer(&files).create("src/c.txt", "x", &cancel);
        assert!(matches!(result, Err(FileError::Cancelled)), "{result:?}");
        assert_eq!(tree(&fixture), expected);
    }

    /// Ignore rules on top of those of the fixture: a directory rule, a whitelist in a deeper
    /// `.gitignore` and the reverse, `.ignore` over `.gitignore`, and the exclude file.
    fn write_ignore_rules(fixture: &Fixture) {
        fixture
            .write(".gitignore", b"local/\nbuild/\n*.log\n!*.tmp\n")
            .unwrap();
        fixture
            .write(".ignore", b"notes.md\n!special.log\n")
            .unwrap();
        fixture.write(".git/info/exclude", b"private/\n").unwrap();
        fixture
            .write(
                "deep/.gitignore",
                b"generated/\n*.tmp\n!keep.tmp\n!keep.log\n",
            )
            .unwrap();
        fixture
            .write("deep/sub/.gitignore", b"!generated/\n")
            .unwrap();
        for path in [
            "app.log",
            "special.log",
            "notes.md",
            "private/plan.md",
            "top.tmp",
            "deep/generated/out.rs",
            "deep/scratch.tmp",
            "deep/keep.tmp",
            "deep/keep.log",
            "deep/other.log",
            "deep/sub/generated/out.rs",
            "deep/sub/notes.md",
        ] {
            fixture.write(path, b"x").unwrap();
        }
        fixture.create_dir("empty").unwrap();
    }

    #[test]
    fn every_refused_write_changes_nothing() {
        let fixture = Fixture::new().unwrap();
        write_ignore_rules(&fixture);
        let files = files(&fixture, Limits::default());
        let before = tree(&fixture);
        let cancel = CancellationToken::new();
        let refused = |result: Result<(), FileError>, path: &str, expected: &str| {
            let message = result.unwrap_err().to_string();
            assert!(message.contains(expected), "{path}: {message}");
            assert_eq!(tree(&fixture), before, "{path}");
        };
        for (path, expected) in [
            ("../outside/secret.txt", "outside the project"),
            ("link-outside/secret.txt", "outside the project"),
            (".env", "is protected"),
            ("local/secret.txt", "is ignored"),
            ("deep/scratch.tmp", "is ignored"),
            ("app.log", "is ignored"),
        ] {
            refused(
                writer(&files)
                    .replace_text(path, "x", "y", &cancel)
                    .map(drop),
                path,
                expected,
            );
        }
        for (path, expected) in [
            ("../new.txt", "outside the project"),
            ("link-outside/new.txt", "outside the project"),
            ("link-outside/new/deeper.txt", "outside the project"),
            ("sub/.env", "is protected"),
            (".git/hooks/pre-commit", "is protected"),
            ("config/.ssh/id_rsa", "is protected"),
            ("app-data/config.toml", "is protected"),
            ("local/new.txt", "is ignored"),
            ("build/out/x.txt", "is ignored"),
            ("deep/new.tmp", "is ignored"),
            ("new.log", "is ignored"),
            ("deep/generated/new.rs", "is ignored"),
            ("private/new.md", "is ignored"),
            ("new/notes.md", "is ignored"),
            ("link-ignored/new.txt", "is ignored"),
        ] {
            refused(
                writer(&files).create(path, "x", &cancel).map(drop),
                path,
                expected,
            );
        }
        // Whitelists apply: deeper ones, and `.ignore` over `.gitignore`.
        for path in [
            "new.tmp",
            "deep/special.log",
            "deep/sub/keep.tmp",
            "deep/sub/keep.log",
            "deep/sub/generated/new.rs",
        ] {
            writer(&files)
                .create(path, "x", &cancel)
                .unwrap_or_else(|error| panic!("{path}: {error}"));
        }
    }

    #[test]
    fn new_paths_follow_the_same_ignore_rules_as_the_walker() {
        let fixture = Fixture::new().unwrap();
        write_ignore_rules(&fixture);
        let files = files(&fixture, Limits::default());
        let root = files.root.path().to_path_buf();
        let mut checked = 0;
        let mut pending = vec![root.clone()];
        while let Some(directory) = pending.pop() {
            let parent = files.root.contains(&directory).unwrap();
            let rules = IgnoreRules::new(&directory, false);
            for entry in fs::read_dir(&directory).unwrap() {
                let entry = entry.unwrap();
                let kind = entry.file_type().unwrap();
                // A link resolves to its target, which a walk reaches by another path.
                if kind.is_symlink() {
                    continue;
                }
                let name = entry.file_name().into_string().unwrap();
                let path = files.root.contains(&entry.path()).unwrap();
                let visible = files.is_visible(&path);
                let predicted = files.is_visible(&parent)
                    && !rules.ignores_new(&directory, &[name], kind.is_dir());
                assert_eq!(predicted, visible, "{}", path.relative());
                checked += 1;
                if kind.is_dir() {
                    pending.push(entry.path());
                }
            }
        }
        assert!(checked > 30, "{checked}");
    }
}
