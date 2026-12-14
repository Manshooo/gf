use crate::project::ProjectRef;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{fmt, fs, io::Read, path::Path, time::Duration};
use ureq::{Agent, http::HeaderValue};
use url::Url;

const CLOUD: &str = "https://api.gitflic.ru";
const PAGE_SIZE: usize = 50;
const MAX_TRACE_BYTES: u64 = 32 * 1024 * 1024;

pub struct Api {
    base: Url,
    agent: Agent,
    authorization: HeaderValue,
}

impl Api {
    pub fn from_user_config() -> Result<Self> {
        let home = std::env::home_dir().context("Unable to determine your home directory.")?;
        Self::cloud(&home)
    }

    #[cfg(test)]
    pub fn mock(base: Url) -> Self {
        Self::new(
            base,
            parse_header("Authorization: token test-fixture").unwrap(),
            false,
        )
    }

    pub fn cloud(home: &Path) -> Result<Self> {
        let contents = fs::read_to_string(home.join(".config/gitflic/api-header"))
            .context("Unable to read ~/.config/gitflic/api-header.")?;
        Ok(Self::new(
            Url::parse(CLOUD)?,
            parse_header(&contents)?,
            true,
        ))
    }

    fn new(base: Url, authorization: HeaderValue, https_only: bool) -> Self {
        let config = Agent::config_builder()
            .https_only(https_only)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)));
        let config = if https_only {
            config
        } else {
            config.proxy(None)
        };
        Self {
            base,
            authorization,
            agent: config.build().into(),
        }
    }

    pub fn project(&self, project: &ProjectRef) -> Result<Project> {
        self.get(project.path(&self.base), "read project")
    }

    pub fn mr(&self, project: &ProjectRef, number: u64) -> Result<MergeRequest> {
        let mut url = self.endpoint(project, "merge-request");
        url.path_segments_mut().unwrap().push(&number.to_string());
        self.get(url, "read merge request")
    }

    pub fn find_mrs(
        &self,
        project: &ProjectRef,
        limit: usize,
        matches: impl FnMut(&MergeRequest) -> bool,
    ) -> Result<Vec<MergeRequest>> {
        let mut url = self.endpoint(project, "merge-request");
        url.path_segments_mut().unwrap().push("list");
        let page_size = limit.clamp(30, PAGE_SIZE);
        self.find(url, "list merge requests", limit, page_size, matches)
    }

    pub(crate) fn find_pipelines(
        &self,
        project: &ProjectRef,
        branch: &str,
        limit: usize,
        matches: impl FnMut(&Pipeline) -> bool,
    ) -> Result<Vec<Pipeline>> {
        let mut url = project.path(&self.base);
        url.path_segments_mut()
            .unwrap()
            .extend(["cicd", "pipeline"]);
        url.query_pairs_mut().append_pair("branch", branch);
        self.find(url, "list CI pipelines", limit, PAGE_SIZE, matches)
    }

    pub(crate) fn pipeline_jobs(&self, project: &ProjectRef, id: u64) -> Result<Vec<Job>> {
        let mut url = project.path(&self.base);
        url.path_segments_mut()
            .unwrap()
            .extend(["cicd", "pipeline", &id.to_string(), "jobs"]);
        self.find(url, "list CI jobs", usize::MAX, PAGE_SIZE, |_| true)
    }

    pub(crate) fn job_trace(&self, project: &ProjectRef, id: u64) -> Result<Vec<u8>> {
        let mut url = project.path(&self.base);
        url.path_segments_mut()
            .unwrap()
            .extend(["cicd", "job", &id.to_string()]);
        let mut artifacts_url = url.clone();
        artifacts_url.path_segments_mut().unwrap().push("artifacts");
        let artifact = self
            .find(artifacts_url, "list CI job artifacts", 1, PAGE_SIZE, |item: &Artifact| {
                item.file_type == "trace"
            })?
            .pop()
            .with_context(|| format!("GitFlic has no trace for job #{id}. It may not have started or the log may have expired."))?;
        url.path_segments_mut()
            .unwrap()
            .extend(["artifact", &artifact.id, "download"]);
        let response = successful_response(
            self.agent
                .get(url.as_str())
                .header("Authorization", self.authorization.clone())
                .call(),
            "download CI job trace",
        );
        let response = match response {
            Err(error)
                if error
                    .downcast_ref::<HttpStatus>()
                    .is_some_and(|status| status.code == 404) =>
            {
                anyhow::bail!(
                    "The trace for job #{id} is unavailable (GitFlic HTTP 404). GitFlic still lists the trace, but the file may have expired."
                );
            }
            other => other?,
        };
        let mut trace = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(MAX_TRACE_BYTES + 1)
            .read_to_end(&mut trace)
            .context("Unable to read the CI job trace.")?;
        ensure!(
            trace.len() as u64 <= MAX_TRACE_BYTES,
            "The CI job trace exceeds the 32 MiB download limit."
        );
        Ok(trace)
    }

    pub fn published_head(&self, project: &ProjectRef, branch: &str) -> Result<Option<String>> {
        let mut url = self.endpoint(project, "branch");
        url.query_pairs_mut().append_pair("name", branch);
        let result = self.find(
            url,
            "find published branch",
            1,
            PAGE_SIZE,
            |item: &Branch| item.name == branch,
        );
        match result {
            Ok(matches) => Ok(matches.into_iter().next().map(|item| item.last_commit.hash)),
            Err(error)
                if error
                    .downcast_ref::<HttpStatus>()
                    .is_some_and(|status| status.code == 404) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn create(&self, project: &ProjectRef, input: &CreateMr<'_>) -> Result<CreatedMr> {
        let url = self.endpoint(project, "merge-request");
        let response = self
            .agent
            .post(url.as_str())
            .header("Authorization", self.authorization.clone())
            .header("Accept", "application/json")
            .send_json(input);
        let result = decode(response, "create merge request");
        match result {
            Err(error)
                if error
                    .downcast_ref::<HttpStatus>()
                    .is_none_or(|status| status.code == 409 || status.code >= 500) =>
            {
                Err(error.context(
                    "Creation could not be confirmed. Check `gf mr list` before retrying.",
                ))
            }
            result => result,
        }
    }

    fn endpoint(&self, project: &ProjectRef, segment: &str) -> Url {
        let mut url = project.path(&self.base);
        url.path_segments_mut().unwrap().push(segment);
        url
    }

    fn find<T: DeserializeOwned>(
        &self,
        url: Url,
        action: &str,
        limit: usize,
        size: usize,
        mut matches: impl FnMut(&T) -> bool,
    ) -> Result<Vec<T>> {
        let mut hits = Vec::new();
        for number in 0_usize.. {
            let mut page_url = url.clone();
            page_url
                .query_pairs_mut()
                .append_pair("page", &number.to_string())
                .append_pair("size", &size.to_string());
            let response: Page<T> = self.get(page_url, action)?;
            ensure!(
                response.page.number == number,
                "GitFlic returned an unexpected page while trying to {action}."
            );
            let entries = match response.embedded {
                Some(embedded) => embedded.entries,
                None if response.page.total_pages == 0 => Vec::new(),
                None => anyhow::bail!("GitFlic omitted the list while trying to {action}."),
            };
            hits.extend(
                entries
                    .into_iter()
                    .filter(&mut matches)
                    .take(limit - hits.len()),
            );
            if hits.len() == limit || number + 1 >= response.page.total_pages {
                break;
            }
        }
        Ok(hits)
    }

    fn get<T: DeserializeOwned>(&self, url: Url, action: &str) -> Result<T> {
        decode(
            self.agent
                .get(url.as_str())
                .header("Authorization", self.authorization.clone())
                .header("Accept", "application/json")
                .call(),
            action,
        )
    }
}

pub(crate) fn parse_header(contents: &str) -> Result<HeaderValue> {
    let contents = contents.trim_start_matches('\u{feff}');
    let mut lines = contents.lines();
    let (_, value) = lines
        .next()
        .and_then(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("Authorization") && lines.next().is_none())
        .context("Expected one Authorization header in ~/.config/gitflic/api-header.")?;
    let value = value.trim_matches([' ', '\t']);
    let token = value.strip_prefix("token ").unwrap_or_default();
    ensure!(
        !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()),
        "Expected Authorization: token <token> in ~/.config/gitflic/api-header."
    );
    let mut value =
        HeaderValue::from_str(value).context("Invalid GitFlic Authorization header.")?;
    value.set_sensitive(true);
    Ok(value)
}

#[derive(Debug)]
struct HttpStatus {
    code: u16,
    action: String,
}

impl fmt::Display for HttpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hint = match self.code {
            300..=399 => " GitFlic redirected the request.",
            401 => " Check the API token in ~/.config/gitflic/api-header.",
            403 => " Check the token's API permissions and your project access.",
            404 => {
                " The resource is unavailable. Check the project, branch or merge request number."
            }
            429 => " The GitFlic API rate limit was reached. Try again later.",
            _ => "",
        };
        write!(
            f,
            "Unable to {} (GitFlic HTTP {}).{hint}",
            self.action, self.code
        )
    }
}

impl std::error::Error for HttpStatus {}

fn successful_response(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    action: &str,
) -> Result<ureq::http::Response<ureq::Body>> {
    let response = response.with_context(|| format!("Unable to {action} via GitFlic."))?;
    let status = response.status();
    if !status.is_success() {
        return Err(HttpStatus {
            code: status.as_u16(),
            action: action.to_owned(),
        }
        .into());
    }
    Ok(response)
}

fn decode<T: DeserializeOwned>(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    action: &str,
) -> Result<T> {
    successful_response(response, action)?
        .body_mut()
        .read_json()
        .map_err(|_| anyhow::anyhow!("GitFlic returned unexpected JSON while trying to {action}."))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub default_branch: Option<String>,
}

#[derive(Deserialize)]
struct Page<T> {
    #[serde(rename = "_embedded")]
    embedded: Option<Embedded<T>>,
    page: PageInfo,
}

#[derive(Deserialize)]
struct Embedded<T> {
    #[serde(
        rename = "mergeRequestModelList",
        alias = "branchList",
        alias = "restPipelineModelList",
        alias = "restPipelineJobModelList",
        alias = "restPipelineJobArtifactModelList"
    )]
    entries: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    number: usize,
    total_pages: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Branch {
    name: String,
    last_commit: Commit,
}

#[derive(Deserialize)]
struct Commit {
    hash: String,
}

#[derive(Serialize)]
pub struct Id<'a> {
    pub id: &'a str,
}

#[derive(Deserialize)]
pub struct Reference {
    pub id: String,
    pub hash: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReference {
    pub id: String,
    pub alias: Option<String>,
    pub owner_alias: Option<String>,
}

#[derive(Deserialize)]
pub struct Author {
    pub username: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeRequest {
    pub local_id: u64,
    pub title: String,
    pub description: Option<String>,
    pub status: Reference,
    pub source_branch: Option<Reference>,
    pub target_branch: Option<Reference>,
    pub source_project: Option<ProjectReference>,
    pub target_project: Option<ProjectReference>,
    pub created_by: Option<Author>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateMr<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub source_branch: Id<'a>,
    pub target_branch: Id<'a>,
    pub source_project: Id<'a>,
    pub target_project: Id<'a>,
    pub remove_source_branch: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedMr {
    pub local_id: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pipeline {
    pub local_id: u64,
    pub status: String,
    pub commit_id: String,
    pub source: String,
    #[serde(rename = "ref")]
    pub branch: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Job {
    pub local_id: u64,
    pub name: String,
    pub stage_name: Option<String>,
    pub status: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Artifact {
    id: String,
    file_type: String,
}
