# s3-upload-mcp

A tiny [Model Context Protocol](https://modelcontextprotocol.io) server (stdio, Rust) that does exactly one thing: **upload a local file to an S3-compatible bucket and return a public URL**.

- Stores objects under `<bucket>/<random-uuid>/<sanitized-filename>` so every upload gets a unique URL.
- Auto-detects `Content-Type` from the file extension so browsers render images / PDFs inline.
- Streams large files (>5 MiB) via multipart upload.
- Works with AWS S3, Cloudflare R2, Backblaze B2, MinIO, etc.

See [`spec.md`](./spec.md) for the full specification.

## Install

Grab the prebuilt Linux x86_64 binary from the [latest release](https://github.com/PegasisForever/s3-upload-mcp/releases):

```bash
curl -L -o s3-upload-mcp https://github.com/PegasisForever/s3-upload-mcp/releases/latest/download/s3-upload-linux-x86_64
chmod +x s3-upload-mcp
sudo mv s3-upload-mcp /usr/local/bin/
```

Or build from source:

```bash
cargo install --git https://github.com/PegasisForever/s3-upload-mcp
```

## Configuration

All configuration is via environment variables.

| Variable | Required | Purpose |
| --- | --- | --- |
| `AWS_ACCESS_KEY_ID` | yes | S3 access key. |
| `AWS_SECRET_ACCESS_KEY` | yes | S3 secret key. |
| `AWS_REGION` | yes | S3 region (e.g. `us-east-1`, `auto` for R2). |
| `S3_BUCKET` | yes | Target bucket. All uploads go here. |
| `S3_UPLOAD_BASE_URL` | yes | Base URL used to build the returned share URL (no trailing slash). |
| `S3_ENDPOINT_URL` | no | Custom endpoint for S3-compatible backends. |
| `S3_FORCE_PATH_STYLE` | no | `true`/`false`. Defaults to `true` when `S3_ENDPOINT_URL` is set. |
| `RUST_LOG` | no | tracing filter, defaults to `info`. |

The returned URL is always:

```
{S3_UPLOAD_BASE_URL}/{S3_BUCKET}/{uuid}/{sanitized-filename}
```

## MCP tool

```jsonc
// tools/list
{
  "tools": [{
    "name": "upload_file",
    "description": "Upload a local file to S3 and return a public URL.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "path": { "type": "string" }
      },
      "required": ["path"]
    }
  }]
}
```

On success, the tool returns a single text content block containing the public URL. On failure it returns `isError: true` with a human-readable error message.

## MCP client configuration

```json
{
  "mcpServers": {
    "s3-upload": {
      "command": "/usr/local/bin/s3-upload-mcp",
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

## Local testing with MinIO

A `docker-compose.yml` is included for spinning up a local S3-compatible backend.

```yaml
services:
  minio:
    image: quay.io/minio/minio:latest
    command: server /data --console-address ":9001"
    ports:
      - "9000:9000"   # S3 API
      - "9001:9001"   # web console
    environment:
      MINIO_ROOT_USER: minioadmin
      MINIO_ROOT_PASSWORD: minioadmin123
    volumes:
      - minio-data:/data

  # One-shot init: creates the bucket and makes it anonymously readable
  minio-init:
    image: quay.io/minio/mc:latest
    depends_on:
      - minio
    entrypoint: >
      /bin/sh -c "
      until mc alias set local http://minio:9000 minioadmin minioadmin123; do sleep 1; done;
      mc mb --ignore-existing local/test-bucket;
      mc anonymous set download local/test-bucket;
      "

volumes:
  minio-data:
```

```bash
docker compose up -d
```

Then run the server with these env vars:

```bash
export AWS_ACCESS_KEY_ID=minioadmin
export AWS_SECRET_ACCESS_KEY=minioadmin123
export AWS_REGION=us-east-1
export S3_BUCKET=test-bucket
export S3_ENDPOINT_URL=http://localhost:9000
export S3_UPLOAD_BASE_URL=http://localhost:9000

s3-upload-mcp
```

Or in an MCP client config (e.g. Claude Desktop / Claude Code):

```json
{
  "mcpServers": {
    "s3-upload-local": {
      "command": "/usr/local/bin/s3-upload-mcp",
      "env": {
        "AWS_ACCESS_KEY_ID": "minioadmin",
        "AWS_SECRET_ACCESS_KEY": "minioadmin123",
        "AWS_REGION": "us-east-1",
        "S3_BUCKET": "test-bucket",
        "S3_ENDPOINT_URL": "http://localhost:9000",
        "S3_UPLOAD_BASE_URL": "http://localhost:9000"
      }
    }
  }
}
```

Quick smoke test by piping JSON-RPC into stdin:

```bash
{
  echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"cli","version":"0"}}}'
  echo '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"upload_file","arguments":{"path":"./README.md"}}}'
} | s3-upload-mcp
```

The `tools/call` response will contain a URL like
`http://localhost:9000/test-bucket/<uuid>/README.md` — open it in a browser to confirm.

## License

MIT
