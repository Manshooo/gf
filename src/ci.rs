use crate::{
    api::{Api, MergeRequest},
    git::Repo,
    project::ProjectRef,
};
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, num::NonZeroU64};

const MR_PATH: &[&str] = &["merge-request"];
const PIPELINE_PATH: &[&str] = &["ci-cd", "pipeline"];
const JOB_PATH: &[&str] = &["ci-cd", "job"];

#[derive(Args, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChecksArgs {
    /// GitFlic merge request URL or MR number in the configured project.
    pub reference: String,
    /// Choose this pipeline if several match the current source commit.
    #[arg(long)]
    pub pipeline: Option<NonZeroU64>,
    /// Include older attempts of retried jobs.
    #[arg(long)]
    #[serde(default)]
    pub all_attempts: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checks {
    pub number: u64,
    pub url: String,
    pub state: String,
    pub head_sha: String,
    pub source_branch: String,
    pub pipeline: Option<PipelineSummary>,
}

#[derive(Serialize)]
pub struct PipelineSummary {
    pub number: u64,
    pub status: String,
    pub url: String,
    pub jobs: Vec<JobSummary>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSummary {
    pub number: u64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    pub latest_attempt: bool,
    pub status: String,
    pub url: String,
}

pub fn checks(repo: &Repo, api: &Api, args: ChecksArgs) -> Result<Checks> {
    let (project, number) = resolve(repo, &args.reference, MR_PATH)?;
    let mr = api.mr(&project, number)?;
    let pipeline_project = pipeline_project(&project, &mr)?;
    let branch = mr
        .source_branch
        .context("GitFlic did not return the MR source branch.")?;
    let head_sha = branch
        .hash
        .as_deref()
        .filter(|hash| !hash.is_empty())
        .context("GitFlic did not return the MR source commit.")?;
    let selected = args.pipeline.map(NonZeroU64::get);
    let limit = if selected.is_some() { 1 } else { 2 };
    let mut candidates = api.find_pipelines(&pipeline_project, &branch.id, limit, |pipeline| {
        pipeline.source == "MERGE_REQUEST_EVENT"
            && pipeline.branch == branch.id
            && pipeline.commit_id == head_sha
            && selected.is_none_or(|id| pipeline.local_id == id)
    })?;
    if let [first, second] = candidates.as_slice() {
        bail!(
            "Multiple merge request pipelines match {head_sha}, including #{} and #{}. Select one with --pipeline (MCP: pipeline).",
            first.local_id,
            second.local_id,
        );
    }
    let pipeline = if let Some(pipeline) = candidates.pop() {
        let number = pipeline.local_id;
        let attempts = api.pipeline_jobs(&pipeline_project, number)?;
        let mut latest_ids = HashMap::new();
        for job in &attempts {
            let key = (job.stage_name.as_deref(), job.name.as_str());
            let latest = latest_ids.entry(key).or_insert(job.local_id);
            *latest = (*latest).max(job.local_id);
        }
        let jobs = attempts
            .iter()
            .filter_map(|job| {
                let latest_attempt =
                    latest_ids[&(job.stage_name.as_deref(), job.name.as_str())] == job.local_id;
                (latest_attempt || args.all_attempts).then(|| JobSummary {
                    number: job.local_id,
                    name: job.name.clone(),
                    stage: job.stage_name.clone(),
                    latest_attempt,
                    status: job.status.clone(),
                    url: pipeline_project.resource_url(JOB_PATH, job.local_id).into(),
                })
            })
            .collect();
        Some(PipelineSummary {
            number,
            status: pipeline.status,
            url: pipeline_project.resource_url(PIPELINE_PATH, number).into(),
            jobs,
        })
    } else {
        ensure!(
            selected.is_none(),
            "The selected pipeline does not match the current merge request source commit."
        );
        None
    };
    Ok(Checks {
        number,
        url: project.mr_url(number).into(),
        state: mr.status.id,
        head_sha: head_sha.to_owned(),
        source_branch: branch.id,
        pipeline,
    })
}

fn pipeline_project(project: &ProjectRef, mr: &MergeRequest) -> Result<ProjectRef> {
    let source = mr
        .source_project
        .as_ref()
        .context("GitFlic did not return the MR source project.")?;
    if mr
        .target_project
        .as_ref()
        .is_some_and(|target| target.id == source.id)
    {
        return Ok(project.clone());
    }
    let owner = source
        .owner_alias
        .as_deref()
        .context("GitFlic did not return the source project owner.")?;
    let alias = source
        .alias
        .as_deref()
        .context("GitFlic did not return the source project alias.")?;
    ProjectRef::from_aliases(owner, alias)
}

fn resolve(repo: &Repo, input: &str, path: &[&str]) -> Result<(ProjectRef, u64)> {
    if let Ok(number) = input.parse::<NonZeroU64>() {
        Ok((repo.project()?, number.get()))
    } else {
        ProjectRef::parse_resource_url(input, path)
    }
}

#[derive(Args, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogsArgs {
    /// GitFlic job URL or job number in the configured project.
    pub reference: String,
    /// Select inclusive 1-based lines as FIRST:LAST.
    #[arg(long, value_name = "FIRST:LAST")]
    pub lines: Option<String>,
    /// Find a case-insensitive literal substring in the selected lines.
    #[arg(long)]
    pub grep: Option<String>,
    /// Include this many lines before and after each match (0–20).
    #[arg(long)]
    pub context: Option<usize>,
    /// Maximum lines to return (1–200, defaults to 40).
    #[arg(long)]
    pub limit: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobLog {
    pub number: u64,
    pub url: String,
    pub total_lines: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_line: Option<usize>,
    pub lines: Vec<LogLine>,
}

#[derive(Serialize)]
pub struct LogLine {
    pub number: usize,
    pub text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

pub fn logs(repo: &Repo, api: &Api, args: LogsArgs) -> Result<JobLog> {
    let selection = LogSelection::new(&args)?;
    let (project, number) = resolve(repo, &args.reference, JOB_PATH)?;
    let mut bytes = api.job_trace(&project, number)?;
    for byte in bytes.iter_mut().filter(|byte| **byte == b'\t') {
        *byte = b' ';
    }
    let trace = strip_ansi_escapes::strip(bytes);
    let trace = String::from_utf8_lossy(&trace);
    let total_lines = trace.lines().count();
    let (lines, next_line) = selection.select(&trace, total_lines);
    Ok(JobLog {
        number,
        url: project.resource_url(JOB_PATH, number).into(),
        total_lines,
        next_line,
        lines,
    })
}

struct LogSelection {
    range: Option<(usize, usize)>,
    needle: Option<String>,
    context: usize,
    limit: usize,
}

impl LogSelection {
    fn new(args: &LogsArgs) -> Result<Self> {
        let range = args.lines.as_deref().map(parse_line_range).transpose()?;
        let limit = args.limit.unwrap_or(40);
        let context = args.context.unwrap_or(0);
        ensure!(
            (1..=200).contains(&limit),
            "The log limit must be between 1 and 200."
        );
        ensure!(context <= 20, "The log context must be between 0 and 20.");
        ensure!(
            args.context.is_none() || args.grep.is_some(),
            "Log context requires a search term."
        );
        ensure!(
            args.grep
                .as_ref()
                .is_none_or(|grep| !grep.trim().is_empty()),
            "The log search term must not be empty."
        );
        Ok(Self {
            range,
            needle: args.grep.as_ref().map(|grep| grep.to_lowercase()),
            context,
            limit,
        })
    }

    fn select(&self, trace: &str, total: usize) -> (Vec<LogLine>, Option<usize>) {
        if self.range.is_none() && self.needle.is_none() {
            let tail = (1..=total).rev().zip(trace.lines().rev());
            let (mut lines, _) = bounded_lines(tail, self.limit);
            lines.reverse();
            return (lines, None);
        }
        let (first, last) = self.range.unwrap_or((1, total));
        let lines = (1..=total).zip(trace.lines()).take(last).skip(first - 1);
        let Some(needle) = &self.needle else {
            return bounded_lines(lines, self.limit);
        };
        let mut matches = lines
            .clone()
            .filter_map(|(number, text)| text.to_lowercase().contains(needle).then_some(number))
            .peekable();
        let mut previous = None;
        let selection = lines.filter(|(number, _)| {
            if matches.peek() == Some(number) {
                previous = matches.next();
            }
            previous.is_some_and(|hit| number - hit <= self.context)
                || matches
                    .peek()
                    .is_some_and(|hit| hit - number <= self.context)
        });
        bounded_lines(selection, self.limit)
    }
}

fn bounded_lines<'a>(
    lines: impl Iterator<Item = (usize, &'a str)>,
    limit: usize,
) -> (Vec<LogLine>, Option<usize>) {
    const MAX_LINE_CHARS: usize = 500;
    const MAX_OUTPUT_CHARS: usize = 12_000;
    let mut selected = Vec::new();
    let mut output_chars = 0;
    for (number, text) in lines {
        if selected.len() == limit {
            return (selected, Some(number));
        }
        let mut chars = text.chars().filter(|c| !c.is_control());
        let text: String = chars.by_ref().take(MAX_LINE_CHARS).collect();
        let length = text.chars().count();
        if output_chars + length > MAX_OUTPUT_CHARS {
            return (selected, Some(number));
        }
        output_chars += length;
        selected.push(LogLine {
            number,
            text,
            truncated: chars.next().is_some(),
        });
    }
    (selected, None)
}

fn parse_line_range(value: &str) -> Result<(usize, usize)> {
    let (first, last) = value
        .split_once(':')
        .context("Use FIRST:LAST for the log line range.")?;
    let first = first.parse::<usize>().context("Invalid first log line.")?;
    let last = last.parse::<usize>().context("Invalid last log line.")?;
    ensure!(
        first > 0 && last >= first,
        "Log line ranges are 1-based and must be in ascending order."
    );
    Ok((first, last))
}
