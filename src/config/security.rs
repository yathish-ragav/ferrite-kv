use std::{ffi::OsStr, net::SocketAddr, sync::Arc};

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
pub struct SecurityPolicy {
    credential: Option<Arc<Credential>>,
    external: bool,
}

pub(super) fn external_opt_in(value: Option<&OsStr>) -> Result<bool, ConfigError> {
    match value.and_then(OsStr::to_str) {
        Some("1") => Ok(true),
        None if value.is_none() => Ok(false),
        _ => Err(ConfigError::InvalidSecurity),
    }
}

pub(super) fn validate_address(address: SocketAddr, external: bool) -> Result<(), ConfigError> {
    if !external {
        return if address.ip().is_loopback() {
            Ok(())
        } else {
            Err(ConfigError::NonLoopbackBindAddress)
        };
    }
    let private = match address {
        SocketAddr::V4(addr) => addr.ip().is_private(),
        SocketAddr::V6(addr) => addr.ip().is_unique_local() && addr.scope_id() == 0,
    };
    if !private || address.port() == 0 {
        return Err(ConfigError::InvalidSecurity);
    }
    Ok(())
}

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
        let external = external_opt_in(allow_external)?;
        if literal_password.is_some() || (external && password_file.is_none()) {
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
            Ok(Self {
                credential: Some(Arc::new(credential)),
                external,
            })
        }
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        {
            let _ = (path, persistence);
            Err(ConfigError::InvalidSecurity)
        }
    }

    pub(crate) fn required(&self) -> bool {
        self.credential.is_some()
    }

    pub(crate) fn matches(&self, candidate: &[u8]) -> bool {
        self.credential
            .as_ref()
            .is_some_and(|secret| secret.matches(candidate))
    }

    pub(crate) fn validate_endpoint(&self, address: SocketAddr) -> Result<(), ConfigError> {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        let verify = exposure::validate_assignment;
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        let verify = |_| Err(ConfigError::InvalidSecurity);
        self.validate_endpoint_with(address, verify)
    }

    fn validate_endpoint_with(
        &self,
        address: SocketAddr,
        verify: impl FnOnce(SocketAddr) -> Result<(), ConfigError>,
    ) -> Result<(), ConfigError> {
        self.validate_endpoint_mode(address)?;
        if self.external {
            verify(address)?;
        }
        Ok(())
    }

    /// Check the immutable policy without repeating interface enumeration for
    /// every accepted stream. Assignment is checked at listener entry.
    pub(crate) fn validate_endpoint_mode(&self, address: SocketAddr) -> Result<(), ConfigError> {
        validate_address(address, self.external)?;
        if self.external && !self.required() {
            return Err(ConfigError::InvalidSecurity);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn synthetic() -> Self {
        Self {
            credential: Some(Arc::new(Credential([b'a'; PASSWORD_BYTES]))),
            external: false,
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod file;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod exposure;

#[cfg(test)]
mod tests;
