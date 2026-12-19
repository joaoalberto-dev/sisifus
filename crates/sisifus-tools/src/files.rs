//! The only way tools reach the disk. Everything every read tool needs is applied here, once:
//! the limit of the project root, sensitive files, ignored files, limits and cancellation.
//! See `docs/adr/0013-project-root.md`.

#![expect(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "this module is the one place in the crate that may reach the disk"
)]

use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    ops::ControlFlow,
    path::{Path, PathBuf},
    time::Instant,
};

use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use sisifus_platform::{PathError, ProjectPath, ProjectRoot, canonical_or_given};
use tokio_util::sync::CancellationToken;

use crate::{contract::ToolError, limits::Limits};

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
        self.check_sensitive(&path)?;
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

    fn check_sensitive(&self, path: &ProjectPath) -> Result<(), FileError> {
        let protected = |reason| FileError::Protected {
            path: path.relative().to_owned(),
            reason,
        };
        if self
            .protected
            .iter()
            .any(|dir| path.path().starts_with(dir))
        {
            return Err(protected("it belongs to Sisifus"));
        }
        match sensitive_reason(path.relative()) {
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

    fn files(fixture: &Fixture) -> ProjectFiles {
        let environment = fixture.environment(Limits::default()).unwrap();
        ProjectFiles::new(
            environment.project.unwrap(),
            &environment.protected,
            false,
            Limits::default(),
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
        let files = files(&fixture);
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
        let files = files(&fixture);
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
        let files = files(&fixture);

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
        let files = files(&fixture);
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
        let files = files(&fixture);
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
        let files = files(&fixture);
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
        let files = files(&fixture);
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
        let files = files(&fixture);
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
}
