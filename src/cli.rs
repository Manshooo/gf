use crate::{
    api::{Api, Reference},
    git::Repo,
    merge_request::{CreatePlan, State, plan_creation, reference_id},
    project::ProjectRef,
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use std::{
    env,
    io::{self, IsTerminal, Write},
    num::{NonZeroU64, NonZeroUsize},
    process::ExitCode,
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Work with merge requests
    #[command(subcommand)]
    Mr(MrCommand),
    /// Work with the project selected by origin
    #[command(subcommand)]
    Project(ProjectCommand),
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// Check API access to the project and show its default branch
    Check,
}

#[derive(Subcommand)]
enum MrCommand {
    /// List merge requests
    List {
        /// Filter by state
        #[arg(short, long, value_enum, default_value = "open")]
        state: State,
        /// Maximum number of matching merge requests
        #[arg(short = 'L', long, default_value = "30")]
        limit: NonZeroUsize,
    },
    /// Show a merge request by its project-local number
    View { number: NonZeroU64 },
    /// Create a merge request from the current published branch
    Create(CreateArgs),
}

#[derive(Args)]
struct CreateArgs {
    /// Title for the merge request
    #[arg(short, long)]
    title: Option<String>,
    /// Description for the merge request
    #[arg(short, long)]
    body: Option<String>,
    /// Target branch (defaults to the project's default branch)
    #[arg(short = 'B', long)]
    base: Option<String>,
}

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gf: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn execute(cli: Cli) -> Result<()> {
    let repo = Repo(env::current_dir().context("Unable to determine the current directory.")?);
    let project = repo.project()?;
    let api = Api::from_user_config()?;
    run(cli.command, &repo, &project, &api, &mut io::stdout().lock())
}

fn run(
    command: Command,
    repo: &Repo,
    project: &ProjectRef,
    api: &Api,
    out: &mut impl Write,
) -> Result<()> {
    match command {
        Command::Project(ProjectCommand::Check) => {
            let details = api.project(project)?;
            writeln!(out, "API access OK for {}/{}", project.owner, project.alias)?;
            let default_branch = details.default_branch.as_deref().unwrap_or("(none)");
            writeln!(out, "Default branch\t{}", single_line(default_branch))?;
        }
        Command::Mr(MrCommand::List { state, limit }) => {
            let requests = api.find_mrs(project, limit.get(), |mr| state.matches(mr))?;
            if requests.is_empty() {
                writeln!(out, "No matching merge requests.")?;
            }
            for mr in requests {
                writeln!(
                    out,
                    "!{}\t{}\t{}\t{} -> {}",
                    mr.local_id,
                    single_line(&mr.status.id),
                    single_line(&mr.title),
                    branch_name(&mr.source_branch),
                    branch_name(&mr.target_branch)
                )?;
            }
        }
        Command::Mr(MrCommand::View { number }) => {
            let mr = api.mr(project, number.get())?;
            writeln!(out, "!{} {}", mr.local_id, single_line(&mr.title))?;
            writeln!(out, "State\t{}", single_line(&mr.status.id))?;
            writeln!(
                out,
                "Branches\t{} -> {}",
                branch_name(&mr.source_branch),
                branch_name(&mr.target_branch)
            )?;
            if let Some(author) = mr.created_by.and_then(|author| author.username) {
                writeln!(out, "Author\t{}", single_line(&author))?;
            }
            if let Some(body) = mr.description.filter(|body| !body.is_empty()) {
                let body = body
                    .chars()
                    .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                    .collect::<String>();
                writeln!(out, "\n{body}")?;
            }
            writeln!(out, "\n{}", project.mr_url(mr.local_id))?;
        }
        Command::Mr(MrCommand::Create(args)) => create(repo, project, api, args, out)?,
    }
    Ok(())
}

fn create(
    repo: &Repo,
    project: &ProjectRef,
    api: &Api,
    args: CreateArgs,
    out: &mut impl Write,
) -> Result<()> {
    match plan_creation(repo, project, api, args.base)? {
        CreatePlan::Existing(number) => {
            writeln!(
                out,
                "Merge request !{number} already exists.\n{}",
                project.mr_url(number)
            )?;
        }
        CreatePlan::Ready(plan) => {
            let (title, description) = mr_text(repo, plan.head(), args.title, args.body)?;
            let number = plan.submit(api, project, &title, &description)?;
            writeln!(out, "{}", project.mr_url(number))?;
        }
    }
    Ok(())
}

fn mr_text(
    repo: &Repo,
    head: &str,
    title: Option<String>,
    body: Option<String>,
) -> Result<(String, String)> {
    match title {
        Some(title) => Ok((title, body.unwrap_or_default())),
        None if io::stdin().is_terminal() && io::stderr().is_terminal() => {
            let suggested = repo.commit_title(head)?;
            let title = prompt(&format!("Title [{}]: ", single_line(&suggested)))?;
            let title = if title.is_empty() { suggested } else { title };
            let body = match body {
                Some(body) => body,
                None => prompt("Description (optional): ")?,
            };
            Ok((title, body))
        }
        None => bail!("Pass --title when running without an interactive terminal."),
    }
}

fn prompt(label: &str) -> Result<String> {
    let mut stderr = io::stderr().lock();
    write!(stderr, "{label}")?;
    stderr.flush()?;
    let mut input = String::new();
    ensure!(
        io::stdin().read_line(&mut input)? != 0,
        "Input ended before the merge request was created."
    );
    Ok(input.trim_end_matches(['\n', '\r']).to_owned())
}

fn branch_name(branch: &Option<Reference>) -> String {
    single_line(reference_id(branch).unwrap_or("(unknown)"))
}

fn single_line(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
