use std::{ffi::OsStr, sync::Arc};

use subtle::ConstantTimeEq;

use super::{ConfigError, PersistenceConfig};

const PASSWORD_BYTES: usize = 64;

/// One immutable credential, shared only by serving tasks.
struct Credential([u8; PASSWORD_BYTES]);

impl Credential {
    #[inline(never)]
    fn matches(&self, candidate: &[u8]) -> bool {
        let Ok(candidate) = <&[u8; PASSWORD_BYTES]>::try_from(candidate) else {
            return false;
        };
        #[cfg(test)]
        COMPARISONS.with(|count| count.set(count.get() + 1));
        bool::from(self.0.as_slice().ct_eq(candidate.as_slice()))
    }
}

#[cfg(test)]
thread_local! {
    static COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Validated startup policy. Cloning shares the credential allocation.
#[derive(Clone, Default)]
pub struct SecurityPolicy(Option<Arc<Credential>>);

impl std::fmt::Debug for SecurityPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecurityPolicy { credential: [redacted] }")
    }
}

impl SecurityPolicy {
    /// Load once in a blocking startup context, before either backend starts.
    /// All security errors deliberately discard filesystem and input details.
    pub fn from_overrides(
        password_file: Option<&OsStr>,
        literal_password: Option<&OsStr>,
        allow_external: Option<&OsStr>,
        persistence: Option<&PersistenceConfig>,
    ) -> Result<Self, ConfigError> {
        if literal_password.is_some() || allow_external.is_some() {
            return Err(ConfigError::InvalidSecurity);
        }
        let Some(path) = password_file else {
            return Ok(Self::default());
        };
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            let credential = file::load(
                std::path::Path::new(path),
                persistence.map(|settings| settings.directory.as_path()),
            )?;
            Ok(Self(Some(Arc::new(credential))))
        }
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        {
            let _ = (path, persistence);
            Err(ConfigError::InvalidSecurity)
        }
    }

    pub(crate) fn required(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn matches(&self, candidate: &[u8]) -> bool {
        self.0
            .as_ref()
            .is_some_and(|secret| secret.matches(candidate))
    }

    #[cfg(test)]
    pub(crate) fn synthetic() -> Self {
        Self(Some(Arc::new(Credential([b'a'; PASSWORD_BYTES]))))
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod file;

#[cfg(test)]
mod tests;
