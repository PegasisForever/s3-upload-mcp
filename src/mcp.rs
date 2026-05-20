use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

use crate::upload::Uploader;

const PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "s3-upload-mcp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Deserialize)]
struct Request {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct Response<'a> {
    jsonrpc: &'a str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

#[derive(Debug, Serialize)]
struct RpcError {
    code: i64,
    message: String,
}

pub async fn run(uploader: Uploader) -> Result<()> {
    let uploader = Arc::new(uploader);
    let stdin = tokio::io::stdin();
    let mut reader = BufReader::new(stdin).lines();
    let stdout = Arc::new(Mutex::new(tokio::io::stdout()));

    while let Some(line) = reader.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: Request = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, line = %trimmed, "invalid JSON-RPC message");
                let resp = Response {
                    jsonrpc: "2.0",
                    id: Value::Null,
                    result: None,
                    error: Some(RpcError {
                        code: -32700,
                        message: format!("Parse error: {e}"),
                    }),
                };
                write_response(&stdout, &resp).await?;
                continue;
            }
        };

        if req.jsonrpc != "2.0" {
            tracing::warn!(version = %req.jsonrpc, "unexpected jsonrpc version");
        }

        let is_notification = req.id.is_none();
        let req_id = req.id.clone().unwrap_or(Value::Null);

        let outcome = handle(&uploader, &req.method, req.params).await;

        if is_notification {
            if let Err(e) = &outcome {
                tracing::warn!(method = %req.method, error = %e, "notification handler error");
            }
            continue;
        }

        let resp = match outcome {
            Ok(Some(result)) => Response {
                jsonrpc: "2.0",
                id: req_id,
                result: Some(result),
                error: None,
            },
            Ok(None) => Response {
                jsonrpc: "2.0",
                id: req_id,
                result: Some(json!({})),
                error: None,
            },
            Err(HandlerError::MethodNotFound(m)) => Response {
                jsonrpc: "2.0",
                id: req_id,
                result: None,
                error: Some(RpcError {
                    code: -32601,
                    message: format!("Method not found: {m}"),
                }),
            },
            Err(HandlerError::InvalidParams(msg)) => Response {
                jsonrpc: "2.0",
                id: req_id,
                result: None,
                error: Some(RpcError {
                    code: -32602,
                    message: msg,
                }),
            },
            Err(HandlerError::Internal(msg)) => Response {
                jsonrpc: "2.0",
                id: req_id,
                result: None,
                error: Some(RpcError {
                    code: -32603,
                    message: msg,
                }),
            },
        };

        write_response(&stdout, &resp).await?;
    }

    Ok(())
}

async fn write_response(
    stdout: &Arc<Mutex<tokio::io::Stdout>>,
    resp: &Response<'_>,
) -> Result<()> {
    let mut s = serde_json::to_vec(resp)?;
    s.push(b'\n');
    let mut guard = stdout.lock().await;
    guard.write_all(&s).await?;
    guard.flush().await?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum HandlerError {
    #[error("method not found: {0}")]
    MethodNotFound(String),
    #[error("invalid params: {0}")]
    InvalidParams(String),
    #[error("internal error: {0}")]
    #[allow(dead_code)]
    Internal(String),
}

async fn handle(
    uploader: &Arc<Uploader>,
    method: &str,
    params: Value,
) -> std::result::Result<Option<Value>, HandlerError> {
    match method {
        "initialize" => Ok(Some(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {
                "tools": {}
            },
            "serverInfo": {
                "name": SERVER_NAME,
                "version": SERVER_VERSION,
            }
        }))),
        "notifications/initialized" | "initialized" => Ok(None),
        "ping" => Ok(Some(json!({}))),
        "tools/list" => Ok(Some(json!({
            "tools": [
                {
                    "name": "upload_file",
                    "description": "Upload a local file to S3 and return a public URL. The file is stored at <bucket>/<random-uuid>/<sanitized-filename>.",
                    "inputSchema": {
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
                }
            ]
        }))),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| HandlerError::InvalidParams("missing tool name".into()))?;
            if name != "upload_file" {
                return Ok(Some(tool_error(format!("unknown tool: {name}"))));
            }
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| HandlerError::InvalidParams("missing argument: path".into()))?;
            let pb = PathBuf::from(path);
            match uploader.upload(&pb).await {
                Ok(url) => Ok(Some(json!({
                    "content": [
                        {"type": "text", "text": url}
                    ],
                    "isError": false
                }))),
                Err(e) => {
                    tracing::warn!(error = %e, path = %pb.display(), "upload failed");
                    Ok(Some(tool_error(format!("{e:#}"))))
                }
            }
        }
        other => Err(HandlerError::MethodNotFound(other.to_string())),
    }
}

fn tool_error(msg: String) -> Value {
    json!({
        "content": [
            {"type": "text", "text": msg}
        ],
        "isError": true
    })
}
