use anyhow::{Context, Result, ensure};
use clap::Parser;
use gf::{
    api::{Api, MergeRequest},
    git::Repo,
    merge_request::{CreatePlan, State, plan_creation, reference_id},
    project::ProjectRef,
};
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    num::NonZeroU64,
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Parser)]
#[command(
    name = "gf-mcp",
    version,
    about = "GitFlic Cloud MCP server over stdio"
)]
struct Options {
    /// Git working copy whose origin selects the GitFlic Cloud project
    #[arg(long, default_value = ".")]
    repo: PathBuf,
    /// Enable the tool that creates merge requests on GitFlic
    #[arg(long)]
    allow_write: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    /// Filter by state. Defaults to open.
    #[serde(default)]
    state: State,
    /// Maximum matching requests. Defaults to 30.
    #[schemars(range(min = 1, max = 100))]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ViewArgs {
    /// Project-local merge request number.
    number: NonZeroU64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    /// A single-line title for the new merge request.
    title: String,
    /// Optional description in Markdown.
    body: Option<String>,
    /// Target branch. Defaults to the project's default branch.
    base: Option<String>,
}

#[derive(Clone)]
struct GitFlicServer {
    repo: Repo,
    create_lock: Arc<Mutex<()>>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl GitFlicServer {
    fn new(repo: Repo, allow_write: bool) -> Self {
        let mut tool_router = Self::tool_router();
        if !allow_write {
            tool_router.remove_route("mr_create");
        }
        Self {
            repo,
            create_lock: Arc::default(),
            tool_router,
        }
    }

    #[tool(
        description = "Check API access to the configured GitFlic Cloud project and return its default branch.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn project_check(&self) -> CallToolResult {
        self.run(|_, project, api| {
            let details = api.project(project)?;
            Ok(json!({ "project": format!("{}/{}", project.owner, project.alias), "defaultBranch": details.default_branch }))
        }).await
    }

    #[tool(
        description = "List merge requests in the configured GitFlic Cloud project.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn mr_list(&self, Parameters(args): Parameters<ListArgs>) -> CallToolResult {
        let limit = args.limit.unwrap_or(30);
        if !(1..=100).contains(&limit) {
            return tool_error("limit must be between 1 and 100".to_owned());
        }
        self.run(move |_, project, api| {
            let rows = api.find_mrs(project, limit, |mr| args.state.matches(mr))?;
            let requests: Vec<_> = rows.iter().map(|mr| mr_summary(project, mr)).collect();
            Ok(json!({ "mergeRequests": requests }))
        })
        .await
    }

    #[tool(
        description = "View one merge request by its project-local number, including its description.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn mr_view(&self, Parameters(args): Parameters<ViewArgs>) -> CallToolResult {
        self.run(move |_, project, api| {
            let mr = api.mr(project, args.number.get())?;
            let mut result = mr_summary(project, &mr);
            result["description"] = json!(mr.description);
            Ok(result)
        })
        .await
    }

    #[tool(
        description = "Create a GitFlic merge request from the current published branch. Uses the project default branch unless base is supplied. Returns an existing open request for the same branch pair.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = true
        )
    )]
    async fn mr_create(&self, Parameters(args): Parameters<CreateArgs>) -> CallToolResult {
        let lock = Arc::clone(&self.create_lock);
        self.run(move |repo, project, api| {
            let _guard = lock.lock().map_err(|_| anyhow::anyhow!("The merge request operation was interrupted."))?;
            let (number, created) = match plan_creation(repo, project, api, args.base)? {
                CreatePlan::Existing(number) => (number, false),
                CreatePlan::Ready(plan) => (plan.submit(api, project, &args.title, args.body.as_deref().unwrap_or_default())?, true),
            };
            Ok(json!({ "number": number, "created": created, "url": project.mr_url(number).as_str() }))
        }).await
    }

    async fn run(
        &self,
        action: impl FnOnce(&Repo, &ProjectRef, &Api) -> Result<Value> + Send + 'static,
    ) -> CallToolResult {
        let repo = self.repo.clone();
        let result = tokio::task::spawn_blocking(move || {
            let project = repo.project()?;
            let api = Api::from_user_config()?;
            action(&repo, &project, &api)
        })
        .await;
        match result {
            Ok(Ok(value)) => CallToolResult::structured(value),
            Ok(Err(error)) => tool_error(format!("{error:#}")),
            Err(_) => tool_error("The GitFlic operation was interrupted.".to_owned()),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GitFlicServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("gf-mcp", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Operate on the GitFlic Cloud project selected by the local repository's origin.",
            )
    }
}

fn mr_summary(project: &ProjectRef, mr: &MergeRequest) -> Value {
    json!({
        "number": mr.local_id,
        "title": mr.title,
        "state": mr.status.id,
        "sourceBranch": reference_id(&mr.source_branch),
        "targetBranch": reference_id(&mr.target_branch),
        "author": mr.created_by.as_ref().and_then(|author| author.username.as_deref()),
        "url": project.mr_url(mr.local_id).as_str(),
    })
}

fn tool_error(message: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Options::parse();
    let path =
        std::path::absolute(args.repo).context("Unable to resolve the Git working copy path.")?;
    ensure!(
        path.is_dir(),
        "The Git working copy directory does not exist."
    );
    let server = GitFlicServer::new(Repo(path), args.allow_write);
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}
