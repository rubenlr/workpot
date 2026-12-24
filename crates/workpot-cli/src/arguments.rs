//! Paths and repos as the user typed them. The service does not know the working directory of the
//! command, so relative paths become absolute here.

use anyhow::Context;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use workpot_service::ClientError;
use workpot_service::protocol::{ErrorBody, RepoParams, error_code};

/// A path argument.
pub struct PathArg {
    typed: PathBuf,
    absolute: PathBuf,
}

impl PathArg {
    pub fn new(typed: PathBuf) -> anyhow::Result<Self> {
        let absolute = std::path::absolute(&typed)
            .with_context(|| format!("could not find out where {} is", typed.display()))?;
        Ok(Self { typed, absolute })
    }

    pub fn typed(&self) -> &Path {
        &self.typed
    }

    pub fn absolute(&self) -> &Path {
        &self.absolute
    }

    /// Errors about the argument itself name it as typed. Others name the path that the service
    /// has found, with links resolved.
    pub fn as_typed(&self, error: ClientError) -> ClientError {
        match error {
            ClientError::Service(e) if self.is_about_argument(&e) => {
                let absolute = self.absolute.display().to_string();
                let typed = self.typed.display().to_string();
                ClientError::Service(ErrorBody {
                    message: e.message.replacen(&absolute, &typed, 1),
                    ..e
                })
            }
            other => other,
        }
    }

    fn is_about_argument(&self, error: &ErrorBody) -> bool {
        match error.code.as_str() {
            error_code::INVALID_PATH | error_code::NOT_A_GIT_REPO => true,
            error_code::NOT_FOUND => !self.absolute.exists(),
            _ => false,
        }
    }
}

/// A repo by path, alias, name or remote identifier. Which one it is depends on the catalog, so
/// the service gets the argument as typed and, when it may be a relative path, where that leads.
pub fn repo_argument(typed: &str) -> RepoParams {
    // As the service does.
    let typed = typed.trim();
    let may_be_relative = typed.contains(MAIN_SEPARATOR) && Path::new(typed).is_relative();
    let path = may_be_relative
        .then(|| std::path::absolute(typed))
        .and_then(|path| {
            path.inspect_err(|e| log::warn!("could not find out where {typed} is: {e}"))
                .ok()
        })
        // No catalog path has such a name, and the protocol cannot express it.
        .filter(|path| path.to_str().is_some());
    RepoParams {
        path,
        ..RepoParams::from(typed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here() -> PathBuf {
        std::env::current_dir().expect("working directory")
    }

    fn refused(code: &str, message: String) -> ClientError {
        ClientError::Service(ErrorBody::new(code, message))
    }

    #[test]
    fn only_what_may_be_a_relative_path_is_looked_up_from_here() {
        for (typed, path) in [
            ("group/repo", Some(here().join("group/repo"))),
            ("./repo", Some(here().join("repo"))),
            ("../repo", Some(here().join("../repo"))),
            ("repo", None),
            (".", None),
            ("/srv/repo", None),
            (" ./repo ", Some(here().join("repo"))),
            (" /srv/repo", None),
        ] {
            let params = repo_argument(typed);
            assert_eq!(params.repo, typed.trim());
            assert_eq!(params.path, path, "{typed}");
        }
    }

    #[test]
    fn errors_about_the_argument_name_it_as_typed() {
        let argument = PathArg::new("./missing".into()).expect("argument");
        let absolute = here().join("missing").display().to_string();
        assert_eq!(argument.absolute().display().to_string(), absolute);

        for (code, shown) in [
            (error_code::INVALID_PATH, "./missing"),
            (error_code::NOT_A_GIT_REPO, "./missing"),
            (error_code::NOT_FOUND, "./missing"),
            (error_code::ALREADY_REGISTERED, absolute.as_str()),
        ] {
            let error = argument.as_typed(refused(code, format!("oops: {absolute}: why")));
            assert_eq!(error.to_string(), format!("oops: {shown}: why"), "{code}");
        }
    }

    #[test]
    fn folder_that_exists_but_is_not_in_the_catalog_is_named_as_it_was_found() {
        let argument = PathArg::new("src".into()).expect("argument");
        let found = format!("not found: {}", argument.absolute().display());
        let error = argument.as_typed(refused(error_code::NOT_FOUND, found.clone()));
        assert_eq!(error.to_string(), found);
    }
}
