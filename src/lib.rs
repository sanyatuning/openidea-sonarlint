use openidea_plugin::host::{self, Child, Command};
use openidea_plugin::{
    Diagnostic, Error, Event, Invocation, NotificationLevel, Plugin, Position, Project, Range,
    Severity, register_plugin,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const PROGRAM: &str = "sonarlint-ls";
const BUDGET: Duration = Duration::from_secs(50);
const POLL: Duration = Duration::from_millis(200);
const SETTLED: Duration = Duration::from_millis(1500);

pub trait Pipe {
    fn send(&mut self, text: &str) -> Result<(), Error>;
    fn recv(&mut self, wait: Duration) -> Result<String, Error>;
}

pub struct Lsp<P> {
    pipe: P,
    buf: Vec<u8>,
    next_id: i64,
    versions: HashMap<String, i32>,
    pub published: Vec<Value>,
}

impl<P: Pipe> Lsp<P> {
    pub fn start(pipe: P, roots: &[String], deadline: Instant) -> Result<Self, Error> {
        let mut lsp = Lsp {
            pipe,
            buf: Vec::new(),
            next_id: 1,
            versions: HashMap::new(),
            published: Vec::new(),
        };
        let folders: Vec<Value> = roots
            .iter()
            .map(|r| json!({ "uri": uri(r), "name": r.rsplit('/').next().unwrap_or(r) }))
            .collect();
        let params = json!({
            "processId": null,
            "rootUri": roots.first().map(|r| uri(r)),
            "workspaceFolders": folders,
            "capabilities": { "workspace": { "configuration": true, "workspaceFolders": true } },
            "initializationOptions": {
                "productKey": "openidea",
                "productName": "SonarLint OpenIDEA",
                "productVersion": env!("CARGO_PKG_VERSION"),
                "workspaceName": "openidea",
                "showVerboseLogs": false,
                "firstSecretDetected": false,
                "focusOnNewCode": false,
                "automaticAnalysis": true,
                "enableNotebooks": false,
                "additionalAttributes": {},
                "rules": {},
                "connections": { "sonarqube": [], "sonarcloud": [] }
            }
        });
        lsp.request("initialize", params, deadline)?;
        lsp.notify("initialized", json!({}))?;
        Ok(lsp)
    }

    pub fn open(&mut self, path: &str, language: &str, text: &str) -> Result<(), Error> {
        let uri = uri(path);
        match self.versions.get_mut(&uri) {
            Some(version) => {
                *version += 1;
                let params = json!({ "textDocument": { "uri": uri, "version": *version }, "contentChanges": [{ "text": text }] });
                self.notify("textDocument/didChange", params)
            }
            None => {
                self.versions.insert(uri.clone(), 1);
                let params = json!({ "textDocument": { "uri": uri, "languageId": language, "version": 1, "text": text } });
                self.notify("textDocument/didOpen", params)
            }
        }
    }

    pub fn read(&mut self, wait: Duration) -> Result<Option<Value>, Error> {
        loop {
            if let Some(msg) = self.take_message()? {
                self.handle(&msg)?;
                return Ok(Some(msg));
            }
            let chunk = self.pipe.recv(wait)?;
            if chunk.is_empty() {
                return Ok(None);
            }
            self.buf.extend_from_slice(chunk.as_bytes());
        }
    }

    fn request(&mut self, method: &str, params: Value, deadline: Instant) -> Result<Value, Error> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        while Instant::now() < deadline {
            let Some(msg) = self.read(POLL)? else {
                continue;
            };
            if msg.get("method").is_none() && msg["id"] == id {
                return match msg.get("error") {
                    Some(e) => Err(Error::Failed(format!("{PROGRAM} {method}: {e}"))),
                    None => Ok(msg["result"].clone()),
                };
            }
        }
        Err(Error::Failed(format!("{PROGRAM} did not answer {method}")))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), Error> {
        self.write(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    fn write(&mut self, msg: Value) -> Result<(), Error> {
        let body = msg.to_string();
        self.pipe
            .send(&format!("Content-Length: {}\r\n\r\n{body}", body.len()))
    }

    fn take_message(&mut self) -> Result<Option<Value>, Error> {
        let Some(header_end) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            return Ok(None);
        };
        let headers = String::from_utf8_lossy(&self.buf[..header_end]);
        let len = headers
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length:"))
            .and_then(|n| n.trim().parse::<usize>().ok())
            .ok_or_else(|| Error::Failed(format!("{PROGRAM}: bad header {headers:?}")))?;
        let start = header_end + 4;
        if self.buf.len() < start + len {
            return Ok(None);
        }
        let body: Vec<u8> = self.buf.drain(..start + len).skip(start).collect();
        serde_json::from_slice(&body)
            .map(Some)
            .map_err(|e| Error::Failed(format!("{PROGRAM}: {e}")))
    }

    fn handle(&mut self, msg: &Value) -> Result<(), Error> {
        match (msg.get("id"), msg["method"].as_str()) {
            (Some(id), Some(method)) => {
                let result = answer(method, &msg["params"]);
                self.write(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            }
            (None, Some("textDocument/publishDiagnostics")) => {
                self.published.push(msg["params"].clone());
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn answer(method: &str, params: &Value) -> Value {
    match method {
        "workspace/configuration" => {
            Value::Array(vec![
                Value::Null;
                params["items"].as_array().map_or(0, Vec::len)
            ])
        }
        "sonarlint/isOpenInEditor" => json!(true),
        "sonarlint/filterOutExcludedFiles" => params.clone(),
        "sonarlint/listFilesInFolder" => json!({ "foundFiles": [] }),
        "sonarlint/canShowMissingRequirementsNotification" | "sonarlint/hasJoinedIdeLabs" => {
            json!(false)
        }
        _ => Value::Null,
    }
}

// ponytail: fixed extension list; "yaml" and "json" reach SonarLint as no language, so it detects IaC by content. Extend for new analyzers.
pub fn language_id(path: &str) -> Option<&'static str> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if name == "Dockerfile" || name.ends_with(".Dockerfile") {
        return Some("docker");
    }
    Some(match name.rsplit_once('.')?.1 {
        "java" => "java",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "vue" => "vue",
        "py" => "python",
        "php" => "php",
        "go" => "go",
        "html" | "htm" => "html",
        "xml" => "xml",
        "css" | "scss" | "less" => "css",
        "sh" | "bash" => "shellscript",
        "tf" => "terraform",
        "yaml" | "yml" => "yaml",
        "json" => "json",
        _ => return None,
    })
}

// ponytail: Unix paths only; Windows drive letters need a `file:///C:/` form.
pub fn uri(path: &str) -> String {
    let mut out = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn path_of(uri: &str) -> String {
    let s = uri.strip_prefix("file://").unwrap_or(uri).as_bytes();
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let hex = s
            .get(i + 1..i + 3)
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (s[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn diagnostics(lsp: &Value) -> Vec<Diagnostic> {
    let pos = |p: &Value| {
        Position::new(
            p["line"].as_u64().unwrap_or(0) as u32,
            p["character"].as_u64().unwrap_or(0) as u32,
        )
    };
    lsp.as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            let range = Range::new(pos(&d["range"]["start"]), pos(&d["range"]["end"]));
            let severity = match d["severity"].as_u64() {
                Some(1) => Severity::Error,
                Some(2) => Severity::Warning,
                Some(4) => Severity::Hint,
                _ => Severity::Info,
            };
            let diagnostic =
                Diagnostic::new(range, severity, d["message"].as_str().unwrap_or_default());
            match d["code"].as_str() {
                Some(rule) => diagnostic.code(rule),
                None => diagnostic,
            }
        })
        .collect()
}

struct Server(Child);

impl Pipe for Server {
    fn send(&mut self, text: &str) -> Result<(), Error> {
        self.0.write(text)
    }

    fn recv(&mut self, wait: Duration) -> Result<String, Error> {
        let chunk = self.0.wait(wait.as_millis() as u32)?;
        match chunk.status {
            Some(code) if chunk.stdout.is_empty() => {
                let why = chunk.stderr.lines().last().unwrap_or("").to_owned();
                Err(Error::Failed(format!("{PROGRAM} exited ({code}) {why}")))
            }
            _ => Ok(chunk.stdout),
        }
    }
}

#[derive(Default)]
pub struct SonarLint {
    lsp: Option<Lsp<Server>>,
}

fn project_of(path: &str) -> Option<Project> {
    host::projects()
        .ok()?
        .into_iter()
        .filter(|p| {
            p.root().is_ok_and(|r| {
                path.strip_prefix(r.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
            })
        })
        .max_by_key(|p| p.root().map(|r| r.len()).unwrap_or(0))
}

impl SonarLint {
    fn analyze(&mut self, path: &str, language: &str) -> Result<usize, Error> {
        let project = project_of(path)
            .ok_or_else(|| Error::NotFound(format!("{path} is not in an open project")))?;
        let text = project.read_file(path)?;
        let name = path.rsplit('/').next().unwrap_or(path);
        let task = host::begin_task(&format!("SonarLint: {name}"), true);
        let deadline = Instant::now() + BUDGET;
        let result = self.run(&project, path, language, &text, &task, deadline);
        if let Err(Error::Failed(_)) = result {
            self.lsp = None;
        }
        result?.ok_or_else(|| {
            Error::Failed(format!(
                "SonarLint is still analyzing {name}; results appear with the next save"
            ))
        })
    }

    fn run(
        &mut self,
        project: &Project,
        path: &str,
        language: &str,
        text: &str,
        task: &host::Task,
        deadline: Instant,
    ) -> Result<Option<usize>, Error> {
        if self.lsp.is_none() {
            task.report(0, None, Some("starting the language server"));
            let roots: Vec<String> = host::projects()?
                .iter()
                .filter_map(|p| p.root().ok())
                .collect();
            let child = host::start(&Command::new(PROGRAM), Some(project))?;
            self.lsp = Some(Lsp::start(Server(child), &roots, deadline)?);
        }
        let lsp = self.lsp.as_mut().expect("started above");
        lsp.open(path, language, text)?;
        task.report(0, None, Some("analyzing"));
        let mut found = None;
        let mut last = Instant::now();
        while Instant::now() < deadline && !task.is_cancelled() {
            if lsp.read(POLL)?.is_some() {
                last = Instant::now();
            } else if found.is_some() && last.elapsed() > SETTLED {
                break;
            }
            for params in lsp.published.drain(..) {
                let file = path_of(params["uri"].as_str().unwrap_or_default());
                let items = diagnostics(&params["diagnostics"]);
                host::publish_diagnostics(&file, &items)?;
                if file == path {
                    found = Some(items.len());
                }
            }
        }
        Ok(found)
    }
}

impl Plugin for SonarLint {
    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            "analyze" => {
                let path = ctx.editor().ok_or("no file is open")?.path();
                let language =
                    language_id(&path).ok_or("SonarLint does not analyze this kind of file")?;
                Ok(Some(format!("{} issues", self.analyze(&path, language)?)))
            }
            _ => Err(Error::NotFound(format!("command {id}"))),
        }
    }

    fn handle_events(&mut self, events: &[Event], _ctx: &Invocation) {
        let mut paths: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                Event::FileOpened(p) | Event::FileSaved(p) => Some(p.as_str()),
                _ => None,
            })
            .collect();
        paths.sort_unstable();
        paths.dedup();
        for path in paths {
            let Some(language) = language_id(path) else {
                continue;
            };
            match self.analyze(path, language) {
                Ok(_) => {}
                Err(Error::Cancelled) => return,
                Err(e) => {
                    host::notify(NotificationLevel::Warning, "SonarLint", &e.to_string());
                    return;
                }
            }
        }
    }
}

register_plugin!(SonarLint);

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::process::{ChildStdin, Stdio};
    use std::sync::mpsc::{Receiver, channel};

    #[test]
    fn uris_round_trip() {
        let path = "/home/me/my project/ü#1.java";
        assert_eq!(uri(path), "file:///home/me/my%20project/%C3%BC%231.java");
        assert_eq!(path_of(&uri(path)), path);
    }

    #[test]
    fn languages_by_file_name() {
        assert_eq!(language_id("/p/A.java"), Some("java"));
        assert_eq!(language_id("/p/app.tsx"), Some("typescriptreact"));
        assert_eq!(language_id("/p/Dockerfile"), Some("docker"));
        assert_eq!(language_id("/p/README.md"), None);
        assert_eq!(language_id("/p/Makefile"), None);
    }

    #[test]
    fn lsp_diagnostics_convert() {
        let d = diagnostics(&json!([{
            "range": { "start": { "line": 2, "character": 4 }, "end": { "line": 2, "character": 9 } },
            "severity": 2, "code": "java:S106", "message": "Replace this use of System.out by a logger."
        }]));
        assert_eq!(
            d[0].range,
            Range::new(Position::new(2, 4), Position::new(2, 9))
        );
        assert_eq!(
            (d[0].severity, d[0].code.as_deref()),
            (Severity::Warning, Some("java:S106"))
        );
    }

    #[derive(Default)]
    struct Script {
        out: Vec<String>,
        sent: Vec<Value>,
    }

    fn frame(v: Value) -> String {
        let body = v.to_string();
        format!("Content-Length: {}\r\n\r\n{body}", body.len())
    }

    impl Pipe for Script {
        fn send(&mut self, text: &str) -> Result<(), Error> {
            let body = &text[text.find("\r\n\r\n").unwrap() + 4..];
            self.sent.push(serde_json::from_str(body).unwrap());
            Ok(())
        }
        fn recv(&mut self, _: Duration) -> Result<String, Error> {
            Ok(if self.out.is_empty() {
                String::new()
            } else {
                self.out.remove(0)
            })
        }
    }

    #[test]
    fn answers_server_requests_and_keeps_diagnostics() {
        let config = frame(
            json!({ "jsonrpc": "2.0", "id": 7, "method": "workspace/configuration", "params": { "items": [{}, {}] } }),
        );
        let diags = frame(
            json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": "file:///p/A.java", "diagnostics": [] } }),
        );
        let init = frame(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
        let all = format!("{config}{diags}{init}");
        let (a, b) = all.split_at(10);
        let script = Script {
            out: vec![a.into(), b.into()],
            ..Script::default()
        };
        let mut lsp = Lsp::start(
            script,
            &["/p".into()],
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
        let sent = &lsp.pipe.sent;
        assert_eq!(sent[0]["method"], "initialize");
        assert_eq!(
            sent[1],
            json!({ "jsonrpc": "2.0", "id": 7, "result": [null, null] })
        );
        assert_eq!(sent[2]["method"], "initialized");
        assert_eq!(lsp.published[0]["uri"], "file:///p/A.java");
        lsp.open("/p/A.java", "java", "class A {}").unwrap();
        lsp.open("/p/A.java", "java", "class A { }").unwrap();
        let sent = &lsp.pipe.sent;
        assert_eq!(sent[3]["method"], "textDocument/didOpen");
        assert_eq!(sent[4]["method"], "textDocument/didChange");
        assert_eq!(sent[4]["params"]["textDocument"]["version"], 2);
    }

    struct Real {
        stdin: ChildStdin,
        out: Receiver<Vec<u8>>,
    }

    impl Pipe for Real {
        fn send(&mut self, text: &str) -> Result<(), Error> {
            self.stdin
                .write_all(text.as_bytes())
                .map_err(|e| Error::Failed(e.to_string()))
        }
        fn recv(&mut self, wait: Duration) -> Result<String, Error> {
            Ok(self
                .out
                .recv_timeout(wait)
                .map(|b| String::from_utf8(b).unwrap())
                .unwrap_or_default())
        }
    }

    #[test]
    #[ignore]
    fn finds_issues_with_the_real_server() {
        let program = std::env::var("SONARLINT_LS").unwrap_or_else(|_| PROGRAM.into());
        let dir = std::env::temp_dir().join(format!("sonarlint-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.to_str().unwrap().to_owned();
        let mut child = std::process::Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (tx, rx) = channel();
        let mut stdout = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            while let Ok(n @ 1..) = stdout.read(&mut buf) {
                let _ = tx.send(buf[..n].to_vec());
            }
        });
        let pipe = Real {
            stdin: child.stdin.take().unwrap(),
            out: rx,
        };
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut lsp = Lsp::start(pipe, std::slice::from_ref(&root), deadline).unwrap();
        let java = format!("{root}/A.java");
        let py = format!("{root}/a.py");
        let printing =
            "public class A {\n  public void f() {\n    System.out.println(\"x\");\n  }\n}\n";
        let wait_for = |lsp: &mut Lsp<Real>, path: &str, done: &dyn Fn(&[String]) -> bool| loop {
            assert!(Instant::now() < deadline, "no diagnostics for {path}");
            lsp.read(POLL).unwrap();
            for p in lsp
                .published
                .drain(..)
                .filter(|p| path_of(p["uri"].as_str().unwrap()) == path)
            {
                let codes: Vec<String> = diagnostics(&p["diagnostics"])
                    .into_iter()
                    .filter_map(|d| d.code)
                    .collect();
                if done(&codes) {
                    return;
                }
            }
        };
        lsp.open(&java, "java", printing).unwrap();
        wait_for(&mut lsp, &java, &|c| c.iter().any(|c| c == "java:S106"));
        lsp.open(
            &py,
            "python",
            "def f(a):\n    if a == a:\n        return 1\n",
        )
        .unwrap();
        wait_for(&mut lsp, &py, &|c| c.iter().any(|c| c == "python:S1764"));
        lsp.open(
            &java,
            "java",
            &printing.replace("System.out.println(\"x\");", ""),
        )
        .unwrap();
        wait_for(&mut lsp, &java, &|c| !c.iter().any(|c| c == "java:S106"));
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
