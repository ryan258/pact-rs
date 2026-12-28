mod git;
mod page;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

const HELP: &str = "\
pact-rs             what changed since your last look, then your next steps
pact-rs closer      where a project is, its Git state and its next step
pact-rs git         checkouts with something to push, pull or commit
pact-rs page        the live Git page in your browser (--no-open prints the address)
";
const FORMAT: &str = "pact-rs 1";

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let result = match words[..] {
        [] => changes(),
        ["git"] => waiting(),
        ["page"] => page::serve(true).map(|()| (String::new(), true)),
        ["page", "--no-open"] => page::serve(false).map(|()| (String::new(), true)),
        ["help" | "-h" | "--help"] => Ok((HELP.into(), true)),
        [first, ..] if first.starts_with('-') => Ok((HELP.into(), false)),
        _ => lookup(&words.join(" ")),
    };
    match result {
        Ok((text, found)) => {
            // One write, so `pact-rs | head` ends quietly.
            let _ = io::stdout().write_all(text.as_bytes());
            if found { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Err(error) => {
            eprintln!("pact-rs could not finish. {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Default, Clone)]
struct Note {
    next: String,
    by: String,
    done: String,
    modified: u64,
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// Read the labelled lines of a NEXT.md. A line runs on until a blank line or a new block.
fn note(dir: &Path) -> io::Result<Note> {
    let path = dir.join("NEXT.md");
    let text = String::from_utf8_lossy(&fs::read(&path)?).into_owned();
    let mut note = Note { modified: seconds(fs::metadata(&path)?.modified()?), ..Note::default() };
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    for (index, line) in lines.iter().enumerate() {
        let plain = line.replace("**", "");
        let Some((label, value)) = plain.split_once(':') else { continue };
        let slot = match label.to_lowercase().as_str() {
            "next" => &mut note.next,
            "by" => &mut note.by,
            "done when" => &mut note.done,
            _ => continue,
        };
        if slot.is_empty() {
            let more = lines[index + 1..]
                .iter()
                .take_while(|line| !line.is_empty() && !["**", "- ", "* ", "#", ">", "|", "```"].iter().any(|start| line.starts_with(start)));
            let parts: Vec<&str> = std::iter::once(value.trim()).chain(more.copied()).collect();
            *slot = tidy(&parts.join(" "));
        }
    }
    Ok(note)
}

/// Drop Markdown marks and link targets, keeping the words.
fn tidy(text: &str) -> String {
    let mut text = text.replace("**", "").replace(['`', '\0'], "");
    while let Some(middle) = text.find("](") {
        let (Some(open), Some(close)) = (text[..middle].rfind('['), text[middle..].find(')')) else { break };
        let words = text[open + 1..middle].to_string();
        text.replace_range(open..=middle + close, &words);
    }
    text.trim().into()
}

fn short(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.into();
    }
    let cut: String = text.chars().take(limit - 1).collect();
    cut.rsplit_once(' ').map_or(cut.as_str(), |(start, _)| start).to_string() + "…"
}

fn count(number: usize, one: &str) -> String {
    format!("{number} {one}{}", if number == 1 { "" } else { "s" })
}

fn ago(then: u64) -> String {
    let passed = seconds(SystemTime::now()).saturating_sub(then) as usize;
    match passed {
        0..60 => "a moment ago".into(),
        60..3600 => count(passed / 60, "minute") + " ago",
        3600..86400 => count(passed / 3600, "hour") + " ago",
        _ => count(passed / 86400, "day") + " ago",
    }
}

fn label(path: &str) -> &str {
    if path == "." { "~/Projects" } else { path }
}

/// What the last look remembers about one project.
#[derive(Clone, Default)]
struct Seen {
    oid: String,
    files: String,
    signature: String,
    next: String,
}

/// The saved look: when it was taken, then five NUL-separated fields per project.
fn load(path: &Path) -> io::Result<Option<(u64, BTreeMap<String, Seen>)>> {
    let text = match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let fields: Vec<&str> = text.split('\0').collect();
    match fields[..] {
        [FORMAT, at, ref rows @ .., "end"] if rows.len() % 5 == 0 && at.parse::<u64>().is_ok() => {
            let seen = rows.chunks(5).map(|row| {
                let [path, oid, files, signature, next] = [0, 1, 2, 3, 4].map(|index| row[index].to_string());
                (path, Seen { oid, files, signature, next })
            });
            Ok(Some((at.parse().unwrap_or(0), seen.collect())))
        }
        _ => Err(io::Error::other(format!("The last look is unreadable. Move it aside to start again: {}", path.display()))),
    }
}

fn save(path: &Path, seen: &BTreeMap<String, Seen>) -> io::Result<()> {
    let mut text = format!("{FORMAT}\0{}\0", seconds(SystemTime::now()));
    for (path, row) in seen {
        for field in [path, &row.oid, &row.files, &row.signature, &row.next] {
            text += field;
            text.push('\0');
        }
    }
    text += "end";
    fs::create_dir_all(path.parent().unwrap())?;
    let draft = path.with_extension(std::process::id().to_string());
    fs::write(&draft, text)?;
    fs::rename(draft, path)
}

fn changes() -> io::Result<(String, bool)> {
    let store = git::home().join(".local/state/pact-rs/last-look");
    let last = load(&store)?;
    let (projects, blocked) = git::discover()?;
    let rows = git::each(&projects, |project| {
        let state = if project.git { git::state(&project.dir) } else { None };
        let note = if project.next { note(&project.dir) } else { Ok(Note::default()) };
        (state, note)
    });
    let old = last.as_ref().map(|(_, seen)| seen);
    let (mut seen, mut notes, mut lines, mut unread) = (BTreeMap::new(), Vec::new(), Vec::new(), Vec::new());
    for (project, (state, note)) in projects.iter().zip(rows) {
        let before = old.and_then(|old| old.get(&project.path));
        let mut now = before.cloned().unwrap_or_default();
        let mut missed = false;
        match state {
            Some(state) => {
                now.oid = state.oid;
                now.files = state.files.to_string();
                now.signature = state.signature.to_string();
            }
            None if project.git => missed = true,
            None => now = Seen { next: now.next, ..Seen::default() },
        }
        match note {
            Ok(note) => {
                now.next = note.next.clone();
                if !note.next.is_empty() {
                    notes.push((project.path.clone(), note));
                }
            }
            Err(_) => missed = true,
        }
        if missed {
            unread.push(project.path.clone());
        }
        // A project never read cleanly has no good record to keep yet.
        if missed && before.is_none() {
            continue;
        }
        if old.is_some() {
            let what = before.map_or(vec!["New here".into()], |before| differences(&project.dir, before, &now));
            if !what.is_empty() {
                lines.push((project.path.clone(), what.join(" · ")));
            }
        }
        seen.insert(project.path.clone(), now);
    }
    for (path, row) in old.into_iter().flatten() {
        if projects.iter().any(|project| project.path == *path) {
            continue;
        }
        if blocked.iter().any(|folder| path == folder || path.starts_with(&format!("{folder}/"))) {
            seen.insert(path.clone(), row.clone());
        } else {
            lines.push((path.clone(), "No longer here".into()));
        }
    }
    unread.extend(blocked);
    save(&store, &seen)?;

    let mut out = String::new();
    match &last {
        None => out += "First look saved. Next time you'll see what changed.\n",
        Some((at, _)) if lines.is_empty() => _ = writeln!(out, "Nothing changed since your last look, {}.", ago(*at)),
        Some((at, _)) => _ = writeln!(out, "Changed since your last look, {}", ago(*at)),
    }
    table(&mut out, &lines);
    // Dated steps first, soonest at the top. Then whatever was touched most recently.
    notes.sort_by_key(|(_, note)| (note.by.is_empty(), note.by.clone(), std::cmp::Reverse(note.modified)));
    if !notes.is_empty() {
        out += "\nNext steps\n";
    }
    let steps: Vec<(String, String)> = notes
        .into_iter()
        .map(|(path, note)| {
            let by = if note.by.is_empty() { String::new() } else { format!("By {}: ", note.by) };
            (path, by + &short(&note.next, 110))
        })
        .collect();
    table(&mut out, &steps);
    if !unread.is_empty() {
        _ = writeln!(out, "\nCould not read: {}. Their last record is kept.", unread.join(", "));
    }
    Ok((out, true))
}

fn table(out: &mut String, lines: &[(String, String)]) {
    let width = lines.iter().map(|(path, _)| label(path).chars().count()).max().unwrap_or(0).min(34);
    for (path, text) in lines {
        _ = writeln!(out, "  {:width$}  {text}", label(path));
    }
}

fn differences(dir: &Path, before: &Seen, now: &Seen) -> Vec<String> {
    let mut what = Vec::new();
    if before.oid != now.oid {
        let subject = git::read(dir, &["log", "-1", "--format=%s"]).unwrap_or_default();
        let forward = git::read(dir, &["merge-base", "--is-ancestor", &before.oid, &now.oid]).is_some();
        let new = git::read(dir, &["rev-list", "--count", &format!("{}..{}", before.oid, now.oid)]);
        let lead = match new.and_then(|text| text.trim().parse().ok()) {
            Some(new) if forward => count(new, "new commit") + ", latest: ",
            _ => "Now on a different commit: ".into(),
        };
        what.push(lead + &short(subject.trim(), 70));
    }
    if before.files != now.files {
        let was = if before.files.is_empty() { "0" } else { &before.files };
        what.push(format!("{} uncommitted, was {was}", if now.files.is_empty() { "0" } else { &now.files }));
    } else if before.signature != now.signature {
        what.push("Uncommitted files edited again".into());
    }
    if before.next != now.next {
        what.push("Next step changed".into());
    }
    what
}

fn lookup(words: &str) -> io::Result<(String, bool)> {
    let words = words.to_lowercase();
    let terms: Vec<&str> = words.split_whitespace().collect();
    if terms.is_empty() {
        return Ok((HELP.into(), false));
    }
    let holds = |text: &str| {
        let text = text.to_lowercase();
        terms.iter().all(|term| text.contains(term))
    };
    let mut found = Vec::new();
    for project in git::discover()?.0 {
        let note = if project.next { note(&project.dir).unwrap_or_default() } else { Note::default() };
        if holds(&format!("{} {}", project.path, note.next)) {
            found.push((project, note));
        }
    }
    if found.is_empty() {
        return Ok((format!("No project or next step matches \"{words}\".\n"), false));
    }
    // Matches by name come before matches by next step.
    found.sort_by_key(|(project, _)| !holds(&project.path));
    let rows = git::each(&found, |(project, _)| {
        let last = git::read(&project.dir, &["log", "-1", "--format=%cr: %s"]);
        (git::row(project, 0, &git::remotes()), last)
    });
    let mut out = String::new();
    for ((project, note), (row, last)) in found.iter().zip(rows) {
        let place = if project.path == "." { "~/Projects".into() } else { format!("~/Projects/{}", project.path) };
        _ = writeln!(out, "{place}");
        match row {
            _ if !project.git => out += "  Not a Git checkout\n",
            None => out += "  Git could not read this checkout\n",
            Some(row) => _ = writeln!(out, "  {}", describe(&row).join(" · ")),
        }
        if let Some(last) = last.filter(|_| project.git) {
            _ = writeln!(out, "  Last commit {}", short(last.trim(), 100));
        }
        for (name, text) in [("Next", &note.next), ("By", &note.by), ("Done when", &note.done)] {
            if !text.is_empty() {
                _ = writeln!(out, "  {name}: {text}");
            }
        }
    }
    Ok((out, true))
}

fn describe(row: &git::Row) -> Vec<String> {
    let mut facts = Vec::new();
    facts.push(if row.remote == "detached" { "Not on a branch".into() } else { format!("On {}", row.branch) });
    if row.ahead > 0 {
        facts.push(format!("{} to push", row.ahead));
    }
    match row.behind {
        Some(0) => {}
        Some(behind) => facts.push(format!("{behind} to pull")),
        None => facts.push("new commits to pull".into()),
    }
    if row.files > 0 {
        facts.push(format!("{} uncommitted", row.files));
    }
    if row.conflicts > 0 {
        facts.push(format!("{} in conflict", row.conflicts));
    }
    match row.remote {
        "none" => facts.push("no remote set up".into()),
        "unpublished" => facts.push("branch not on the remote".into()),
        _ if facts.len() == 1 => facts.push("level".into()),
        _ => {}
    }
    facts
}

fn waiting() -> io::Result<(String, bool)> {
    let (rows, unread) = git::overview()?;
    let busy: Vec<_> = rows.iter().filter(|row| row.ahead > 0 || row.behind != Some(0) || row.files > 0).collect();
    let mut out = String::new();
    if busy.is_empty() {
        _ = writeln!(out, "Nothing to push, pull or commit in {}.", count(rows.len(), "checkout"));
    } else {
        _ = writeln!(out, "{} of {} waiting", busy.len(), count(rows.len(), "checkout"));
    }
    let lines: Vec<(String, String)> = busy.iter().map(|row| (row.path.clone(), describe(row).join(" · "))).collect();
    table(&mut out, &lines);
    let alone: Vec<&str> = rows.iter().filter(|row| row.alone()).map(|row| label(&row.path)).collect();
    if !alone.is_empty() {
        _ = writeln!(out, "\nNo copy on a remote ({}): {}", alone.len(), alone.join(", "));
    }
    if !unread.is_empty() {
        _ = writeln!(out, "\nGit could not read: {}", unread.join(", "));
    }
    out += "\nPull counts are from each checkout's last fetch. `pact-rs page` can check the remotes.\n";
    Ok((out, true))
}
