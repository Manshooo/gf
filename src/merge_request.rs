use crate::{
    api::{Api, CreateMr, Id, MergeRequest, Reference},
    git::Repo,
    project::ProjectRef,
};
use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;

#[derive(Clone, Copy, Default, ValueEnum, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Open,
    Closed,
    Merged,
    All,
}

impl State {
    pub fn matches(self, mr: &MergeRequest) -> bool {
        match self {
            Self::Open => mr.status.id == "OPENED",
            Self::Closed => matches!(mr.status.id.as_str(), "CLOSED" | "CANCELED"),
            Self::Merged => mr.status.id == "MERGED",
            Self::All => true,
        }
    }
}

pub fn reference_id(reference: &Option<Reference>) -> Option<&str> {
    reference.as_ref().map(|reference| reference.id.as_str())
}

pub enum CreatePlan {
    Existing(u64),
    Ready(ReadyToCreate),
}

pub struct ReadyToCreate {
    source: String,
    target: String,
    project_id: String,
    head: String,
}

impl ReadyToCreate {
    pub fn head(&self) -> &str {
        &self.head
    }

    pub fn submit(self, api: &Api, project: &ProjectRef, title: &str, body: &str) -> Result<u64> {
        let title = title.trim();
        ensure!(
            !title.is_empty() && !title.chars().any(char::is_control),
            "The title must be a non-empty line of text."
        );
        let input = CreateMr {
            title,
            description: body,
            source_branch: Id { id: &self.source },
            target_branch: Id { id: &self.target },
            source_project: Id {
                id: &self.project_id,
            },
            target_project: Id {
                id: &self.project_id,
            },
            remove_source_branch: false,
        };
        Ok(api.create(project, &input)?.local_id)
    }
}

pub fn plan_creation(
    repo: &Repo,
    project: &ProjectRef,
    api: &Api,
    base: Option<String>,
) -> Result<CreatePlan> {
    let source = repo.branch()?;
    let head = repo.head()?;
    let details = api.project(project)?;
    let target = base
        .or(details.default_branch)
        .filter(|name| !name.trim().is_empty())
        .context("The target branch is empty. Specify a base branch.")?;
    ensure!(
        source != target,
        "Source and target are both '{source}'. Switch branches or specify a different base."
    );

    let existing = api.find_mrs(project, 1, |mr| {
        State::Open.matches(mr)
            && reference_id(&mr.source_branch) == Some(source.as_str())
            && reference_id(&mr.target_branch) == Some(target.as_str())
            && mr
                .source_project
                .as_ref()
                .is_some_and(|source| source.id == details.id)
            && mr
                .target_project
                .as_ref()
                .is_some_and(|target| target.id == details.id)
    })?;
    if let Some(mr) = existing.first() {
        return Ok(CreatePlan::Existing(mr.local_id));
    }

    match api.published_head(project, &source)? {
        None => bail!("Branch '{source}' is missing on origin. Push the branch and retry."),
        Some(published) => ensure!(
            published == head,
            "Branch '{source}' on origin has a different commit. Synchronize it with local HEAD and retry."
        ),
    }
    Ok(CreatePlan::Ready(ReadyToCreate {
        source,
        target,
        head,
        project_id: details.id,
    }))
}
