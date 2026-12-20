use std::ffi::OsStr;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::sync::Semaphore;

use crate::persistence::Format;
use crate::storage::{MemoryPolicy, ShardCount, StorageError, StorageLimits};

mod security;
pub use security::SecurityPolicy;

/// All three overrides must be supplied together. Keep paths out of diagnostics.
pub struct PersistenceConfig {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) directory: std::path::PathBuf,
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) mode: crate::persistence::owner::OpenMode,
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) policy: crate::persistence::owner::Durability,
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) format: Format,
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) memory: MemoryPolicy,
}

impl PersistenceConfig {
    pub fn from_overrides(
        mode: Option<&OsStr>,
        directory: Option<&OsStr>,
        policy: Option<&OsStr>,
    ) -> Result<Option<Self>, ConfigError> {
        if (mode, directory, policy) == (None, None, None) {
            return Ok(None);
        }
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        return Err(ConfigError::InvalidPersistence);

        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            use crate::persistence::owner::{Durability, OpenMode};
            use std::path::{Component, Path};
            let mode = match mode.and_then(OsStr::to_str) {
                Some("initialize") => OpenMode::Initialize,
                Some("reopen") => OpenMode::Reopen,
                _ => return Err(ConfigError::InvalidPersistence),
            };
            let policy = match policy.and_then(OsStr::to_str) {
                Some("always") => Durability::Always,
                Some("everysec") => Durability::Everysec,
                Some("never") => Durability::Never,
                _ => return Err(ConfigError::InvalidPersistence),
            };
            let directory = directory
                .map(Path::new)
                .ok_or(ConfigError::InvalidPersistence)?;
            if !directory.is_absolute()
                || directory.parent().is_none()
                || directory
                    .components()
                    .any(|part| part == Component::ParentDir)
                || directory.as_os_str().as_encoded_bytes().contains(&0)
            {
                return Err(ConfigError::InvalidPersistence);
            }
            Ok(Some(Self {
                directory: directory.to_owned(),
                mode,
                policy,
                format: Format::V1,
                memory: MemoryPolicy::default(),
            }))
        }
    }
}

/// Validate memory overrides after security preflight. The returned policy
/// is used by memory storage; persistent settings receive the same policy.
pub fn configure_memory(
    ceiling: Option<&OsStr>,
    eviction: Option<&OsStr>,
    format: Option<&OsStr>,
    persistence: Option<&mut PersistenceConfig>,
) -> Result<MemoryPolicy, ConfigError> {
    let invalid = ConfigError::InvalidMemory;
    let ceiling = ceiling
        .map(|raw| {
            let digits = raw.to_str().ok_or(ConfigError::InvalidMemory)?;
            if !matches!(digits.as_bytes().first(), Some(b'1'..=b'9'))
                || !digits.bytes().all(|byte| byte.is_ascii_digit())
            {
                return Err(ConfigError::InvalidMemory);
            }
            digits
                .parse::<usize>()
                .map_err(|_| ConfigError::InvalidMemory)
        })
        .transpose()?;
    let memory = match eviction {
        None => MemoryPolicy::noeviction(ceiling),
        Some(value) if value == "noeviction" => MemoryPolicy::noeviction(ceiling),
        Some(value) if value == "sampled-lru" => {
            MemoryPolicy::sampled_lru(ceiling.ok_or(ConfigError::InvalidMemory)?)
        }
        _ => return Err(invalid),
    }
    .map_err(|_| ConfigError::InvalidMemory)?;
    let selected = match format {
        None => Format::V1,
        Some(value) if value == "1" => Format::V1,
        Some(value) if value == "2" => Format::V2,
        _ => return Err(invalid),
    };
    if (persistence.is_none() && format.is_some())
        || (persistence.is_some() && memory.evicts() && selected != Format::V2)
    {
        return Err(invalid);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Some(settings) = persistence {
        settings.format = selected;
        settings.memory = memory;
    }
    Ok(memory)
}

/// Runtime configuration for the FerriteKV server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// TCP address on which the server listens.
    pub bind_addr: SocketAddr,

    /// Inclusive entry and logical payload limits for the shared database.
    pub storage_limits: StorageLimits,

    /// Validated shard count, fixed when the shared database is created.
    pub storage_shards: ShardCount,

    /// Maximum number of simultaneously active connections.
    pub max_connections: usize,

    /// Maximum time a connection may remain idle.
    pub idle_timeout: Duration,

    /// Maximum time allowed to complete an incoming request frame.
    pub frame_assembly_timeout: Duration,

    /// Maximum time allowed to write one complete response.
    pub response_write_timeout: Duration,

    /// Maximum time allowed for graceful server shutdown.
    pub shutdown_grace_period: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 6379)),
            storage_limits: StorageLimits::default(),
            storage_shards: ShardCount::default(),
            max_connections: 256,
            idle_timeout: Duration::from_secs(300),
            frame_assembly_timeout: Duration::from_secs(15),
            response_write_timeout: Duration::from_secs(15),
            shutdown_grace_period: Duration::from_secs(10),
        }
    }
}

/// Errors produced while validating server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Storage(StorageError),
    InvalidBindAddress,
    NonLoopbackBindAddress,
    InvalidShardCount,
    InvalidPersistence,
    InvalidSecurity,
    InvalidMemory,
    ZeroMaxConnections,
    MaxConnectionsExceedsSemaphoreLimit,
    ZeroIdleTimeout,
    ZeroFrameAssemblyTimeout,
    ZeroResponseWriteTimeout,
    ZeroShutdownGracePeriod,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::Storage(error) => return error.fmt(f),
            Self::InvalidBindAddress => "FERRITE_BIND_ADDR must be a valid socket address",
            Self::NonLoopbackBindAddress => "non-loopback binding is disabled",
            Self::InvalidPersistence => "invalid or unsupported persistence configuration",
            Self::InvalidSecurity => "invalid security configuration",
            Self::InvalidMemory => "invalid memory or AOF format configuration",
            Self::InvalidShardCount => {
                "FERRITE_SHARD_COUNT must be a decimal integer from 1 to 64 without leading zeros"
            }
            Self::ZeroMaxConnections => "maximum connections must be greater than zero",
            Self::MaxConnectionsExceedsSemaphoreLimit => {
                return write!(
                    f,
                    "maximum connections must not exceed {}",
                    Semaphore::MAX_PERMITS
                );
            }
            Self::ZeroIdleTimeout => "idle timeout must be greater than zero",
            Self::ZeroFrameAssemblyTimeout => "frame assembly timeout must be greater than zero",
            Self::ZeroResponseWriteTimeout => "response write timeout must be greater than zero",
            Self::ZeroShutdownGracePeriod => "shutdown grace period must be greater than zero",
        };

        f.write_str(message)
    }
}

impl std::error::Error for ConfigError {}

impl ServerConfig {
    /// Apply the optional executable bind address and validate the configuration.
    pub fn from_bind_override(bind_addr: Option<&OsStr>) -> Result<Self, ConfigError> {
        Self::from_overrides(bind_addr, None)
    }

    /// Apply optional startup overrides, validating the bind address first.
    pub fn from_overrides(
        bind_addr: Option<&OsStr>,
        shard_count: Option<&OsStr>,
    ) -> Result<Self, ConfigError> {
        Self::parse_overrides(bind_addr, shard_count, false)
    }

    /// Parse executable settings before credential I/O. Serving still requires
    /// policy validation, including local interface assignment.
    pub fn from_startup_overrides(
        bind_addr: Option<&OsStr>,
        shard_count: Option<&OsStr>,
        allow_external: Option<&OsStr>,
    ) -> Result<Self, ConfigError> {
        Self::parse_overrides(
            bind_addr,
            shard_count,
            security::external_opt_in(allow_external)?,
        )
    }

    fn parse_overrides(
        bind_addr: Option<&OsStr>,
        shard_count: Option<&OsStr>,
        external: bool,
    ) -> Result<Self, ConfigError> {
        let mut config = Self::default();
        if let Some(address) = bind_addr {
            config.bind_addr = address
                .to_str()
                .and_then(|address| address.parse().ok())
                .ok_or(ConfigError::InvalidBindAddress)?;
        }
        security::validate_address(config.bind_addr, external)?;
        config.validate_limits()?;
        if let Some(count) = shard_count {
            let count = count.to_str().ok_or(ConfigError::InvalidShardCount)?;
            let digits = count.as_bytes();
            if !matches!(digits.first(), Some(b'1'..=b'9'))
                || !digits.iter().all(u8::is_ascii_digit)
            {
                return Err(ConfigError::InvalidShardCount);
            }
            config.storage_shards = count
                .parse::<usize>()
                .ok()
                .and_then(ShardCount::new)
                .ok_or(ConfigError::InvalidShardCount)?;
        }
        Ok(config)
    }

    /// Validate configuration before starting the server.
    ///
    /// Legacy entry points remain loopback-only.
    pub fn validate(&self) -> Result<(), ConfigError> {
        security::validate_address(self.bind_addr, false)?;
        self.validate_limits()
    }

    /// Complete security preflight before allocating a store or starting an owner.
    pub fn validate_with_policy(&self, policy: &SecurityPolicy) -> Result<(), ConfigError> {
        policy.validate_endpoint(self.bind_addr)?;
        self.validate_limits()
    }

    fn validate_limits(&self) -> Result<(), ConfigError> {
        if self.max_connections == 0 {
            return Err(ConfigError::ZeroMaxConnections);
        }

        if self.max_connections > Semaphore::MAX_PERMITS {
            return Err(ConfigError::MaxConnectionsExceedsSemaphoreLimit);
        }

        if self.idle_timeout.is_zero() {
            return Err(ConfigError::ZeroIdleTimeout);
        }

        if self.frame_assembly_timeout.is_zero() {
            return Err(ConfigError::ZeroFrameAssemblyTimeout);
        }

        if self.response_write_timeout.is_zero() {
            return Err(ConfigError::ZeroResponseWriteTimeout);
        }

        if self.shutdown_grace_period.is_zero() {
            return Err(ConfigError::ZeroShutdownGracePeriod);
        }

        self.storage_limits.validate().map_err(ConfigError::Storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistence_is_disabled_only_when_all_overrides_are_absent() {
        let parse = |m: Option<&str>, d: Option<&str>, p: Option<&str>| {
            PersistenceConfig::from_overrides(
                m.map(OsStr::new),
                d.map(OsStr::new),
                p.map(OsStr::new),
            )
        };
        assert!(parse(None, None, None).unwrap().is_none());
        for bits in 1..7 {
            assert!(matches!(
                parse(
                    (bits & 1 != 0).then_some("reopen"),
                    (bits & 2 != 0).then_some("/private"),
                    (bits & 4 != 0).then_some("always")
                ),
                Err(ConfigError::InvalidPersistence)
            ));
        }
        for (m, d, p) in [
            ("", "/private", "never"),
            ("auto", "/private", "always"),
            ("initialize", "relative", "never"),
            ("reopen", "/", "always"),
            ("reopen", "/parent/../db", "always"),
            ("reopen", "/private", "Always"),
            ("reopen", "/private", ""),
            ("reopen", "/db\0", "always"),
        ] {
            assert!(matches!(
                parse(Some(m), Some(d), Some(p)),
                Err(ConfigError::InvalidPersistence)
            ));
        }
        for m in ["initialize", "reopen"] {
            for p in ["always", "everysec", "never"] {
                let result = parse(Some(m), Some("/private"), Some(p));
                if cfg!(all(target_os = "linux", target_env = "gnu")) {
                    assert!(result.unwrap().is_some());
                } else {
                    assert!(result.is_err());
                }
            }
        }
    }

    #[test]
    fn default_configuration_is_valid() {
        let config = ServerConfig::default();
        assert!(config.validate().is_ok());
        assert_eq!(config.storage_shards.get(), 16);
        assert_eq!(config.response_write_timeout, Duration::from_secs(15));
    }

    #[test]
    fn missing_bind_override_preserves_the_default_address() {
        let config = ServerConfig::from_bind_override(None).unwrap();
        assert_eq!(config.bind_addr, "127.0.0.1:6379".parse().unwrap());
    }

    #[test]
    fn accepts_ipv6_loopback_with_an_ephemeral_port() {
        let config = ServerConfig::from_bind_override(Some(OsStr::new("[::1]:0"))).unwrap();
        assert_eq!(config.bind_addr, "[::1]:0".parse().unwrap());
        assert_eq!(config.storage_shards.get(), 16);
    }

    #[test]
    fn missing_shard_override_preserves_the_default_count() {
        let config = ServerConfig::from_overrides(None, None).unwrap();
        assert_eq!(config.storage_shards.get(), 16);
    }

    #[test]
    fn accepts_every_canonical_shard_count_including_non_powers_of_two() {
        for count in 1..=64 {
            let value = count.to_string();
            let config = ServerConfig::from_overrides(None, Some(OsStr::new(&value))).unwrap();
            assert_eq!(config.storage_shards.get(), count);
        }
    }

    #[test]
    fn rejects_invalid_shard_counts_with_a_static_error() {
        for value in [
            "",
            "0",
            "65",
            "03",
            "+3",
            "-3",
            " 3",
            "3 ",
            "3\n",
            "1 6",
            "٣",
            "３",
            "0x10",
            "1_6",
            "184467440737095516160000000000000000000",
            "rejected-input",
        ] {
            let error = ServerConfig::from_overrides(None, Some(OsStr::new(value))).unwrap_err();
            assert_eq!(error, ConfigError::InvalidShardCount, "{value:?}");
            assert_eq!(
                error.to_string(),
                "FERRITE_SHARD_COUNT must be a decimal integer from 1 to 64 without leading zeros"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_unicode_shard_override() {
        use std::os::unix::ffi::OsStrExt;

        let invalid = OsStr::from_bytes(b"3\xff");
        assert_eq!(
            ServerConfig::from_overrides(None, Some(invalid)).unwrap_err(),
            ConfigError::InvalidShardCount
        );
    }

    #[test]
    fn combines_bind_and_shard_overrides_with_default_storage_limits() {
        let config =
            ServerConfig::from_overrides(Some(OsStr::new("[::1]:0")), Some(OsStr::new("3")))
                .unwrap();
        assert_eq!(config.bind_addr, "[::1]:0".parse().unwrap());
        assert_eq!(config.storage_shards.get(), 3);
        assert_eq!(
            config.storage_limits,
            StorageLimits {
                max_entries: 100_000,
                max_payload_bytes: 64 * 1024 * 1024
            }
        );
    }

    #[test]
    fn invalid_bind_override_takes_precedence_over_invalid_shard_override() {
        for (bind, expected) in [
            ("invalid-address", ConfigError::InvalidBindAddress),
            ("0.0.0.0:0", ConfigError::NonLoopbackBindAddress),
        ] {
            let bind = Some(OsStr::new(bind));
            assert_eq!(
                ServerConfig::from_bind_override(bind).unwrap_err(),
                expected
            );
            assert_eq!(
                ServerConfig::from_overrides(bind, Some(OsStr::new("invalid"))).unwrap_err(),
                expected
            );
        }
    }

    #[test]
    fn rejects_non_loopback_binding() {
        let config = ServerConfig {
            bind_addr: SocketAddr::from(([0, 0, 0, 0], 6379)),
            ..ServerConfig::default()
        };

        assert_eq!(config.validate(), Err(ConfigError::NonLoopbackBindAddress));
    }

    #[test]
    fn accepts_ipv6_loopback_binding() {
        let config = ServerConfig {
            bind_addr: SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 6379)),
            ..ServerConfig::default()
        };

        assert!(config.validate().is_ok());
    }

    #[test]
    fn rejects_ipv6_unspecified_binding() {
        let config = ServerConfig {
            bind_addr: SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 0], 6379)),
            ..ServerConfig::default()
        };

        assert_eq!(config.validate(), Err(ConfigError::NonLoopbackBindAddress));
    }

    #[test]
    fn rejects_zero_connections() {
        let config = ServerConfig {
            max_connections: 0,
            ..ServerConfig::default()
        };

        assert_eq!(config.validate(), Err(ConfigError::ZeroMaxConnections));
    }

    #[test]
    fn validates_connection_limit_at_semaphore_boundary() {
        let mut config = ServerConfig {
            max_connections: Semaphore::MAX_PERMITS,
            ..ServerConfig::default()
        };

        assert_eq!(config.validate(), Ok(()));

        config.max_connections += 1;
        assert_eq!(
            config.validate(),
            Err(ConfigError::MaxConnectionsExceedsSemaphoreLimit)
        );
    }

    #[test]
    fn rejects_zero_timeouts() {
        let idle_config = ServerConfig {
            idle_timeout: Duration::ZERO,
            ..ServerConfig::default()
        };

        let frame_config = ServerConfig {
            frame_assembly_timeout: Duration::ZERO,
            ..ServerConfig::default()
        };

        let write_config = ServerConfig {
            response_write_timeout: Duration::ZERO,
            ..ServerConfig::default()
        };

        let shutdown_config = ServerConfig {
            shutdown_grace_period: Duration::ZERO,
            ..ServerConfig::default()
        };

        assert_eq!(idle_config.validate(), Err(ConfigError::ZeroIdleTimeout));

        assert_eq!(
            frame_config.validate(),
            Err(ConfigError::ZeroFrameAssemblyTimeout)
        );

        assert_eq!(
            write_config.validate(),
            Err(ConfigError::ZeroResponseWriteTimeout)
        );

        assert_eq!(
            shutdown_config.validate(),
            Err(ConfigError::ZeroShutdownGracePeriod)
        );
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn memory_overrides_validate_canonical_values_and_combinations() {
        let parse = |ceiling: Option<&str>, eviction: Option<&str>, format: Option<&str>| {
            configure_memory(
                ceiling.map(OsStr::new),
                eviction.map(OsStr::new),
                format.map(OsStr::new),
                None,
            )
        };
        assert_eq!(parse(None, None, None), Ok(MemoryPolicy::default()));
        for bytes in [
            "",
            "0",
            "255",
            "0256",
            "+256",
            "-256",
            " 256",
            "256 ",
            "256\n",
            "256B",
            "２５６",
            "999999999999999999999999999999999",
        ] {
            assert_eq!(
                parse(Some(bytes), None, None),
                Err(ConfigError::InvalidMemory)
            );
        }
        for policy in ["", "Sampled-lru", "allkeys-lru", "noeviction "] {
            assert_eq!(
                parse(Some("256"), Some(policy), None),
                Err(ConfigError::InvalidMemory)
            );
        }
        assert_eq!(
            parse(None, Some("sampled-lru"), None),
            Err(ConfigError::InvalidMemory)
        );
        assert_eq!(
            parse(Some("256"), Some("sampled-lru"), None),
            MemoryPolicy::sampled_lru(256).map_err(ConfigError::Storage)
        );
        assert_eq!(
            parse(Some(&usize::MAX.to_string()), Some("noeviction"), None),
            MemoryPolicy::noeviction(Some(usize::MAX)).map_err(ConfigError::Storage)
        );
        for format in ["", "1", "2", "3", "02"] {
            assert_eq!(
                parse(None, None, Some(format)),
                Err(ConfigError::InvalidMemory)
            );
        }
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn persistent_memory_requires_explicit_format_two_for_eviction() {
        for mode in ["initialize", "reopen"] {
            for format in [None, Some("1"), Some("2"), Some("3"), Some("02"), Some("")] {
                for eviction in ["noeviction", "sampled-lru"] {
                    let mut settings = PersistenceConfig::from_overrides(
                        Some(OsStr::new(mode)),
                        Some(OsStr::new("/private")),
                        Some(OsStr::new("always")),
                    )
                    .unwrap()
                    .unwrap();
                    let result = configure_memory(
                        Some(OsStr::new("256")),
                        Some(OsStr::new(eviction)),
                        format.map(OsStr::new),
                        Some(&mut settings),
                    );
                    let valid = if eviction == "sampled-lru" {
                        format == Some("2")
                    } else {
                        matches!(format, None | Some("1" | "2"))
                    };
                    assert_eq!(result.is_ok(), valid);
                    if let Ok(memory) = result {
                        assert_eq!(
                            settings.format,
                            if format == Some("2") {
                                Format::V2
                            } else {
                                Format::V1
                            }
                        );
                        assert_eq!(settings.memory, memory);
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_memory_overrides_are_rejected() {
        use std::os::unix::ffi::OsStrExt;
        let invalid = Some(OsStr::from_bytes(b"\xff"));
        for (ceiling, policy, format) in [
            (invalid, None, None),
            (None, invalid, None),
            (None, None, invalid),
        ] {
            assert_eq!(
                configure_memory(ceiling, policy, format, None),
                Err(ConfigError::InvalidMemory)
            );
        }
    }
}
