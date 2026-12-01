use ferrite_kv::config::ServerConfig;
use ferrite_kv::error::FerriteError;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), FerriteError> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = ServerConfig::default();
    config.validate()?;

    info!(
        bind_address = %config.bind_addr,
        max_connections = config.max_connections,
        "FerriteKV runtime initialized; TCP listener implementation is pending"
    );

    Ok(())
}
