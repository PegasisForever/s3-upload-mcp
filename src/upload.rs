use anyhow::{anyhow, Context, Result};
use aws_credential_types::Credentials;
use aws_sdk_s3::config::Region;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart, ObjectCannedAcl};
use aws_sdk_s3::Client;
use std::path::{Path, PathBuf};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, BufReader};
use uuid::Uuid;

use crate::config::Config;

const MULTIPART_THRESHOLD: u64 = 5 * 1024 * 1024;
const MULTIPART_PART_SIZE: usize = 8 * 1024 * 1024;

pub struct Uploader {
    client: Client,
    cfg: Config,
}

impl Uploader {
    pub async fn new(cfg: Config) -> Result<Self> {
        let creds = Credentials::new(
            cfg.access_key_id.clone(),
            cfg.secret_access_key.clone(),
            None,
            None,
            "s3-upload-mcp-env",
        );

        let mut loader = aws_config::defaults(aws_config::BehaviorVersion::latest())
            .region(Region::new(cfg.region.clone()))
            .credentials_provider(creds);

        if let Some(endpoint) = &cfg.endpoint_url {
            loader = loader.endpoint_url(endpoint);
        }

        let shared = loader.load().await;
        let s3_cfg = aws_sdk_s3::config::Builder::from(&shared)
            .force_path_style(cfg.force_path_style)
            .build();
        let client = Client::from_conf(s3_cfg);

        Ok(Self { client, cfg })
    }

    pub async fn upload(&self, path: &Path) -> Result<String> {
        let path = resolve_path(path)?;
        let metadata = tokio::fs::metadata(&path)
            .await
            .with_context(|| format!("cannot stat file: {}", path.display()))?;
        if !metadata.is_file() {
            return Err(anyhow!("path is not a regular file: {}", path.display()));
        }
        let size = metadata.len();

        let original_filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let sanitized = sanitize_filename(&original_filename);
        let content_type = mime_guess::from_path(&original_filename)
            .first_or_octet_stream()
            .essence_str()
            .to_string();

        let uuid = Uuid::new_v4();
        let key = format!("{uuid}/{sanitized}");

        let started = std::time::Instant::now();
        tracing::info!(
            file = %path.display(),
            bytes = size,
            key = %key,
            content_type = %content_type,
            "starting upload"
        );

        if size <= MULTIPART_THRESHOLD {
            self.put_single(&key, &path, &content_type).await?;
        } else {
            self.put_multipart(&key, &path, size, &content_type).await?;
        }

        let url = format!(
            "{base}/{bucket}/{uuid}/{name}",
            base = self.cfg.upload_base_url,
            bucket = self.cfg.bucket,
            uuid = uuid,
            name = sanitized,
        );

        tracing::info!(
            key = %key,
            elapsed_ms = started.elapsed().as_millis() as u64,
            url = %url,
            "upload complete"
        );

        Ok(url)
    }

    async fn put_single(&self, key: &str, path: &Path, content_type: &str) -> Result<()> {
        let body = ByteStream::from_path(path)
            .await
            .with_context(|| format!("failed to read file: {}", path.display()))?;
        self.client
            .put_object()
            .bucket(&self.cfg.bucket)
            .key(key)
            .body(body)
            .content_type(content_type)
            .acl(ObjectCannedAcl::PublicRead)
            .send()
            .await
            .with_context(|| format!("S3 PutObject failed for key {key}"))?;
        Ok(())
    }

    async fn put_multipart(
        &self,
        key: &str,
        path: &Path,
        size: u64,
        content_type: &str,
    ) -> Result<()> {
        let create = self
            .client
            .create_multipart_upload()
            .bucket(&self.cfg.bucket)
            .key(key)
            .content_type(content_type)
            .acl(ObjectCannedAcl::PublicRead)
            .send()
            .await
            .with_context(|| format!("S3 CreateMultipartUpload failed for key {key}"))?;
        let upload_id = create
            .upload_id()
            .ok_or_else(|| anyhow!("missing upload_id in CreateMultipartUpload response"))?
            .to_string();

        match self
            .stream_parts(key, &upload_id, path, size)
            .await
        {
            Ok(parts) => {
                let completed = CompletedMultipartUpload::builder()
                    .set_parts(Some(parts))
                    .build();
                self.client
                    .complete_multipart_upload()
                    .bucket(&self.cfg.bucket)
                    .key(key)
                    .upload_id(&upload_id)
                    .multipart_upload(completed)
                    .send()
                    .await
                    .with_context(|| format!("S3 CompleteMultipartUpload failed for key {key}"))?;
                Ok(())
            }
            Err(e) => {
                let abort = self
                    .client
                    .abort_multipart_upload()
                    .bucket(&self.cfg.bucket)
                    .key(key)
                    .upload_id(&upload_id)
                    .send()
                    .await;
                if let Err(abort_err) = abort {
                    tracing::warn!(
                        key = %key,
                        upload_id = %upload_id,
                        error = %abort_err,
                        "failed to abort multipart upload"
                    );
                }
                Err(e)
            }
        }
    }

    async fn stream_parts(
        &self,
        key: &str,
        upload_id: &str,
        path: &Path,
        size: u64,
    ) -> Result<Vec<CompletedPart>> {
        let file = File::open(path)
            .await
            .with_context(|| format!("failed to open file: {}", path.display()))?;
        let mut reader = BufReader::new(file);
        let mut parts = Vec::new();
        let mut part_number: i32 = 1;
        let mut remaining = size;

        loop {
            let chunk_len = std::cmp::min(remaining as usize, MULTIPART_PART_SIZE);
            if chunk_len == 0 {
                break;
            }
            let mut buf = vec![0u8; chunk_len];
            reader
                .read_exact(&mut buf)
                .await
                .with_context(|| format!("failed to read part {part_number}"))?;
            remaining -= chunk_len as u64;

            let body = ByteStream::from(buf);
            let resp = self
                .client
                .upload_part()
                .bucket(&self.cfg.bucket)
                .key(key)
                .upload_id(upload_id)
                .part_number(part_number)
                .body(body)
                .send()
                .await
                .with_context(|| format!("S3 UploadPart failed for part {part_number}"))?;

            parts.push(
                CompletedPart::builder()
                    .set_e_tag(resp.e_tag().map(|s| s.to_string()))
                    .part_number(part_number)
                    .build(),
            );

            part_number += 1;
        }

        Ok(parts)
    }
}

fn resolve_path(path: &Path) -> Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)
        .with_context(|| format!("file does not exist or is not accessible: {}", path.display()))?;
    Ok(canonical)
}

fn sanitize_filename(name: &str) -> String {
    let basename = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(name);

    let mut out = String::with_capacity(basename.len());
    let mut prev_underscore = false;
    for ch in basename.chars() {
        let safe = ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-';
        if safe {
            out.push(ch);
            prev_underscore = ch == '_';
        } else if !prev_underscore {
            out.push('_');
            prev_underscore = true;
        }
    }

    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_filename;

    #[test]
    fn sanitizes_unsafe_chars() {
        assert_eq!(sanitize_filename("hello world.png"), "hello_world.png");
        assert_eq!(sanitize_filename("../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("résumé.pdf"), "r_sum_.pdf");
        assert_eq!(sanitize_filename("a  b  c"), "a_b_c");
        assert_eq!(sanitize_filename("!!!"), "file");
        assert_eq!(sanitize_filename("normal-name_1.tar.gz"), "normal-name_1.tar.gz");
    }
}
