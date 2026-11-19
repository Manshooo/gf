use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use std::str::FromStr;
use url::Url;

#[derive(Debug, PartialEq, Eq)]
pub struct ProjectRef {
    pub owner: String,
    pub alias: String,
}

impl ProjectRef {
    pub fn path(&self, base: &Url) -> Url {
        let mut url = base.clone();
        url.path_segments_mut()
            .expect("GitFlic uses a hierarchical URL")
            .pop_if_empty()
            .extend(["project", &self.owner, &self.alias]);
        url
    }

    pub fn mr_url(&self, number: u64) -> Url {
        let mut url = self.path(&Url::parse("https://gitflic.ru").unwrap());
        url.path_segments_mut()
            .unwrap()
            .extend(["merge-request", &number.to_string()]);
        url
    }
}

impl FromStr for ProjectRef {
    type Err = anyhow::Error;

    fn from_str(remote: &str) -> Result<Self> {
        let (path, https) = if remote.contains("://") {
            let url = Url::parse(remote).map_err(|_| anyhow::anyhow!("Invalid origin URL."))?;
            let https = url.scheme() == "https";
            ensure!(
                https || url.scheme() == "ssh",
                "Origin must use SSH or HTTPS."
            );
            ensure!(
                url.host_str()
                    .is_some_and(|host| host.eq_ignore_ascii_case("gitflic.ru")),
                "Origin must be on gitflic.ru."
            );
            ensure!(
                !https || url.port().is_none(),
                "Origin must use the GitFlic Cloud HTTPS port."
            );
            ensure!(
                url.query().is_none() && url.fragment().is_none(),
                "Invalid origin URL."
            );
            (url.path().to_owned(), https)
        } else {
            let (host, path) = remote
                .split_once(':')
                .context("Origin must use SSH or HTTPS.")?;
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            ensure!(
                host.eq_ignore_ascii_case("gitflic.ru"),
                "Origin must be on gitflic.ru."
            );
            (path.to_owned(), false)
        };

        let path = path.trim_matches('/');
        let segments: Vec<_> = path.split('/').collect();
        let (owner, alias) = match segments.as_slice() {
            ["project", owner, alias] if https => (*owner, *alias),
            [owner, alias] => (*owner, *alias),
            _ => bail!("Origin must identify a GitFlic Cloud project as owner/project."),
        };
        let alias = alias.strip_suffix(".git").unwrap_or(alias);
        Ok(Self {
            owner: decode_alias(owner)?,
            alias: decode_alias(alias)?,
        })
    }
}

fn decode_alias(segment: &str) -> Result<String> {
    let alias = percent_decode_str(segment)
        .decode_utf8()
        .context("Invalid GitFlic project path encoding.")?;
    ensure!(
        !alias.is_empty()
            && alias != "."
            && alias != ".."
            && alias
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')),
        "Invalid alias in GitFlic project path."
    );
    Ok(alias.into_owned())
}
