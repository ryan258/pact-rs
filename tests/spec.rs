//! Runs the real command against throwaway repositories in a temporary home folder.
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// `work` is in ~/Projects. `other` is a second clone, standing in for another computer.
struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Home {
    fn new() -> Home {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("pact-rs-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst));
        let home = Home(std::env::temp_dir().join(name));
        fs::create_dir_all(home.0.join("Projects")).unwrap();
        home.clone_pair("work", "other");
        home
    }
    fn at(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
    fn work(&self) -> PathBuf {
        self.at("Projects/work")
    }
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.test", "-c", "commit.gpgsign=false"])
            .args(["-c", "core.hooksPath=/dev/null", "-c", "push.default=upstream", "-C"])
            .arg(dir)
            .args(args)
            .env("HOME", &self.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn clone_pair(&self, work: &str, other: &str) {
        let remote = self.at(&format!("{work}.git"));
        let remote = remote.to_str().unwrap();
        self.git(&self.0, &["init", "-q", "--bare", "-b", "main", remote]);
        self.git(&self.at("Projects"), &["clone", "-q", remote, work]);
        let dir = self.at("Projects").join(work);
        self.git(&dir, &["checkout", "-q", "-B", "main"]);
        self.commit(&dir, "first");
        self.git(&dir, &["push", "-q", "-u", "origin", "main"]);
        self.git(&self.0, &["clone", "-q", remote, other]);
    }
    fn commit(&self, dir: &Path, name: &str) {
        fs::write(dir.join(name), name).unwrap();
        self.git(dir, &["add", name]);
        self.git(dir, &["commit", "-qm", name]);
    }
    fn elsewhere(&self) {
        self.commit(&self.at("other"), "elsewhere");
        self.git(&self.at("other"), &["push", "-q"]);
    }
    fn head(&self, dir: &str) -> String {
        self.git(&self.at(dir), &["rev-parse", "main"])
    }
    fn run(&self, args: &[&str]) -> (String, bool) {
        let out = Command::new(env!("CARGO_BIN_EXE_pact-rs")).args(args).env("HOME", &self.0).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
        (text, out.status.success())
    }
    fn page(&self) -> Page {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let child = Command::new(env!("CARGO_BIN_EXE_pact-rs"))
            .args(["page", "--no-open"])
            .env("HOME", &self.0)
            .env("PACT_RS_PORT", port.to_string())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut page = Page { child, host: format!("127.0.0.1:{port}"), token: String::new() };
        for _ in 0..100 {
            if TcpStream::connect(&page.host).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let html = page.send("GET /", &[("Host", &page.host)], "");
        let start = html.find("pact-rs-token\" content=\"").unwrap() + 24;
        page.token = html[start..start + 64].into();
        page
    }
}

struct Page {
    child: Child,
    host: String,
    token: String,
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Page {
    fn send(&self, route: &str, headers: &[(&str, &str)], body: &str) -> String {
        let mut stream = TcpStream::connect(&self.host).unwrap();
        let headers: String = headers.iter().map(|(name, value)| format!("{name}: {value}\r\n")).collect();
        write!(stream, "{route} HTTP/1.1\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        text
    }
    fn get(&self, route: &str) -> String {
        self.send(&format!("GET {route}"), &[("Host", &self.host), ("X-Pact-Token", &self.token)], "")
    }
    fn post(&self, route: &str, words: &[&str]) -> String {
        let origin = format!("http://{}", self.host);
        let headers = [("Host", &*self.host), ("X-Pact-Token", &self.token), ("Origin", &origin)];
        self.send(&format!("POST {route}"), &headers, &words.join("\0"))
    }
}

#[test]
fn second_look_reports_only_what_changed() {
    let home = Home::new();
    fs::create_dir(home.at("Projects/idea")).unwrap();
    fs::write(home.at("Projects/idea/NEXT.md"), "**Next:** see [the **map**](a.md)\nthen walk\n**By:** 2027-01-02\n").unwrap();
    let first = home.run(&[]).0;
    assert!(first.contains("First look saved") && first.contains("By 2027-01-02: see the map then walk"), "{first}");
    assert!(home.run(&[]).0.contains("Nothing changed"));
    home.commit(&home.work(), "second");
    fs::write(home.work().join("draft"), "a").unwrap();
    let text = home.run(&[]).0;
    assert!(text.contains("1 new commit, latest: second · 1 uncommitted, was 0"), "{text}");
    fs::write(home.work().join("draft"), "longer").unwrap();
    fs::write(home.at("Projects/idea/NEXT.md"), "**Next:** rest\n").unwrap();
    let text = home.run(&[]).0;
    assert!(text.contains("Uncommitted files edited again") && text.contains("Next step changed"), "{text}");
}

#[test]
fn unreadable_checkout_is_named_and_its_record_kept() {
    let home = Home::new();
    home.run(&[]);
    let (config, aside) = (home.work().join(".git/HEAD"), home.at("HEAD"));
    fs::rename(&config, &aside).unwrap();
    let text = home.run(&[]).0;
    assert!(text.contains("Could not read: work") && !text.contains("No longer here"), "{text}");
    fs::rename(&aside, &config).unwrap();
    assert!(home.run(&[]).0.contains("Nothing changed"));
}

#[test]
fn damaged_last_look_is_left_alone() {
    let home = Home::new();
    home.run(&[]);
    let store = home.at(".local/state/pact-rs/last-look");
    fs::write(&store, "damaged").unwrap();
    assert!(!home.run(&[]).1);
    assert_eq!(fs::read_to_string(&store).unwrap(), "damaged");
}

#[test]
fn lookup_needs_every_word_and_fails_when_nothing_matches() {
    let home = Home::new();
    fs::write(home.work().join("NEXT.md"), "**Next:** Paint the Fence\n").unwrap();
    let (text, found) = home.run(&["WORK", "fence"]);
    assert!(found && text.contains("On main · 1 uncommitted") && text.contains("Next: Paint the Fence"), "{text}");
    assert!(!home.run(&["work", "roof"]).1);
}

#[test]
fn git_lists_waiting_checkouts_only() {
    let home = Home::new();
    home.clone_pair("level", "level-other");
    home.commit(&home.work(), "mine");
    home.elsewhere();
    home.git(&home.work(), &["fetch", "-q"]);
    let text = home.run(&["git"]).0;
    assert!(text.contains("1 of 2 checkouts waiting"), "{text}");
    assert!(text.contains("On main · 1 to push · 1 to pull") && !text.contains("level "), "{text}");
}

#[test]
fn pull_moves_forward_only() {
    let home = Home::new();
    let page = home.page();
    home.elsewhere();
    assert!(page.post("/api/remotes", &[""]).contains("\"behind\":null"));
    fs::write(home.work().join("elsewhere"), "my unsaved work").unwrap();
    let before = home.head("Projects/work");
    assert!(!page.post("/api/git", &["pull", ""]).contains("\"problem\":null"));
    assert_eq!(fs::read_to_string(home.work().join("elsewhere")).unwrap(), "my unsaved work");
    assert_eq!(home.head("Projects/work"), before);
    fs::remove_file(home.work().join("elsewhere")).unwrap();
    assert!(page.post("/api/git", &["pull", "another"]).contains("\"results\":[]"));
    assert!(page.post("/api/git", &["pull", "work"]).contains("\"count\":1,\"problem\":null"));
    assert_eq!(home.head("Projects/work"), home.head("other"));
}

#[test]
fn diverged_work_is_neither_pulled_nor_pushed() {
    let home = Home::new();
    let page = home.page();
    home.elsewhere();
    home.commit(&home.work(), "mine");
    let mine = home.head("Projects/work");
    let push = page.post("/api/git", &["push", "", "work", &mine]);
    assert!(push.contains("The remote has newer commits. Pull first."), "{push}");
    let sync = page.post("/api/git", &["sync", "", "work", &mine]);
    assert!(sync.contains("Both sides have new commits") && !sync.contains("\"action\":\"push\""), "{sync}");
    assert_eq!((home.head("Projects/work"), home.head("work.git")), (mine, home.head("other")));
}

#[test]
fn push_sends_only_what_was_confirmed() {
    let home = Home::new();
    let page = home.page();
    let start = home.head("work.git");
    home.commit(&home.work(), "shown");
    let shown = home.head("Projects/work");
    assert!(page.post("/api/git", &["sync", ""]).contains("\"results\":[]"));
    home.commit(&home.work(), "not shown");
    assert!(page.post("/api/git", &["push", "", "work", &shown]).contains("changed after you confirmed"));
    assert_eq!(home.head("work.git"), start);
    let now = home.head("Projects/work");
    assert!(page.post("/api/git", &["push", "", "work", &now]).contains("\"count\":2,\"problem\":null"));
    assert_eq!(home.head("work.git"), now);
}

#[test]
fn page_refuses_strangers_and_odd_requests() {
    let home = Home::new();
    let page = home.page();
    let ok = |text: String| text.starts_with("HTTP/1.1 200");
    let (host, token) = (page.host.as_str(), page.token.as_str());
    assert!(ok(page.get("/api/git")));
    assert!(!ok(page.send("GET /", &[("Host", "evil.test")], "")));
    assert!(!ok(page.send("GET /api/git", &[("Host", host)], "")));
    assert!(!ok(page.send("POST /api/git", &[("Host", host), ("X-Pact-Token", token)], "pull\0")));
    let evil = [("Host", host), ("X-Pact-Token", token), ("Origin", "http://evil.test")];
    assert!(!ok(page.send("POST /api/git", &evil, "pull\0")));
    for words in [&["destroy", ""][..], &["push", "", "work"], &["push", "", "work", "--force"]] {
        assert!(page.post("/api/git", words).starts_with("HTTP/1.1 400"));
    }
    for path in ["", "..", "work/.git", "/"] {
        assert!(page.post("/api/open", &[path]).starts_with("HTTP/1.1 400"));
    }
}
