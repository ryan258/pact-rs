//! Finds checkouts and talks to Git. Reading never writes; pull and push run only from the page.
use std::collections::{HashMap, HashSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{fs, io, thread};

const SKIP: [&str; 11] = [
    "node_modules", "vendor", "bower_components", "venv", "env", "dist", "build", "target",
    "site-packages", "__pycache__", "coverage",
];
const DETAIL_LIMIT: usize = 12;
const READ_TIME: Duration = Duration::from_secs(12);
const CHANGE_TIME: Duration = Duration::from_secs(300);

pub fn home() -> PathBuf {
    std::env::var_os("HOME").expect("HOME is not set").into()
}

pub fn root() -> PathBuf {
    home().join("Projects")
}

pub struct Project {
    pub path: String,
    pub dir: PathBuf,
    pub git: bool,
    pub next: bool,
}

/// Every checkout and every folder with a NEXT.md, plus the folders that could not be opened.
pub fn discover() -> io::Result<(Vec<Project>, Vec<String>)> {
    let root = root();
    fs::read_dir(&root)?;
    let (mut found, mut errors) = (Vec::new(), Vec::new());
    walk(&root, &root, &mut found, &mut errors);
    Ok((found, errors))
}

fn walk(root: &Path, dir: &Path, found: &mut Vec<Project>, errors: &mut Vec<String>) {
    let path = match dir.strip_prefix(root).unwrap_or(dir).to_string_lossy() {
        p if p.is_empty() => ".".to_string(),
        p => p.into_owned(),
    };
    let entries: io::Result<Vec<_>> = fs::read_dir(dir).and_then(|entries| entries.collect());
    let Ok(entries) = entries else { return errors.push(path) };
    let (mut git, mut next, mut children) = (false, false, Vec::new());
    for entry in entries {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        git |= text == ".git";
        next |= text == "NEXT.md";
        let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if folder && !text.starts_with('.') && !SKIP.contains(&&*text) {
            children.push(name);
        }
    }
    next &= !path.starts_with("_archive");
    if git || next {
        found.push(Project { path, dir: dir.into(), git, next });
    }
    children.sort();
    for child in children {
        walk(root, &dir.join(child), found, errors);
    }
}

pub fn checkouts() -> io::Result<Vec<Project>> {
    Ok(discover()?.0.into_iter().filter(|project| project.git).collect())
}

fn run(repo: &Path, args: &[&str], limit: Duration) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    if limit == READ_TIME {
        command.env("GIT_NO_LAZY_FETCH", "1");
    }
    // Nothing may stop to ask a question, because nobody is there to answer it.
    // The separate group lets a merge finish when Control-C closes the page.
    command
        .envs([("GIT_OPTIONAL_LOCKS", "0"), ("GIT_TERMINAL_PROMPT", "0")])
        .envs([("SSH_ASKPASS_REQUIRE", "force"), ("SSH_ASKPASS", "/usr/bin/false")])
        .args(["--no-pager", "-c", "core.fsmonitor=false", "-c", "core.untrackedCache=false", "-C"])
        .arg(repo)
        .args(args)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| format!("Git could not start. {error}"))?;
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let deadline = Instant::now() + limit;
    let rest = || deadline.saturating_duration_since(Instant::now());
    let (Ok(out), Ok(err)) = (out.recv_timeout(rest()), err.recv_timeout(rest())) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Git took too long. Check this project by hand.".into());
    };
    if child.wait().is_ok_and(|status| status.success()) {
        return Ok(out);
    }
    let text = String::from_utf8_lossy(&err);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let reason = lines
        .iter()
        .find(|line| ["error:", "fatal:", "!"].iter().any(|start| line.starts_with(start)))
        .or(lines.last());
    Err(reason.map_or("Git stopped without giving a reason.".into(), |line| line.to_string()))
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = send.send(bytes);
    });
    receive
}

pub fn read(repo: &Path, args: &[&str]) -> Option<String> {
    run(repo, args, READ_TIME).ok().map(|out| String::from_utf8_lossy(&out).into_owned())
}

fn change(repo: &Path, args: &[&str]) -> Option<String> {
    run(repo, args, CHANGE_TIME).err()
}

/// Run work on every item with a few threads, keeping the order.
pub fn each<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let index = next.fetch_add(1, SeqCst);
                        let Some(item) = items.get(index) else { return mine };
                        mine.push((index, work(item)));
                    }
                })
            })
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
    });
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

pub struct Changed {
    pub name: String,
    pub kind: &'static str,
    pub staged: bool,
}

pub struct State {
    pub branch: String,
    pub oid: String,
    upstream: String,
    /// None when the branch has no remote copy to compare with.
    counts: Option<(usize, usize)>,
    pub files: usize,
    conflicts: usize,
    changed: Vec<Changed>,
    /// Changes when any uncommitted file is edited again, even if the count stays the same.
    pub signature: u64,
}

/// One checkout's live state. None means Git could not read it.
pub fn state(repo: &Path) -> Option<State> {
    let status = read(repo, &[
        "-c", "core.quotePath=false", "status", "--porcelain=v2", "--branch", "--untracked-files=all",
        "--ignore-submodules=dirty",
    ])?;
    let head = |key: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix("# ")?.strip_prefix(key));
        line.unwrap_or("").trim().to_string()
    };
    let entries: Vec<&str> =
        status.lines().filter(|line| ["1 ", "2 ", "u ", "? "].iter().any(|kind| line.starts_with(kind))).collect();
    let ab = head("branch.ab ");
    let counts = ab.split_once(' ').and_then(|(ahead, behind)| {
        Some((ahead.trim_start_matches('+').parse().ok()?, behind.trim_start_matches('-').parse().ok()?))
    });
    // ponytail: a Rust upgrade may change this hash, which costs one false "edited again".
    let mut hash = DefaultHasher::new();
    for line in &entries {
        line.hash(&mut hash);
        if let Ok(info) = fs::symlink_metadata(repo.join(changed(line).name)) {
            (info.mtime(), info.mtime_nsec(), info.size()).hash(&mut hash);
        }
    }
    Some(State {
        branch: head("branch.head "),
        oid: head("branch.oid "),
        upstream: head("branch.upstream "),
        counts,
        files: entries.len(),
        conflicts: entries.iter().filter(|line| line.starts_with('u')).count(),
        changed: entries.iter().take(DETAIL_LIMIT).map(|line| changed(line)).collect(),
        signature: hash.finish(),
    })
}

/// Describe one porcelain v2 entry the way a person would.
fn changed(line: &str) -> Changed {
    let kind = line.as_bytes()[0];
    let flags = if kind == b'?' { "" } else { line.get(2..4).unwrap_or("") };
    let fields = match kind { b'1' => 9, b'2' => 10, b'u' => 11, _ => 2 };
    let name = line.splitn(fields, ' ').last().unwrap_or("").split('\t').next().unwrap_or("");
    Changed {
        name: name.into(),
        kind: match kind {
            b'?' => "New",
            _ if flags.contains('A') && kind != b'u' => "New",
            b'u' => "Conflict",
            _ if flags.contains('D') => "Deleted",
            b'2' => "Renamed",
            _ => "Edited",
        },
        staged: matches!(kind, b'1' | b'2') && !flags.starts_with('.'),
    }
}

pub struct Row {
    pub path: String,
    pub index: usize,
    pub branch: String,
    pub oid: String,
    pub files: usize,
    pub conflicts: usize,
    pub changed: Vec<Changed>,
    pub ahead: usize,
    /// None means there is something to pull, but Git cannot count it before fetching.
    pub behind: Option<usize>,
    pub commits: Vec<String>,
    pub remote: &'static str,
}

impl Row {
    pub fn waiting(&self) -> bool {
        self.files > 0 || self.ahead > 0 || self.behind != Some(0) || self.alone()
    }
    pub fn alone(&self) -> bool {
        matches!(self.remote, "none" | "unpublished")
    }
}

#[derive(Clone, Default)]
pub struct Remotes {
    /// Milliseconds since 1970, or None before the first full check.
    pub at: Option<u128>,
    heads: HashMap<String, (String, String)>,
    pub failed: Vec<String>,
}

#[derive(Default)]
pub struct Progress {
    pub operation: Option<&'static str>,
    pub done: usize,
    pub total: usize,
}

static REMOTES: Mutex<Option<Remotes>> = Mutex::new(None);
pub static PROGRESS: Mutex<Progress> = Mutex::new(Progress { operation: None, done: 0, total: 0 });
pub static STOP: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn remotes() -> Remotes {
    REMOTES.lock().unwrap().clone().unwrap_or_default()
}

/// One checkout as the page and `pact-rs git` show it, without using the network.
pub fn row(project: &Project, index: usize, remotes: &Remotes) -> Option<Row> {
    let (repo, state) = (&project.dir, state(&project.dir)?);
    let (mut ahead, mut behind, mut commits, mut remote) = (0, Some(0), Vec::new(), "tracked");
    if state.branch == "(detached)" {
        remote = "detached";
    } else if let Some(counts) = state.counts {
        ahead = counts.0;
        behind = Some(counts.1);
        if ahead > 0 {
            let limit = format!("-{DETAIL_LIMIT}");
            let subjects = read(repo, &["log", &limit, "--format=%s", "@{upstream}..HEAD"]);
            commits = subjects.unwrap_or_default().lines().map(String::from).collect();
        }
        if let Some((upstream, sha)) = remotes.heads.get(&project.path)
            && *upstream == state.upstream && *sha != state.oid
        {
            let missing = read(repo, &["rev-list", "--count", &format!("HEAD..{sha}")]);
            behind = missing.and_then(|text| text.trim().parse().ok()).map(|count: usize| count.max(counts.1));
        }
    } else if read(repo, &["remote"]).is_none_or(|names| names.trim().is_empty()) {
        remote = "none";
    } else if state.oid != "(initial)" {
        remote = "unpublished";
    }
    Some(Row {
        path: project.path.clone(), index, branch: state.branch, oid: state.oid, files: state.files,
        conflicts: state.conflicts, changed: state.changed, ahead, behind, commits, remote,
    })
}

/// Every checkout in order, and the ones Git could not read.
pub fn overview() -> io::Result<(Vec<Row>, Vec<String>)> {
    let remotes = remotes();
    let items: Vec<(usize, Project)> = checkouts()?.into_iter().enumerate().collect();
    let (mut rows, mut unreadable) = (Vec::new(), Vec::new());
    for ((_, project), row) in items.iter().zip(each(&items, |(index, project)| row(project, *index, &remotes))) {
        match row {
            Some(row) => rows.push(row),
            None => unreadable.push(project.path.clone()),
        }
    }
    Ok((rows, unreadable))
}

/// Holds the one allowed action. Dropping it clears the progress, even after a failure.
struct Job;

impl Job {
    fn start(operation: &'static str) -> Result<Job, String> {
        if BUSY.swap(true, SeqCst) {
            return Err("Another Git action is still running. Wait for it to finish, then try again.".into());
        }
        STOP.store(false, SeqCst);
        *PROGRESS.lock().unwrap() = Progress { operation: Some(operation), done: 0, total: 0 };
        Ok(Job)
    }

    /// Run work on every item, counting progress. After a stop, unstarted items are skipped.
    fn each<T: Sync, R: Send>(&self, items: &[T], work: impl Fn(&T) -> Option<R> + Sync) -> Vec<Option<R>> {
        PROGRESS.lock().unwrap().total += items.len();
        each(items, |item| {
            let result = if STOP.load(SeqCst) { None } else { work(item) };
            PROGRESS.lock().unwrap().done += 1;
            result
        })
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        *PROGRESS.lock().unwrap() = Progress::default();
        BUSY.store(false, SeqCst);
    }
}

fn tracked(only: &str) -> Result<Vec<(Project, State)>, String> {
    let projects = checkouts().map_err(|error| error.to_string())?;
    let states = each(&projects, |project| state(&project.dir));
    let pairs = projects.into_iter().zip(states).filter_map(|(project, state)| Some((project, state?)));
    Ok(pairs
        .filter(|(project, state)| state.counts.is_some() && (only.is_empty() || only == project.path))
        .collect())
}

fn upstream(repo: &Path, state: &State) -> Option<(String, String)> {
    let branch = format!("refs/heads/{}", state.branch);
    let names = read(repo, &["for-each-ref", "--format=%(upstream:remotename)%00%(upstream:remoteref)", &branch])?;
    let (name, reference) = names.trim().split_once('\0')?;
    (!name.is_empty() && !reference.is_empty()).then(|| (name.into(), reference.into()))
}

/// Ask each upstream for its newest commit. ls-remote leaves the checkout untouched.
pub fn check_remotes() -> Result<(), String> {
    let job = Job::start("check")?;
    let tracked = tracked("")?;
    let answers = job.each(&tracked, |(project, state)| {
        let sha = upstream(&project.dir, state)
            .and_then(|(name, reference)| read(&project.dir, &["ls-remote", "--", &name, &reference]))
            .and_then(|answer| answer.split_whitespace().next().map(String::from));
        Some(sha)
    });
    let (mut heads, mut failed) = (HashMap::new(), Vec::new());
    for ((project, state), answer) in tracked.iter().zip(answers) {
        match answer {
            Some(Some(sha)) => drop(heads.insert(project.path.clone(), (state.upstream.clone(), sha))),
            Some(None) => failed.push(project.path.clone()),
            None => {} // Skipped by Stop.
        }
    }
    let mut saved = REMOTES.lock().unwrap();
    if STOP.load(SeqCst) {
        // A partial check adds what it learned but does not claim every remote was checked.
        saved.get_or_insert_default().heads.extend(heads);
    } else {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_millis()).ok();
        *saved = Some(Remotes { at, heads, failed });
    }
    Ok(())
}

pub struct Outcome {
    pub action: &'static str,
    pub path: String,
    pub count: Option<usize>,
    pub problem: Option<String>,
}

/// Fetch, then move forward only. Diverged branches and conflicting local edits stay as they are.
fn pull(project: &Project, before: &State) -> Option<Outcome> {
    let repo = &project.dir;
    let outcome = |count, problem| Some(Outcome { action: "pull", path: project.path.clone(), count, problem });
    let Some((name, _)) = upstream(repo, before) else {
        return outcome(None, Some("Git could not find this branch's remote.".into()));
    };
    if let Some(problem) = change(repo, &["fetch", "--quiet", "--no-recurse-submodules", "--", &name]) {
        return outcome(None, Some(problem));
    }
    match state(repo).and_then(|state| state.counts) {
        None => outcome(None, Some("Git could not read this checkout after fetching.".into())),
        Some((_, 0)) => None,
        Some((0, behind)) => {
            outcome(Some(behind), change(repo, &["merge", "--ff-only", "--no-autostash", "--quiet", "@{upstream}"]))
        }
        Some((_, behind)) => {
            outcome(Some(behind), Some("Both sides have new commits. Combine them yourself.".into()))
        }
    }
}

/// Push exactly the commit Ryan confirmed, without force.
fn push(project: &Project, confirmed: &str) -> Option<Outcome> {
    let repo = &project.dir;
    let state = state(repo);
    let count = state.as_ref().and_then(|state| state.counts).map(|counts| counts.0);
    let problem = match state {
        Some(_) if count == Some(0) => return None,
        Some(state) if count.is_some() && state.oid == confirmed => match upstream(repo, &state) {
            None => Some("Git could not find this branch's remote.".into()),
            Some((name, reference)) => {
                let target = format!("{confirmed}:{reference}");
                change(repo, &["push", "--quiet", "--no-follow-tags", "--", &name, &target]).map(|problem| {
                    if problem.ends_with("(fetch first)") || problem.ends_with("(non-fast-forward)") {
                        "The remote has newer commits. Pull first.".into()
                    } else {
                        problem
                    }
                })
            }
        },
        _ => Some("This checkout changed after you confirmed. Review it and push again.".into()),
    };
    Some(Outcome { action: "push", path: project.path.clone(), count, problem })
}

/// Pull every tracked branch, push the confirmed ones, or do both in that order.
pub fn act(operation: &'static str, only: &str, confirmed: &HashMap<&str, &str>) -> Result<Vec<Outcome>, String> {
    let job = Job::start(operation)?;
    let tracked = tracked(only)?;
    let mut results: Vec<Outcome> = Vec::new();
    if operation != "push" {
        results.extend(job.each(&tracked, |(project, state)| pull(project, state)).into_iter().flatten());
    }
    if operation != "pull" {
        // A checkout that could not be pulled needs attention before anything is pushed from it.
        let stuck: HashSet<String> =
            results.iter().filter(|result| result.problem.is_some()).map(|result| result.path.clone()).collect();
        let ready: Vec<(&Project, &str)> = tracked
            .iter()
            .filter(|(project, _)| !stuck.contains(&project.path))
            .filter_map(|(project, _)| Some((project, *confirmed.get(project.path.as_str())?)))
            .collect();
        results.extend(job.each(&ready, |(project, sha)| push(project, sha)).into_iter().flatten());
    }
    Ok(results)
}
