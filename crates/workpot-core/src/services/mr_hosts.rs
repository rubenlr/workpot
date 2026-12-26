//! Finds out which hosts can be asked for MRs, without contacting one.

use crate::domain::Config;
use crate::domain::config::{RemoteHost, RemoteProvider};
use crate::infra::remote_provider::{RemoteApi, RemoteError, Wanted};
use std::collections::BTreeSet;

/// Whether there is a login for a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostLogin {
    Found(RemoteHost),
    /// Without the provider, nobody knows what kind of server it is. It must not be contacted.
    Missing(Option<RemoteProvider>),
    /// No program is there that could have the login.
    CliMissing(Option<RemoteProvider>),
}

/// The hosts of the configured remote sources, in lower case.
pub(crate) fn configured(config: &Config) -> BTreeSet<String> {
    let hosts = config.remotes.iter();
    hosts
        .map(|source| source.effective_host().to_ascii_lowercase())
        .collect()
}

/// Ask the CLIs for a login at `host`, which is in lower case. The name of a host tells nothing
/// about its kind, so for one that is neither public nor configured both are asked.
pub(crate) fn find_login(
    api: &dyn RemoteApi,
    config: &Config,
    host: &str,
    wanted: Wanted<'_>,
) -> Result<HostLogin, RemoteError> {
    let configured = config
        .remotes
        .iter()
        .find(|source| source.effective_host().eq_ignore_ascii_case(host))
        .map(|source| source.provider);
    let known = configured.or_else(|| RemoteProvider::of_public_host(host));
    let providers = match known {
        Some(provider) => vec![provider],
        None => vec![RemoteProvider::Gitlab, RemoteProvider::Github],
    };
    let mut has_cli = false;
    for provider in providers {
        let candidate = RemoteHost {
            provider,
            host: host.to_string(),
        };
        match api.has_login(&candidate, configured.is_some(), wanted) {
            Ok(true) => return Ok(HostLogin::Found(candidate)),
            Ok(false) => has_cli = true,
            Err(RemoteError::CliMissing { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(if has_cli {
        HostLogin::Missing(known)
    } else {
        HostLogin::CliMissing(known)
    })
}
