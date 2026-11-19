use crate::project::ProjectRef;
use anyhow::{Context, Result, ensure};
use std::{path::PathBuf, process::Command};

#[derive(Clone)]
pub struct Repo(pub PathBuf);

impl Repo {
    pub fn project(&self) -> Result<ProjectRef> {
        self.read(
            &["remote", "get-url", "origin"],
            "Run gf in a Git repository with a GitFlic Cloud origin.",
        )?
        .parse()
    }

    pub fn branch(&self) -> Result<String> {
        let full = self.read(
            &["symbolic-ref", "--quiet", "HEAD"],
            "HEAD is detached. Switch to the source branch first.",
        )?;
        Ok(full
            .strip_prefix("refs/heads/")
            .context("HEAD does not point to a local branch.")?
            .to_owned())
    }

    pub fn head(&self) -> Result<String> {
        self.read(
            &["rev-parse", "--verify", "HEAD"],
            "The branch has no commits.",
        )
    }

    pub fn commit_title(&self, commit: &str) -> Result<String> {
        self.read(
            &["log", "-1", "--format=%s", commit, "--"],
            "Unable to read the source commit title.",
        )
    }

    fn read(&self, args: &[&str], failure: &str) -> Result<String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.0)
            .output()
            .context("Unable to start Git. Make sure git is on PATH.")?;
        ensure!(output.status.success(), "{failure}");
        let value = String::from_utf8(output.stdout).context("Git returned invalid UTF-8.")?;
        Ok(value.trim_end_matches(['\n', '\r']).to_owned())
    }
}
