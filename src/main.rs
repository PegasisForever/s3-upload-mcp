use anyhow::Result;
use tracing_subscriber::EnvFilter;

mod config;
mod mcp;
mod upload;

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("s3-upload-mcp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }

    let cfg = match config::Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("s3-upload-mcp: configuration error: {e:#}");
            std::process::exit(1);
        }
    };

    tracing::info!(
        bucket = %cfg.bucket,
        region = %cfg.region,
        endpoint = %cfg.endpoint_url.as_deref().unwrap_or("<aws default>"),
        path_style = cfg.force_path_style,
        base_url = %cfg.upload_base_url,
        "s3-upload-mcp starting"
    );

    let uploader = upload::Uploader::new(cfg).await?;
    mcp::run(uploader).await?;
    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
}

fn print_help() {
    println!(
        "s3-upload-mcp {version}\n\
         stdio MCP server that uploads a local file to S3 and returns a public URL.\n\
         \n\
         Usage: s3-upload-mcp\n\
         \n\
         All configuration is via environment variables:\n\
           AWS_ACCESS_KEY_ID       (required)\n\
           AWS_SECRET_ACCESS_KEY   (required)\n\
           AWS_REGION              (required)\n\
           S3_BUCKET               (required)\n\
           S3_UPLOAD_BASE_URL      (required) base URL for the returned object URL\n\
           S3_ENDPOINT_URL         (optional) custom endpoint for S3-compatible services\n\
           S3_FORCE_PATH_STYLE     (optional) true/false; defaults to true when endpoint set\n\
           RUST_LOG                (optional) tracing filter; defaults to info\n",
        version = env!("CARGO_PKG_VERSION"),
    );
}
