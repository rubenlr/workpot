use crate::domain::Config;
use crate::error::{Result, WorkpotError};

pub fn list_excludes(config: &Config) -> Vec<String> {
    config.excludes.clone()
}

pub(crate) fn remove_exclude(config: &mut Config, glob: &str) -> Result<()> {
    let before = config.excludes.len();
    config.excludes.retain(|e| e != glob);
    if config.excludes.len() == before {
        return Err(WorkpotError::NotFound(glob.to_string()));
    }
    Ok(())
}
