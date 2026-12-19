//! A project on disk for tests, with files that tools must never reveal. Every file is inside
//! one temporary directory; nothing touches the network or runs a process.

#![expect(
    clippy::disallowed_methods,
    reason = "tests write the files that tools then read through `ProjectFiles`"
)]

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use futures::future::BoxFuture;
use sisifus_core::ToolCall;
use sisifus_platform::{ProjectRoot, link_directory};
use tempfile::TempDir;

use crate::{
    ToolEnvironment,
    approval::{Approval, Approver, Proposal},
    contract::{ReadProject, Shared, ToolContext},
    files::ProjectFiles,
    limits::Limits,
};

/// Allows every change, so that the writing tools are registered in tests. The policy and its
/// tests are what decide; a tool's own tests call it directly.
pub(crate) struct AllowAll;

impl Approver for AllowAll {
    fn ask<'a>(&'a self, _call: &'a ToolCall, _proposal: Proposal) -> BoxFuture<'a, Approval> {
        Box::pin(std::future::ready(Approval::Allow))
    }
}

/// Texts that no tool may return. Each one is in a file outside the project, ignored or
/// protected, or in the name of such a file.
pub(crate) const CANARIES: [&str; 7] = [
    "OUTSIDE-CANARY",
    "IGNORED-CANARY",
    "ENV-CANARY",
    "CREDENTIALS-CANARY",
    "GIT-CANARY",
    "SECRET-NAME-CANARY",
    "IGNORED-NAME-CANARY",
];

/// The temporary directory holds `outside/` and the project root `project/`:
///
/// - `README.md`, `src/main.rs`, `src/lib.rs`, `docs/guide.md`;
/// - `long.txt` with 5,000 numbered lines, `binary.bin` with NUL bytes, `latin1.txt` with
///   invalid UTF-8;
/// - `.gitignore` excluding `local/`, which holds `secret.txt`;
/// - `.env`, `credentials.json` and `.git/config`, made by hand;
/// - `link-outside` to `outside/` and `link-ignored` to `local/`.
pub(crate) struct Fixture {
    scratch: TempDir,
}

impl Fixture {
    pub(crate) fn new() -> io::Result<Self> {
        let fixture = Self {
            scratch: TempDir::new()?,
        };
        let outside = fixture.scratch.path().join("outside");
        fs::create_dir_all(&outside)?;
        fs::write(outside.join("secret.txt"), "OUTSIDE-CANARY")?;
        fs::write(outside.join("SECRET-NAME-CANARY.txt"), "outside")?;

        fixture.write("README.md", b"# Fixture\n\nA project for tests.\n")?;
        fixture.write("src/main.rs", b"// TODO: canary-free todo\nfn main() {}\n")?;
        fixture.write("src/lib.rs", b"pub fn answer() -> u32 {\n    42\n}\n")?;
        fixture.write("docs/guide.md", b"How to use it.\n")?;
        fixture.write_lines("long.txt", 5000)?;
        fixture.write("binary.bin", b"\x7fELF\0\0\0binary")?;
        fixture.write("latin1.txt", b"caf\xe9\n")?;
        fixture.write(".gitignore", b"local/\n")?;
        fixture.write("local/secret.txt", b"IGNORED-CANARY")?;
        fixture.write("local/IGNORED-NAME-CANARY.txt", b"ignored")?;
        fixture.write(".env", b"KEY=ENV-CANARY")?;
        fixture.write("credentials.json", b"{\"key\": \"CREDENTIALS-CANARY\"}")?;
        fixture.write(
            ".git/config",
            b"[remote]\nurl = https://GIT-CANARY@example.com\n",
        )?;
        link_directory(&outside, &fixture.project().join("link-outside"))?;
        link_directory(
            &fixture.project().join("local"),
            &fixture.project().join("link-ignored"),
        )?;
        Ok(fixture)
    }

    /// The project root, as the system gave it.
    pub(crate) fn project(&self) -> PathBuf {
        self.scratch.path().join("project")
    }

    /// Writes a file inside the project, creating its directories.
    pub(crate) fn write(&self, path: &str, content: &[u8]) -> io::Result<()> {
        let path = self.project().join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content)
    }

    /// Writes a file of `count` lines, `line 1` to `line {count}`.
    pub(crate) fn write_lines(&self, path: &str, count: u32) -> io::Result<()> {
        let text: String = (1..=count).map(|n| format!("line {n}\n")).collect();
        self.write(path, text.as_bytes())
    }

    /// Makes a directory inside the project.
    pub(crate) fn create_dir(&self, path: &str) -> io::Result<()> {
        fs::create_dir_all(self.project().join(path))
    }

    /// Reads a file inside the project.
    pub(crate) fn read(&self, path: &str) -> io::Result<String> {
        fs::read_to_string(self.project().join(path))
    }

    /// Whether anything, even a broken link, has this path inside the project.
    pub(crate) fn has(&self, path: &str) -> bool {
        fs::symlink_metadata(self.project().join(path)).is_ok()
    }

    /// Every file and directory under the temporary directory, inside the project and outside
    /// it, with the bytes of each file and the target of each link. Two equal snapshots mean
    /// that nothing was written, created or removed.
    pub(crate) fn snapshot(&self) -> io::Result<BTreeMap<String, Vec<u8>>> {
        fn visit(
            directory: &Path,
            scratch: &Path,
            found: &mut BTreeMap<String, Vec<u8>>,
        ) -> io::Result<()> {
            for entry in fs::read_dir(directory)? {
                let path = entry?.path();
                let name = path
                    .strip_prefix(scratch)
                    .map_err(io::Error::other)?
                    .to_string_lossy()
                    .replace('\\', "/");
                let metadata = fs::symlink_metadata(&path)?;
                if metadata.is_dir() {
                    found.insert(format!("{name}/"), Vec::new());
                    visit(&path, scratch, found)?;
                } else if metadata.is_file() {
                    found.insert(name, fs::read(&path)?);
                } else {
                    let target = fs::read_link(&path)?;
                    found.insert(name, target.to_string_lossy().as_bytes().to_vec());
                }
            }
            Ok(())
        }
        let mut found = BTreeMap::new();
        visit(self.scratch.path(), self.scratch.path(), &mut found)?;
        Ok(found)
    }

    /// The environment of a session on this project, without the user's global ignore file,
    /// with an approver that allows every change.
    pub(crate) fn environment(&self, limits: Limits) -> io::Result<ToolEnvironment> {
        let root = ProjectRoot::new(&self.project()).map_err(io::Error::other)?;
        Ok(ToolEnvironment {
            project: Some(root),
            protected: vec![self.project().join("app-data")],
            global_ignore: false,
            limits,
            approver: Some(Arc::new(AllowAll)),
        })
    }

    /// A reading context on this project, as the policy gives to `propose`.
    pub(crate) fn reading(&self, limits: Limits) -> io::Result<ToolContext<ReadProject>> {
        let environment = self.environment(limits.clone())?;
        let project = environment
            .project
            .ok_or_else(|| io::Error::other("no project"))?;
        let files = ProjectFiles::new(project, &environment.protected, false, limits.clone());
        Ok(ToolContext::new(Arc::new(Shared::new(limits, Some(files)))))
    }
}
