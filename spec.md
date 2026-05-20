# s3-upload-mcp — Specification

## Overview

`s3-upload-mcp` is a stdio-based [Model Context Protocol](https://modelcontextprotocol.io) server written in Rust. It exposes a single tool that uploads a local file to an S3-compatible object store under a randomly-generated key and returns a shareable URL to the uploaded object.

The server is designed to be launched as a subprocess by an MCP client (e.g. Claude Desktop, Claude Code) and configured entirely through environment variables.

## Goals

- Minimal surface: one tool, one argument.
- Compatible with AWS S3 and any S3-compatible service (Cloudflare R2, Backblaze B2, MinIO, etc.).
- Streams large files via multipart upload — no full in-memory buffering.
- Produces public, browser-friendly URLs by default (correct `Content-Type`, public-read ACL).

## Non-goals

- Listing, deleting, copying, or otherwise managing S3 objects.
- Presigned URLs or private/expiring share links.
- Bucket creation or configuration.
- Multi-bucket support per process — one server instance targets exactly one bucket.

## Configuration (environment variables)

| Variable | Required | Purpose |
| --- | --- | --- |
| `AWS_ACCESS_KEY_ID` | yes | S3 access key. |
| `AWS_SECRET_ACCESS_KEY` | yes | S3 secret key. |
| `AWS_REGION` | yes | S3 region (e.g. `us-east-1`, `auto` for R2). |
| `S3_BUCKET` | yes | Target bucket name. All uploads go here. |
| `S3_UPLOAD_BASE_URL` | yes | Base URL used to construct the returned share URL. No trailing slash. |
| `S3_ENDPOINT_URL` | no | Custom endpoint for S3-compatible backends (e.g. `https://<account>.r2.cloudflarestorage.com`). When unset, the AWS default endpoint for `AWS_REGION` is used. |
| `S3_FORCE_PATH_STYLE` | no | `true`/`false`. Defaults to `true` when `S3_ENDPOINT_URL` is set, `false` otherwise. Needed for MinIO and some R2 setups. |

If any required variable is missing or empty at startup, the server exits with a non-zero status and a clear error on stderr **before** accepting any MCP messages.

## MCP surface

### Transport

- stdio. JSON-RPC 2.0 framed per the MCP spec.

### Server info

- `name`: `s3-upload-mcp`
- `version`: from `Cargo.toml` at build time.

### Capabilities

- `tools` only. No resources, prompts, or sampling.

### Tool: `upload_file`

**Description:** Upload a local file to S3 and return a public URL.

**Input schema:**

```json
{
  "type": "object",
  "properties": {
    "path": {
      "type": "string",
      "description": "Absolute or relative path to a local file readable by the server process."
    }
  },
  "required": ["path"],
  "additionalProperties": false
}
```

**Behavior:**

1. Resolve `path` against the server's current working directory. Reject if the path does not exist, is not a regular file, or is not readable.
2. Generate a random UUID v4 → `uuid`.
3. Extract the filename component of `path` (basename only — strip any directory components).
4. Sanitize the filename: replace any character outside `[A-Za-z0-9._-]` with `_`. Collapse consecutive underscores. If the sanitized name is empty, use `file`.
5. Construct the S3 object key: `{uuid}/{sanitized_filename}`.
6. Detect `Content-Type` from the original filename extension via [`mime_guess`](https://crates.io/crates/mime_guess). Fall back to `application/octet-stream`.
7. Upload to `s3://{S3_BUCKET}/{key}`:
   - Files **≤ 5 MiB**: single `PutObject`.
   - Files **> 5 MiB**: multipart upload with 8 MiB parts, streamed from disk (no full read into memory). On any part failure, abort the multipart upload before returning the error.
   - ACL: `public-read`.
   - `Content-Type`: as detected above.
8. Construct the returned URL: `{S3_UPLOAD_BASE_URL}/{S3_BUCKET}/{uuid}/{sanitized_filename}`.
   - `S3_UPLOAD_BASE_URL` is used verbatim (no trailing slash assumed/stripped beyond what the user provides).
   - The key segments are **not** percent-encoded beyond what sanitization already guarantees is URL-safe.

**Output (tool result content):**

A single `text` content block whose body is the returned URL with no surrounding whitespace, quoting, or markdown. Example:

```
https://cdn.example.com/my-bucket/3f9b3a7e-3d4e-4b9a-8d7c-3a2b1c0d4e5f/photo.png
```

**Errors:** Returned as MCP tool errors (`isError: true`) with a human-readable `text` content block. Cases:

- File does not exist / not a regular file / not readable.
- S3 request failure (auth, network, 4xx/5xx). Include the underlying error message; do not leak credentials.
- Multipart abort failure is logged to stderr but does not override the original error returned to the caller.

## Logging

- All diagnostic logging goes to **stderr** only. stdout is reserved for MCP JSON-RPC framing.
- Default level: `info`. Overridable via `RUST_LOG`.
- Log on: server start (with bucket + endpoint, never credentials), each upload start/finish with key + byte count + elapsed ms, errors with context.

## Implementation notes

- Language: Rust, edition 2021.
- Suggested crates:
  - `tokio` (rt-multi-thread, macros, fs, io-util)
  - `aws-config`, `aws-sdk-s3` (supports custom endpoint + path-style addressing)
  - An MCP server crate (e.g. `rmcp` / `mcp-server-rs`) or hand-rolled JSON-RPC over stdio with `serde_json`
  - `uuid` (v4)
  - `mime_guess`
  - `tracing` + `tracing-subscriber` (writer = stderr)
  - `anyhow` / `thiserror` for error handling
- Binary name: `s3-upload-mcp`.
- No config file, no CLI flags. `--help` and `--version` are the only accepted CLI args.

## Example MCP client configuration

```json
{
  "mcpServers": {
    "s3-upload": {
      "command": "s3-upload-mcp",
      "env": {
        "AWS_ACCESS_KEY_ID": "...",
        "AWS_SECRET_ACCESS_KEY": "...",
        "AWS_REGION": "auto",
        "S3_BUCKET": "my-bucket",
        "S3_ENDPOINT_URL": "https://<account>.r2.cloudflarestorage.com",
        "S3_UPLOAD_BASE_URL": "https://cdn.example.com"
      }
    }
  }
}
```

## Acceptance criteria

1. Server starts cleanly with all required env vars set and responds to MCP `initialize`.
2. Server exits with a non-zero code and a stderr message when a required env var is missing.
3. `tools/list` returns exactly one tool: `upload_file`.
4. Calling `upload_file` with a path to a small text file uploads it to `{bucket}/{uuid}/{filename}` and returns the constructed URL; fetching that URL returns the file contents with the correct `Content-Type`.
5. Calling `upload_file` with a path to a >5 MiB binary file completes via multipart upload, and the resulting object's size matches the source byte-for-byte.
6. Calling `upload_file` with a filename containing spaces / unicode / path separators produces a sanitized key that is URL-safe and matches the returned URL.
7. Calling `upload_file` with a nonexistent path returns an MCP tool error (not a server crash).
8. stdout contains only valid JSON-RPC frames during a session; diagnostics appear only on stderr.
