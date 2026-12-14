use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

#[test]
fn stdio_discovers_read_tools_and_blocks_creation_by_default() {
    let repo = tempfile::tempdir().unwrap();
    let mut server = Server::launch(repo.path(), &[]);
    let tools = server.request(2, "tools/list", json!({}));
    let tools = tools["result"]["tools"].as_array().unwrap();
    let mut names: Vec<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "mr_checks",
            "mr_job_log",
            "mr_list",
            "mr_view",
            "project_check"
        ]
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true)
    );

    let rejected = server.request(
        3,
        "tools/call",
        json!({
            "name": "mr_create", "arguments": {"title": "Fixture"}
        }),
    );
    assert!(rejected.get("error").is_some() || rejected["result"]["isError"] == true);

    let failed = server.request(
        4,
        "tools/call",
        json!({"name": "project_check", "arguments": {}}),
    );
    assert_eq!(failed["result"]["isError"], true);
}

#[test]
fn stdio_advertises_write_only_when_enabled_and_checks_inputs() {
    let repo = tempfile::tempdir().unwrap();
    let mut server = Server::launch(repo.path(), &["--allow-write"]);
    let tools = server.request(2, "tools/list", json!({}));
    let create = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "mr_create")
        .unwrap();
    assert_eq!(create["annotations"]["readOnlyHint"], false);
    assert_eq!(create["inputSchema"]["required"], json!(["title"]));

    let rejected = server.request(
        3,
        "tools/call",
        json!({
            "name": "mr_list", "arguments": {"limit": 101}
        }),
    );
    assert_eq!(rejected["result"]["isError"], true);
    assert_eq!(
        rejected["result"]["content"][0]["text"],
        "limit must be between 1 and 100"
    );
}

struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Server {
    fn launch(repo: &Path, options: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_gf-mcp"))
            .arg("--repo")
            .arg(repo)
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut server = Self {
            child,
            input,
            output,
        };
        let initialized = server.request(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "stdio-test", "version": "1.0.0"}
            }),
        );
        assert_eq!(initialized["result"]["serverInfo"]["name"], "gf-mcp");
        server.send(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}));
        server
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0", "id":id, "method":method,"params":params}));
        let mut line = String::new();
        assert!(
            self.output.read_line(&mut line).unwrap() > 0,
            "MCP server closed stdout"
        );
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], id, "{response}");
        response
    }

    fn send(&mut self, message: Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
