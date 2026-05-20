use anyhow::{anyhow, Context, Result};
use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub region: String,
    pub bucket: String,
    pub upload_base_url: String,
    pub endpoint_url: Option<String>,
    pub force_path_style: bool,
}

fn required(name: &str) -> Result<String> {
    let value = env::var(name)
        .with_context(|| format!("required environment variable {name} is not set"))?;
    if value.is_empty() {
        return Err(anyhow!("required environment variable {name} is empty"));
    }
    Ok(value)
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let access_key_id = required("AWS_ACCESS_KEY_ID")?;
        let secret_access_key = required("AWS_SECRET_ACCESS_KEY")?;
        let region = required("AWS_REGION")?;
        let bucket = required("S3_BUCKET")?;
        let upload_base_url = required("S3_UPLOAD_BASE_URL")?
            .trim_end_matches('/')
            .to_string();
        let endpoint_url = env::var("S3_ENDPOINT_URL")
            .ok()
            .filter(|s| !s.is_empty());

        let force_path_style = match env::var("S3_FORCE_PATH_STYLE") {
            Ok(v) => match v.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => true,
                "false" | "0" | "no" => false,
                other => return Err(anyhow!("invalid S3_FORCE_PATH_STYLE value: {other}")),
            },
            Err(_) => endpoint_url.is_some(),
        };

        Ok(Self {
            access_key_id,
            secret_access_key,
            region,
            bucket,
            upload_base_url,
            endpoint_url,
            force_path_style,
        })
    }
}
