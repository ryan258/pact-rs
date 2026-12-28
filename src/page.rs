//! The live Git page. It listens on this Mac only, until Control-C.
use crate::git;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::Ordering::SeqCst;
use std::thread;
use std::time::Duration;

const PAGE: &str = include_str!("page.html");
const TOKEN: &str = "<meta name=\"pact-rs-token\" content=\"\">";
/// The port is fixed so the page remembers its layout and a second run finds the first.
const PORT: u16 = 7228;

pub fn serve(open: bool) -> io::Result<()> {
    let port = std::env::var("PACT_RS_PORT").ok().and_then(|text| text.parse().ok()).unwrap_or(PORT);
    let host = format!("127.0.0.1:{port}");
    let address = format!("http://{host}/");
    let listener = match TcpListener::bind(&host) {
        Ok(listener) => listener,
        Err(_) if already_running(&host) => {
            println!("The Git page is already open: {address}");
            return if open { show(&address) } else { Ok(()) };
        }
        Err(error) => return Err(io::Error::other(format!("Port {port} is not available. {error}"))),
    };
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    println!("Git page: {address}\nPress Control-C to stop.");
    if open && let Err(error) = show(&address) {
        eprintln!("Open the address above yourself. {error}");
    }
    thread::scope(|scope| {
        for stream in listener.incoming().flatten() {
            scope.spawn(|| {
                let _ = answer(stream, &host, &token);
            });
        }
    });
    Ok(())
}

fn show(address: &str) -> io::Result<()> {
    Command::new("/usr/bin/open").arg(address).status().map(drop)
}

fn already_running(host: &str) -> bool {
    let ask = || -> io::Result<String> {
        let mut stream = TcpStream::connect(host)?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        write!(stream, "GET / HTTP/1.1\r\nHost: {host}\r\n\r\n")?;
        let mut text = String::new();
        stream.read_to_string(&mut text)?;
        Ok(text)
    };
    ask().is_ok_and(|text| text.contains("name=\"pact-rs-token\""))
}

struct Request {
    line: String,
    headers: HashMap<String, String>,
    body: String,
}

fn receive(stream: &mut TcpStream) -> io::Result<Request> {
    let bad = || io::Error::other("bad request");
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let (mut bytes, mut part) = (Vec::new(), [0u8; 4096]);
    let split = loop {
        if let Some(at) = bytes.windows(4).position(|four| four == b"\r\n\r\n") {
            break at;
        }
        let size = stream.read(&mut part)?;
        if size == 0 || bytes.len() > 32_000 {
            return Err(bad());
        }
        bytes.extend_from_slice(&part[..size]);
    };
    let head = String::from_utf8_lossy(&bytes[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let line = lines.next().unwrap_or("").to_string();
    let headers: HashMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_lowercase(), value.trim().to_string()))
        .collect();
    let length: usize = headers.get("content-length").map_or(Ok(0), |text| text.parse()).map_err(|_| bad())?;
    if length > 64_000 {
        return Err(bad());
    }
    let mut body = bytes.split_off(split + 4);
    let have = body.len().min(length);
    body.resize(length, 0);
    stream.read_exact(&mut body[have..])?;
    Ok(Request { line, headers, body: String::from_utf8(body).map_err(|_| bad())? })
}

type Reply = Result<String, (u16, String)>;

fn answer(mut stream: TcpStream, host: &str, token: &str) -> io::Result<()> {
    let request = receive(&mut stream)?;
    let route = request.line.rsplit_once(' ').map_or("", |(route, _)| route);
    let header = |name: &str| request.headers.get(name).map_or("", String::as_str);
    let mut kind = "application/json";
    let reply: Reply = if header("host") != host {
        Err((403, "Use the local pact-rs address.".into()))
    } else if route == "GET /" {
        kind = "text/html";
        Ok(PAGE.replace(TOKEN, &TOKEN.replace("content=\"\"", &format!("content=\"{token}\""))))
    } else if header("x-pact-token") != token {
        Err((403, "Open the Git page again.".into()))
    } else if route.starts_with("POST ") && header("origin") != format!("http://{host}") {
        Err((403, "This must come from the Git page.".into()))
    } else {
        // Words arrive NUL-separated. No path or commit can hold a NUL.
        respond(route, &request.body.split('\0').collect::<Vec<_>>())
    };
    let (status, body) = match reply {
        Ok(body) => (200, body),
        Err((status, text)) => (status, format!("{{\"error\":{}}}", quote(&text))),
    };
    write!(
        stream,
        "HTTP/1.1 {status} pact-rs\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body.as_bytes())
}

fn respond(route: &str, words: &[&str]) -> Reply {
    let broken = |error: io::Error| (500, error.to_string());
    match (route, words) {
        ("GET /api/git", _) => overview().map_err(broken),
        ("GET /api/progress", _) => {
            let progress = git::PROGRESS.lock().unwrap();
            let operation = progress.operation.map_or("null".into(), quote);
            Ok(format!("{{\"operation\":{operation},\"done\":{},\"total\":{}}}", progress.done, progress.total))
        }
        ("POST /api/git", [operation, only, push @ ..]) => {
            let operation = ["pull", "push", "sync"].into_iter().find(|name| name == operation);
            let safe = push.len() % 2 == 0
                && push.chunks(2).all(|pair| {
                    (40..=64).contains(&pair[1].len()) && pair[1].bytes().all(|byte| byte.is_ascii_hexdigit())
                });
            let (Some(operation), true) = (operation, safe) else {
                return Err((400, "Invalid Git request.".into()));
            };
            let confirmed = push.chunks(2).map(|pair| (pair[0], pair[1])).collect();
            let results = git::act(operation, only, &confirmed).map_err(|error| (409, error))?;
            finished(&results).map_err(broken)
        }
        ("POST /api/remotes", _) => {
            git::check_remotes().map_err(|error| (409, error))?;
            finished(&[]).map_err(broken)
        }
        ("POST /api/stop-git", _) => {
            git::STOP.store(true, SeqCst);
            Ok("{}".into())
        }
        ("POST /api/open", [path]) => {
            let projects = git::checkouts().map_err(broken)?;
            let project = projects.iter().find(|project| project.path == *path);
            let Some(project) = project else { return Err((400, "That is not one of your checkouts.".into())) };
            Command::new("/usr/bin/open").arg(&project.dir).status().map_err(broken)?;
            Ok("{}".into())
        }
        _ => Err((404, "Unknown request.".into())),
    }
}

fn finished(results: &[git::Outcome]) -> io::Result<String> {
    let stopped = git::STOP.load(SeqCst);
    let results = list(results, |result| {
        format!(
            "{{\"action\":{},\"path\":{},\"count\":{},\"problem\":{}}}",
            quote(result.action),
            quote(&result.path),
            number(result.count),
            result.problem.as_deref().map_or("null".into(), quote)
        )
    });
    Ok(format!("{{\"results\":{results},\"stopped\":{stopped},\"overview\":{}}}", overview()?))
}

fn overview() -> io::Result<String> {
    let (rows, unread) = git::overview()?;
    let remotes = git::remotes();
    let total = rows.len() + unread.len();
    let (waiting, level): (Vec<_>, Vec<_>) = rows.into_iter().partition(git::Row::waiting);
    Ok(format!(
        "{{\"projects\":{},\"level\":{},\"unreadable\":{},\"total\":{total},\"remoteAt\":{},\"remoteFailed\":{}}}",
        list(&waiting, row),
        list(&level, row),
        list(&unread, |path| quote(path)),
        remotes.at.map_or("null".into(), |at| at.to_string()),
        list(&remotes.failed, |path| quote(path)),
    ))
}

fn row(row: &git::Row) -> String {
    let changed = list(&row.changed, |file| {
        format!("{{\"name\":{},\"kind\":{},\"staged\":{}}}", quote(&file.name), quote(file.kind), file.staged)
    });
    format!(
        "{{\"path\":{},\"index\":{},\"branch\":{},\"oid\":{},\"files\":{},\"conflicts\":{},\"changed\":{changed},\
         \"ahead\":{},\"behind\":{},\"commits\":{},\"remote\":{}}}",
        quote(&row.path), row.index, quote(&row.branch), quote(&row.oid), row.files, row.conflicts,
        row.ahead, number(row.behind), list(&row.commits, |text| quote(text)), quote(row.remote)
    )
}

fn number(value: Option<usize>) -> String {
    value.map_or("null".into(), |value| value.to_string())
}

fn list<T>(items: &[T], one: impl Fn(&T) -> String) -> String {
    format!("[{}]", items.iter().map(one).collect::<Vec<_>>().join(","))
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for letter in text.chars() {
        match letter {
            '"' | '\\' => out.extend(['\\', letter]),
            '\0'..' ' => _ = write!(out, "\\u{:04x}", letter as u32),
            _ => out.push(letter),
        }
    }
    out + "\""
}
