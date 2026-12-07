use std::io::BufReader;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use super::*;

/// A subprocess keeps each server's environment isolated from parallel tests.
struct StdioServer {
    child: Child,
    messages: Receiver<Message>,
    next_id: i32,
}

impl StdioServer {
    fn start(cwd: &Path, config: &Path, args: &[&str], workspace: Option<&Path>) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_arity"))
            .arg("lsp")
            .args(args)
            .current_dir(cwd)
            .env("ARITY_CONFIG", config)
            .env_remove("ARITY_REMOTE_URL")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn arity lsp");
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = channel();
        std::thread::spawn(move || {
            while let Ok(Some(message)) = Message::read(&mut stdout) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut server = Self {
            child,
            messages,
            next_id: 1,
        };
        server.request(
            "initialize",
            json!({
                "processId": null,
                "rootUri": workspace.map(path_uri),
                "capabilities": {"textDocument": {"diagnostic": {}}},
            }),
        );
        server.notify("initialized", json!({}));
        server
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = RequestId::from(self.next_id);
        self.next_id += 1;
        Message::Request(Request::new(id.clone(), method.to_string(), params))
            .write(self.child.stdin.as_mut().unwrap())
            .expect("write request");
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let message = self
                .messages
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("server response before timeout");
            if let Message::Response(response) = message
                && response.id == id
            {
                return response.response_result.expect("response result");
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        Message::Notification(Notification::new(method.to_string(), params))
            .write(self.child.stdin.as_mut().unwrap())
            .expect("write notification");
    }

    fn open(&mut self, uri: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {"uri": uri, "languageId": "r", "version": 1, "text": text},
            }),
        );
    }

    fn format(&mut self, uri: &str) -> Value {
        self.request(
            "textDocument/formatting",
            json!({
                "textDocument": {"uri": uri},
                "options": {"tabSize": 2, "insertSpaces": true},
            }),
        )
    }

    fn diagnostics(&mut self, uri: &str) -> Value {
        self.request(
            "textDocument/diagnostic",
            json!({"textDocument": {"uri": uri}}),
        )["items"]
            .take()
    }

    fn workspace_symbols(&mut self, query: &str) -> Value {
        self.request("workspace/symbol", json!({"query": query}))
    }
}

impl Drop for StdioServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn env_config_formats_and_reloads_without_a_watcher() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let config = dir.path().join("user.toml");
    std::fs::write(&config, "[format]\nline-width = 30\n").unwrap();
    let uri = path_uri(&project.join("main.R"));
    let source = "x<-foo(alpha,beta,gamma,delta,epsilon,zeta,eta,theta)\n";
    let mut server = StdioServer::start(&project, &config, &[], None);
    server.open(&uri, source);
    let edits = server.format(&uri);
    let narrow = apply_edits(source, edits.as_array().unwrap());
    assert!(narrow.contains("foo(\n"), "{narrow}");

    // A different length invalidates the stamp even on coarse-mtime filesystems.
    std::fs::write(&config, "[format]\nline-width = 100\n").unwrap();
    let edits = server.format(&uri);
    assert_eq!(
        apply_edits(source, edits.as_array().unwrap()),
        "x <- foo(alpha, beta, gamma, delta, epsilon, zeta, eta, theta)\n"
    );

    std::fs::write(project.join("arity.toml"), "[format]\nline-width = 30\n").unwrap();
    let edits = server.format(&uri);
    assert_eq!(apply_edits(source, edits.as_array().unwrap()), narrow);

    std::fs::remove_file(project.join("arity.toml")).unwrap();
    let edits = server.format(&uri);
    assert!(!apply_edits(source, edits.as_array().unwrap()).contains("foo(\n"));
    std::fs::remove_file(&config).unwrap();
    assert!(
        server.format(&uri).is_null(),
        "missing fallback must refuse formatting"
    );
    std::fs::write(&config, "[format]\nline-width = 30\n").unwrap();
    let edits = server.format(&uri);
    assert_eq!(apply_edits(source, edits.as_array().unwrap()), narrow);
}

#[test]
fn env_config_errors_refuse_formatting_and_recover() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let config = dir.path().join("user.toml");
    let uri = path_uri(&dir.path().join("main.R"));
    let mut server = StdioServer::start(dir.path(), &config, &[], None);
    server.open(&uri, "x<-1\n");
    assert!(server.format(&uri).is_null());
    std::fs::write(&config, "[format]\nline-widht = 80\n").unwrap();
    assert!(server.format(&uri).is_null());
    std::fs::write(&config, "").unwrap();
    assert!(server.format(&uri).is_array());
}

#[test]
fn env_config_controls_lint_selection() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let config = dir.path().join("user.toml");
    std::fs::write(&config, "[lint]\nselect = [\"equals-na\"]\n").unwrap();
    let uri = path_uri(&dir.path().join("main.R"));
    let mut server = StdioServer::start(dir.path(), &config, &[], None);
    server.open(&uri, "x == NA\n");
    let diagnostics = server.diagnostics(&uri);
    let items = diagnostics.as_array().unwrap();
    assert_eq!(items.len(), 1, "{diagnostics}");
    assert_eq!(items[0]["code"], "equals-na");
}

#[test]
fn cli_config_overrides_project_and_env_for_formatting_and_lint() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let nested = project.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let other_config = "[format]\nline-width = 100\n[lint]\nselect = []\n";
    std::fs::write(project.join("arity.toml"), other_config).unwrap();
    let env = dir.path().join("env.toml");
    std::fs::write(&env, other_config).unwrap();
    let selected = dir.path().join("override.toml");
    std::fs::write(
        &selected,
        "extend = 'base.toml'\n[lint]\nselect = ['equals-na']\n",
    )
    .unwrap();
    let base = dir.path().join("base.toml");
    std::fs::write(&base, "[format]\nline-width = 30\n").unwrap();

    let mut server = StdioServer::start(&project, &env, &["--config", "../override.toml"], None);
    let uri = path_uri(&nested.join("main.R"));
    let source = "list(alpha,beta,gamma,delta,epsilon,zeta)\n1==NA\n";
    server.open(&uri, source);
    let format =
        |server: &mut StdioServer| apply_edits(source, server.format(&uri).as_array().unwrap());
    assert!(format(&mut server).contains("list(\n"));
    let diagnostics = server.diagnostics(&uri);
    assert_eq!(diagnostics.as_array().unwrap().len(), 1, "{diagnostics}");
    assert_eq!(diagnostics[0]["code"], "equals-na");

    std::fs::write(&base, "[format]\nline-width = 100\n").unwrap();
    assert_eq!(
        format(&mut server),
        "list(alpha, beta, gamma, delta, epsilon, zeta)\n1 == NA\n"
    );
    std::fs::write(&selected, "extend = 'base.toml'\n[lint]\nselect = []\n").unwrap();
    server.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": path_uri(&selected), "type": 2}]}),
    );
    assert_eq!(server.diagnostics(&uri), json!([]));
}

#[test]
fn cli_no_config_ignores_project_and_env_for_formatting_and_lint() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let other_repo = project.join("other-repo");
    std::fs::create_dir_all(other_repo.join(".git")).unwrap();
    let ignored = "[format]\nline-width = 30\n[lint]\nselect = []\n";
    std::fs::write(project.join("arity.toml"), ignored).unwrap();
    let env = dir.path().join("env.toml");
    std::fs::write(&env, ignored).unwrap();

    let mut server = StdioServer::start(&project, &env, &["--no-config"], None);
    let source = "list(alpha,beta,gamma,delta,epsilon,zeta)\n1==NA\n";
    for uri in [
        path_uri(&project.join("main.R")),
        path_uri(&other_repo.join("main.R")),
        "untitled:main.R".to_owned(),
    ] {
        server.open(&uri, source);
        assert_eq!(
            apply_edits(source, server.format(&uri).as_array().unwrap()),
            "list(alpha, beta, gamma, delta, epsilon, zeta)\n1 == NA\n"
        );
        let diagnostics = server.diagnostics(&uri);
        assert!(
            diagnostics
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "equals-na"),
            "{diagnostics}"
        );
    }
}

#[test]
fn cli_config_overrides_workspace_excludes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = "main <- function() 1\n";
    let path = root.join("main.R");
    let uri = path_uri(&path);
    std::fs::write(path, source).unwrap();
    let project_config = root.join("arity.toml");
    std::fs::write(&project_config, "exclude = ['helper.R']\n").unwrap();
    std::fs::write(root.join("helper.R"), "helper <- function() 1\n").unwrap();
    let selected = root.join("override.toml");
    std::fs::write(&selected, "").unwrap();

    // Both the initialize seed and the lazy seed use the
    // invocation's config when they decide which sibling files to load.
    for workspace in [None, Some(root)] {
        for (args, count) in [
            (&[][..], 0),
            (&["--config", "override.toml"][..], 1),
            (&["--no-config"][..], 1),
        ] {
            let mut server = StdioServer::start(root, &project_config, args, workspace);
            server.open(&uri, source);
            server.diagnostics(&uri);
            let symbols = server.workspace_symbols("helper");
            assert_eq!(
                symbols.as_array().unwrap().len(),
                count,
                "{args:?}, {workspace:?}: {symbols}"
            );
        }
    }
}

#[test]
fn cli_config_errors_are_reported_before_starting_the_protocol() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("bad.toml"), "[format]\nline-widht = 80\n").unwrap();
    for path in ["missing.toml", "bad.toml"] {
        let output = Command::new(env!("CARGO_BIN_EXE_arity"))
            .args(["lsp", "--config", path])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(path), "{stderr}");
    }
}
