use super::*;
use crate::api;
use serde_json::{Value, json};
use std::{path::Path, thread, time::Duration};
use tempfile::TempDir;
use tiny_http::{Header, Method, Request, Response, Server};
use url::Url;

const PROJECT: &str = "/project/team/demo";
const LIST: &str = "/project/team/demo/merge-request/list";
const CREATE: &str = "/project/team/demo/merge-request";
const PROJECT_ID: &str = "b55dab83-663d-4c55-8e6c-557bb3ac6526";
const SOURCE: &str = "feature/a+b";
const BRANCH_QUERY: &str = "/project/team/demo/branch?name=feature%2Fa%2Bb&page=0&size=50";

#[test]
fn recognizes_cloud_origins_without_exposing_credentials() {
    for remote in [
        "git@gitflic.ru:team/demo.git",
        "ssh://git@gitflic.ru:22/team/demo.git",
        "https://gitflic.ru/project/team/demo.git",
        "https://someone:fixture@gitflic.ru/project/team/demo.git",
    ] {
        let project = remote.parse::<ProjectRef>().unwrap();
        assert_eq!(project.owner, "team");
        assert_eq!(project.alias, "demo");
        assert_eq!(
            project.mr_url(9).as_str(),
            "https://gitflic.ru/project/team/demo/merge-request/9"
        );
    }
    let project: ProjectRef = "https://gitflic.ru/project/team/proj-%D1%84.git"
        .parse()
        .unwrap();
    assert_eq!(project.alias, "proj-ф");
    for remote in [
        "https://fixture@gitflic.ru.evil.test/project/team/demo.git",
        "git@other.test:team/demo.git",
        "http://gitflic.ru/project/team/demo.git",
        "https://gitflic.ru/project/team/demo%2Fother.git",
        "https://gitflic.ru/project/team/demo.git?bad",
        "../local.git",
    ] {
        assert!(
            !remote
                .parse::<ProjectRef>()
                .unwrap_err()
                .to_string()
                .contains("fixture")
        );
    }
}

#[test]
fn parses_single_header_with_windows_line_endings_and_hides_value() {
    let parsed = api::parse_header("\u{feff}Authorization: token fixture\r\n").unwrap();
    assert_eq!(parsed.to_str().unwrap(), "token fixture");
    assert!(parsed.is_sensitive());
    for value in [
        "Authorization: token fixture\nX: no",
        "Authorization: token ",
        "Authorization: Basic fixture",
    ] {
        let err = api::parse_header(value).unwrap_err();
        assert!(!format!("{err:#}").contains("fixture"));
    }
}

#[test]
fn checks_project_access_and_views_by_local_number() {
    let temp = repository();
    with_server(
        |server| {
            respond(receive(&server, Method::Get, PROJECT), 200, project());
            respond(
                receive(&server, Method::Get, &format!("{CREATE}/9")),
                200,
                mr(9, "OPENED", PROJECT_ID),
            );
        },
        |api| {
            let output = invoke(&temp, api, &["project", "check"]).unwrap();
            assert_eq!(
                output,
                "API access OK for team/demo\nDefault branch\tmain\n"
            );
            let output = invoke(&temp, api, &["mr", "view", "9"]).unwrap();
            assert!(output.contains("!9 Add changes\n"));
            assert!(output.contains("Author\tdeveloper\n"));
            assert!(output.contains("Description text\n"));
            assert!(output.ends_with("https://gitflic.ru/project/team/demo/merge-request/9\n"));
        },
    );
}

#[test]
fn list_paginates_until_it_has_enough_matching_requests() {
    let temp = repository();
    with_server(
        |server| {
            respond(
                receive(&server, Method::Get, &format!("{LIST}?page=0&size=30")),
                200,
                page(
                    "mergeRequestModelList",
                    0,
                    3,
                    vec![mr(1, "MERGED", PROJECT_ID)],
                ),
            );
            respond(
                receive(&server, Method::Get, &format!("{LIST}?page=1&size=30")),
                200,
                page(
                    "mergeRequestModelList",
                    1,
                    3,
                    vec![mr(2, "OPENED", PROJECT_ID), mr(3, "OPENED", PROJECT_ID)],
                ),
            );
        },
        |api| {
            let output = invoke(&temp, api, &["mr", "list", "--limit", "1"]).unwrap();
            assert_eq!(output, "!2\tOPENED\tAdd changes\tfeature/a+b -> main\n");
        },
    );
}

#[test]
fn returns_existing_request_on_later_page_and_ignores_forks_and_closed_requests() {
    let temp = repository();
    with_server(
        |server| {
            respond(receive(&server, Method::Get, PROJECT), 200, project());
            respond(
                receive(&server, Method::Get, &format!("{LIST}?page=0&size=30")),
                200,
                page(
                    "mergeRequestModelList",
                    0,
                    2,
                    vec![
                        mr(1, "OPENED", "another-project"),
                        mr(2, "CLOSED", PROJECT_ID),
                    ],
                ),
            );
            respond(
                receive(&server, Method::Get, &format!("{LIST}?page=1&size=30")),
                200,
                page(
                    "mergeRequestModelList",
                    1,
                    2,
                    vec![mr(9, "OPENED", PROJECT_ID)],
                ),
            );
        },
        |api| {
            let output = invoke(&temp, api, &["mr", "create", "-t", "New request"]).unwrap();
            assert_eq!(
                output,
                "Merge request !9 already exists.\nhttps://gitflic.ru/project/team/demo/merge-request/9\n"
            );
        },
    );
}

#[test]
fn creates_with_published_head_project_ids_and_keep_branch() {
    let temp = repository();
    let head = Repo(temp.path().to_owned()).head().unwrap();
    with_server(
        move |server| {
            start_create(&server);
            branch_response(&server, &head);
            let mut request = receive(&server, Method::Post, CREATE);
            let data: Value = serde_json::from_reader(request.as_reader()).unwrap();
            assert_eq!(
                data,
                json!({
                    "title": "New request", "description": "line one\nline two",
                    "sourceBranch": {"id": SOURCE}, "targetBranch": {"id": "main"},
                    "sourceProject": {"id": PROJECT_ID}, "targetProject": {"id": PROJECT_ID},
                    "removeSourceBranch": false,
                })
            );
            respond(request, 200, json!({"localId": 10}));
        },
        |api| {
            let output = invoke(
                &temp,
                api,
                &[
                    "mr",
                    "create",
                    "-t",
                    "New request",
                    "-b",
                    "line one\nline two",
                ],
            )
            .unwrap();
            assert_eq!(
                output,
                "https://gitflic.ru/project/team/demo/merge-request/10\n"
            );
        },
    );
}

#[test]
fn requires_branch_to_be_published_and_current() {
    let temp = repository();
    for missing in [true, false] {
        with_server(
            move |server| {
                start_create(&server);
                if missing {
                    respond(receive(&server, Method::Get, BRANCH_QUERY), 404, json!({}));
                } else {
                    branch_response(&server, "0000000000000000000000000000000000001234");
                }
            },
            |api| {
                let error =
                    invoke(&temp, api, &["mr", "create", "--title", "New request"]).unwrap_err();
                let expected = if missing {
                    "missing on origin"
                } else {
                    "different commit"
                };
                assert!(error.to_string().contains(expected));
            },
        );
    }
}

#[test]
fn accepts_base_override_and_treats_ambiguous_post_response_as_failure() {
    let temp = repository();
    let head = Repo(temp.path().to_owned()).head().unwrap();
    with_server(
        move |server| {
            start_create(&server);
            branch_response(&server, &head);
            let mut request = receive(&server, Method::Post, CREATE);
            let data: Value = serde_json::from_reader(request.as_reader()).unwrap();
            assert_eq!(data["targetBranch"]["id"], "release/old");
            respond(request, 503, json!({"message": "token test-fixture"}));
        },
        |api| {
            let error = invoke(
                &temp,
                api,
                &["mr", "create", "-t", "New request", "-B", "release/old"],
            )
            .unwrap_err();
            let message = format!("{error:#}");
            assert!(message.contains("Check `gf mr list` before retrying"));
            assert!(message.contains("HTTP 503"));
            assert!(!message.contains("test-fixture"));
        },
    );
}

#[test]
fn reports_permission_errors_and_does_not_follow_redirects() {
    let temp = repository();
    for status in [302, 401, 403] {
        with_server(
            move |server| {
                receive(&server, Method::Get, PROJECT)
                    .respond(
                        Response::from_string("token test-fixture")
                            .with_status_code(status)
                            .with_header(header("Location", "/unexpected")),
                    )
                    .unwrap();
            },
            |api| {
                let error = invoke(&temp, api, &["project", "check"]).unwrap_err();
                let message = format!("{error:#}");
                assert!(message.contains(&format!("HTTP {status}")));
                assert!(!message.contains("test-fixture"));
            },
        );
    }
}

fn with_server(serve: impl FnOnce(Server) + Send + 'static, client: impl FnOnce(&Api)) {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}", server.server_addr())).unwrap();
    let worker = thread::spawn(move || serve(server));
    client(&Api::mock(url));
    worker.join().unwrap();
}

fn receive(server: &Server, method: Method, path: &str) -> Request {
    let request = server
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .expect("expected HTTP request");
    assert_eq!(request.method(), &method);
    assert_eq!(request.url(), path);
    assert!(
        request
            .headers()
            .iter()
            .any(|header| header.field.equiv("Authorization")
                && header.value == "token test-fixture")
    );
    request
}

fn respond(request: Request, status: u16, body: Value) {
    request
        .respond(
            Response::from_string(body.to_string())
                .with_status_code(status)
                .with_header(header("Content-Type", "application/json")),
        )
        .unwrap();
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).unwrap()
}

fn project() -> Value {
    json!({"id": PROJECT_ID, "defaultBranch": "main"})
}

fn page(list: &str, number: usize, total: usize, entries: Vec<Value>) -> Value {
    json!({"_embedded": {list: entries}, "page": {"number": number, "totalPages": total}})
}

fn mr(number: u64, status: &str, source_project: &str) -> Value {
    json!({"localId": number, "title": "Add changes", "description": "Description text",
        "status": {"id": status}, "sourceBranch": {"id": SOURCE}, "targetBranch": {"id": "main"},
        "sourceProject": {"id": source_project}, "targetProject": {"id": PROJECT_ID},
        "createdBy": {"username": "developer"}})
}

fn start_create(server: &Server) {
    respond(receive(server, Method::Get, PROJECT), 200, project());
    respond(
        receive(server, Method::Get, &format!("{LIST}?page=0&size=30")),
        200,
        json!({"page": {"number": 0, "totalPages": 0}}),
    );
}

fn branch_response(server: &Server, head: &str) {
    respond(
        receive(server, Method::Get, BRANCH_QUERY),
        200,
        page(
            "branchList",
            0,
            1,
            vec![json!({"name": SOURCE, "lastCommit": {"hash": head}})],
        ),
    );
}

fn repository() -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    git(temp.path(), &["init", "-q"]);
    git(
        temp.path(),
        &["symbolic-ref", "HEAD", &format!("refs/heads/{SOURCE}")],
    );
    git(
        temp.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "Source commit",
        ],
    );
    git(
        temp.path(),
        &["remote", "add", "origin", "git@gitflic.ru:team/demo.git"],
    );
    temp
}

fn git(path: &Path, arguments: &[&str]) {
    let output = std::process::Command::new("git")
        .current_dir(path)
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn invoke(temp: &TempDir, api: &Api, arguments: &[&str]) -> Result<String> {
    let cli = Cli::try_parse_from(std::iter::once("gf").chain(arguments.iter().copied()))?;
    let repo = Repo(temp.path().to_owned());
    let project = repo.project()?;
    let mut output = Vec::new();
    run(cli.command, &repo, &project, api, &mut output)?;
    Ok(String::from_utf8(output).unwrap())
}
