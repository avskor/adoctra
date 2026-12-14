//! Read-only repository operations. No checkout, network or index writes.
use gix::{ObjectId, Repository, bstr::ByteSlice};
use similar::{DiffTag, TextDiff};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Default, Debug, Clone, Copy)]
pub struct Status {
    pub staged: Option<char>,
    pub disk: Option<char>,
}
impl Status {
    pub fn mark(self) -> char {
        self.disk.or(self.staged).unwrap_or(' ')
    }
}
#[derive(Default, Debug)]
pub struct Snapshot {
    pub root: PathBuf,
    pub branch: String,
    pub watch: BTreeSet<PathBuf>,
    pub files: BTreeMap<PathBuf, Status>,
    pub folders: BTreeSet<PathBuf>,
    pub renames: BTreeMap<PathBuf, PathBuf>,
}
fn open(dir: &Path) -> Result<Repository> {
    // Ignore external config and disallow execution of filter drivers from repository config.
    let mut permissions = gix::open::Permissions::isolated();
    permissions.env.home = gix::sec::Permission::Allow;
    permissions.env.xdg_config_home = gix::sec::Permission::Allow;
    Ok(gix::discover_opts(
        dir,
        Default::default(),
        gix::open::Options::default()
            .permissions(permissions)
            .filter_config_section(|_| false),
    )?)
}

// gix-discover simplifies Windows paths during discovery. Keep the caller's
// spelling of the worktree root for both status keys and strip_prefix.
fn worktree<'a>(repo: &'a Repository, _path: &'a Path) -> Result<&'a Path> {
    let root = repo.workdir().ok_or("bare repository")?;
    #[cfg(windows)]
    if !_path.starts_with(root) {
        let plain = dunce::simplified(root);
        if let Some(original) = _path.ancestors().find(|p| dunce::simplified(p) == plain) {
            return Ok(original);
        }
    }
    Ok(root)
}

pub fn snapshot(dir: &Path) -> Result<Snapshot> {
    use gix::diff::index::Change;
    use gix::status::{Item, index_worktree::iter::Summary};
    let repo = open(dir)?;
    let root = worktree(&repo, dir)?.to_owned();
    let head = repo.head()?;
    let mut watch = BTreeSet::from([repo.git_dir().to_owned(), repo.common_dir().to_owned()]);
    let branch = if let Some(name) = head.referent_name() {
        if let Some(parent) = repo
            .common_dir()
            .join(gix::path::from_bstr(name.as_bstr())?)
            .parent()
        {
            watch.insert(parent.to_owned());
        }
        name.shorten().to_string()
    } else {
        format!("{:.10}", head.id().ok_or("missing HEAD")?.to_string())
    };
    let mut state = Snapshot {
        root: root.clone(),
        branch,
        watch,
        ..Default::default()
    };
    let entries = repo
        .status(gix::progress::Discard)?
        .index_worktree_submodules(None)
        .untracked_files(gix::status::UntrackedFiles::Files)
        .into_iter([])?;
    for item in entries {
        let item = item?;
        let path = root.join(gix::path::from_bstr(item.location())?);
        let status = state.files.entry(path.clone()).or_default();
        match item {
            Item::TreeIndex(change) => {
                status.staged = Some(match change {
                    Change::Addition { .. } => 'A',
                    Change::Deletion { .. } => 'D',
                    Change::Modification { .. } => 'M',
                    Change::Rewrite {
                        source_location, ..
                    } => {
                        state.renames.insert(
                            path.clone(),
                            root.join(gix::path::from_bstr(source_location)?),
                        );
                        'R'
                    }
                })
            }
            Item::IndexWorktree(change) => {
                status.disk = match change.summary() {
                    Some(Summary::Added) => Some('?'),
                    Some(Summary::Removed) => Some('D'),
                    Some(Summary::Conflict) => Some('!'),
                    Some(Summary::Renamed) => Some('R'),
                    Some(_) => Some('M'),
                    None => continue,
                }
            }
        }
        for parent in path.ancestors().skip(1).take_while(|p| *p != root) {
            if !state.folders.insert(parent.to_owned()) {
                break;
            }
        }
    }
    state.files.retain(|_, s| s.mark() != ' ');
    Ok(state)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Base {
    Head,
    Index,
    Commit(ObjectId),
}
fn lookup(commit: &gix::Commit<'_>, path: &Path) -> Result<Option<ObjectId>> {
    Ok(commit
        .tree()?
        .lookup_entry_by_path(path)?
        .map(|e| e.id().detach()))
}
pub fn contents(path: &Path, base: Base) -> Result<Option<Vec<u8>>> {
    let repo = open(path.parent().ok_or("missing directory")?)?;
    let rel = path.strip_prefix(worktree(&repo, path)?)?;
    let id = match base {
        Base::Head if repo.head()?.is_unborn() => None,
        Base::Head => lookup(&repo.head_commit()?, rel)?,
        Base::Commit(id) => lookup(&repo.find_commit(id)?, rel)?,
        Base::Index => {
            let index = repo.index_or_empty()?;
            let key = gix::path::into_bstr(rel)?;
            let key = gix::path::to_unix_separators_on_windows(key);
            use gix::index::entry::Stage;
            if [Stage::Base, Stage::Ours, Stage::Theirs]
                .into_iter()
                .any(|stage| index.entry_by_path_and_stage(&key, stage).is_some())
            {
                return Err("unmerged index".into());
            }
            index
                .entry_by_path_and_stage(&key, gix::index::entry::Stage::Unconflicted)
                .map(|e| e.id)
        }
    };
    let Some(id) = id else { return Ok(None) };
    if repo.find_header(id)?.size() > MAX_BYTES {
        return Err("Git blob > 8 MiB".into());
    }
    Ok(Some(repo.find_blob(id)?.data.clone()))
}

#[derive(Debug, Clone)]
pub struct Revision {
    pub base: Base,
    pub title: String,
}
pub fn history(path: &Path) -> Result<Vec<Revision>> {
    let repo = open(path.parent().ok_or("missing directory")?)?;
    let rel = path.strip_prefix(worktree(&repo, path)?)?;
    let mut out = Vec::new();
    if repo.head()?.is_unborn() {
        return Ok(out);
    }
    let shallow = repo.shallow_commits()?;
    let mut commit = repo.head_commit()?;
    let mut current = lookup(&commit, rel)?;
    for _ in 0..2000 {
        let parent = if shallow.as_ref().is_some_and(|ids| ids.contains(&commit.id)) {
            None
        } else {
            commit
                .parent_ids()
                .next()
                .map(|id| repo.find_commit(id))
                .transpose()?
        };
        let previous = match &parent {
            Some(p) => lookup(p, rel)?,
            None => None,
        };
        if current.is_some() && current != previous {
            let subject = commit
                .message_raw()?
                .lines()
                .next()
                .unwrap_or_default()
                .as_bstr();
            out.push(Revision {
                base: Base::Commit(commit.id),
                title: format!(
                    "{:.10}  {}  {}  {}",
                    commit.id.to_string(),
                    commit
                        .time()?
                        .format_or_unix(gix::date::time::format::SHORT),
                    commit.author()?.name,
                    subject
                ),
            });
            if out.len() == 100 {
                break;
            }
        }
        let Some(next) = parent else { break };
        commit = next;
        current = previous;
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub removed: usize,
}
#[derive(Debug, Clone)]
pub struct Hunk {
    pub line: usize,
    pub inserted: usize,
    pub deleted: usize,
    pub old: std::ops::Range<usize>,
    pub new: std::ops::Range<usize>,
}
impl Changes {
    pub fn between(base: &str, text: &str) -> Self {
        let mut result = Self::default();
        let offsets = |s: &str| {
            std::iter::once(0)
                .chain(s.split_inclusive('\n').scan(0, |i, l| {
                    *i += l.len();
                    Some(*i)
                }))
                .collect::<Vec<_>>()
        };
        let a = offsets(base);
        let b = offsets(text);
        for op in TextDiff::configure()
            .timeout(Duration::from_millis(750))
            .diff_lines(base, text)
            .ops()
        {
            if op.tag() == DiffTag::Equal {
                continue;
            }
            let old = op.old_range();
            let new = op.new_range();
            result.added += new.len();
            result.removed += old.len();
            result.hunks.push(Hunk {
                line: new.start.min(
                    b.len()
                        .saturating_sub(1 + usize::from(!text.ends_with('\n'))),
                ),
                inserted: new.len(),
                deleted: old.len(),
                old: a[old.start]..a[old.end],
                new: b[new.start]..b[new.end],
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};
    #[test]
    fn compare_lines() {
        let changes = Changes::between("one\ntwo\nthree\nfour\n", "one\n2\nextra\nthree\n");
        assert_eq!((changes.added, changes.removed), (2, 2));
        assert_eq!(changes.hunks.len(), 2);
        assert_eq!(changes.hunks[1].line, 4);
        assert_eq!(Changes::between("", "a").added, 1);
    }
    #[test]
    fn reads_git_without_writing_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let run = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", dir.join("empty"))
                .args([
                    "-c",
                    "user.name=A",
                    "-c",
                    "user.email=a@example.org",
                    "-c",
                    "core.autocrlf=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output.stderr);
            output.stdout
        };
        run(&["init", "-b", "main"]);
        let sub = dir.join("doc");
        fs::create_dir(&sub).unwrap();
        let path = sub.join("имя файла.adoc");
        fs::write(&path, "old\n").unwrap();
        fs::write(dir.join(".gitignore"), "ignored\n").unwrap();
        fs::write(dir.join("ignored"), "ignore").unwrap();
        run(&["add", "."]);
        let initial = snapshot(&sub).unwrap();
        assert_eq!(initial.root, dir);
        assert_eq!(initial.files[&path].mark(), 'A');
        assert!(contents(&path, Base::Head).unwrap().is_none());
        run(&["commit", "-m", "first"]);
        fs::write(&path, "index\n").unwrap();
        run(&["add", "."]);
        fs::write(&path, "saved\n").unwrap();
        fs::write(dir.join("new"), "untracked").unwrap();
        let porcelain = run(&["status", "--porcelain=v1", "-z"]);
        assert!(porcelain.starts_with("MM doc/имя файла.adoc\0".as_bytes()));
        let index = dir.join(".git/index");
        let before = fs::read(&index).unwrap();
        let state = snapshot(&sub).unwrap();
        assert_eq!(state.branch, "main");
        assert!(state.folders.contains(&sub));
        assert_eq!(state.files[&path].staged, Some('M'));
        assert_eq!(state.files[&path].disk, Some('M'));
        assert_eq!(state.files[&dir.join("new")].mark(), '?');
        assert!(!state.files.contains_key(&dir.join("ignored")));
        assert_eq!(contents(&path, Base::Head).unwrap().unwrap(), b"old\n");
        assert_eq!(contents(&path, Base::Index).unwrap().unwrap(), b"index\n");
        #[cfg(windows)]
        {
            // The editor can open either a path from a file picker or the
            // verbatim path returned by std::fs::canonicalize.
            let plain = dunce::simplified(&dir);
            assert_ne!(plain, dir);
            let file = plain.join("doc").join("имя файла.adoc");
            let other = snapshot(file.parent().unwrap()).unwrap();
            assert_eq!(other.root, plain);
            assert_eq!(other.files[&file].staged, Some('M'));
            assert_eq!(contents(&file, Base::Index).unwrap().unwrap(), b"index\n");
            assert_eq!(history(&file).unwrap().len(), 1);
        }
        assert_eq!(fs::read(index).unwrap(), before);
        run(&["commit", "-m", "second"]);
        let versions = history(&path).unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(
            contents(&path, versions[1].base).unwrap().unwrap(),
            b"old\n"
        );
        run(&["mv", "doc/имя файла.adoc", "doc/new.adoc"]);
        assert_eq!(snapshot(&dir).unwrap().renames[&sub.join("new.adoc")], path);
    }
}
