use std::net::SocketAddr;
use std::time::Duration;

use tokio::sync::Semaphore;

/// Runtime configuration for the FerriteKV server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// TCP address on which the server listens.
    pub bind_addr: SocketAddr,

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
    NonLoopbackBindAddress,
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
            Self::NonLoopbackBindAddress => {
                "non-loopback binding is disabled until authentication is implemented"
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
    /// Validate configuration before starting the server.
    ///
    /// Non-loopback addresses are deliberately rejected until the
    /// authentication subsystem is implemented.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !self.bind_addr.ip().is_loopback() {
            return Err(ConfigError::NonLoopbackBindAddress);
        }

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

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_configuration_is_valid() {
        let config = ServerConfig::default();
        assert!(config.validate().is_ok());
        assert_eq!(config.response_write_timeout, Duration::from_secs(15));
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
