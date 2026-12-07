//! Minimal blocking Notion REST client. Only ever called from the sync worker thread.

use std::fmt;
use std::time::Duration;

use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::{RemoteProject, parse_project, projects_filter};

const BASE_URL: &str = "https://api.notion.com/v1";
const NOTION_VERSION: &str = "2025-09-03";
/// Stops a malformed response from paginating forever.
const MAX_PAGES: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// 401: the token is wrong or was revoked.
    Unauthorized,
    /// 404: the page/database is gone, or not shared with the integration.
    NotFound(String),
    RateLimited {
        retry_after: Duration,
    },
    /// Network trouble or a Notion server error: retry later.
    Transient(String),
    /// Any other 4xx: Notion refused this particular request.
    Rejected(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Unauthorized => {
                write!(f, "Notion rejected the token. Check it in Notion settings.")
            }
            ApiError::NotFound(m) => write!(
                f,
                "Notion can't find it ({m}). Is the database shared with your integration?"
            ),
            ApiError::RateLimited { .. } => write!(f, "Notion is rate limiting; retrying soon."),
            ApiError::Transient(m) => write!(f, "Can't reach Notion: {m}"),
            ApiError::Rejected(m) => write!(f, "Notion refused the update: {m}"),
        }
    }
}

pub struct Client {
    agent: Agent,
    auth: String,
    base_url: String,
}

impl Client {
    pub fn new(token: &str) -> Self {
        let config = Agent::config_builder()
            // Read error bodies ourselves: they carry Notion's explanation.
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            // The OS TLS stack (Security.framework on macOS) and its trust store.
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        Self {
            agent: Agent::new_with_config(config),
            auth: format!("Bearer {token}"),
            base_url: BASE_URL.to_owned(),
        }
    }

    /// All projects whose status is tracked, following pagination.
    pub fn tracked_projects(&self, data_source: &str) -> Result<Vec<RemoteProject>, ApiError> {
        let path = format!("/data_sources/{data_source}/query");
        let mut projects = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut body = json!({ "filter": projects_filter(), "page_size": 100 });
            if let Some(c) = &cursor {
                body["start_cursor"] = json!(c);
            }
            let page = self.send(Method::Post, &path, &body)?;
            if let Some(results) = page.get("results").and_then(Value::as_array) {
                projects.extend(results.iter().filter_map(parse_project));
            }
            cursor = page
                .get("next_cursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let has_more = page.get("has_more").and_then(Value::as_bool) == Some(true);
            if !has_more || cursor.is_none() {
                return Ok(projects);
            }
        }
        Err(ApiError::Transient("too many result pages".into()))
    }

    /// Creates a row in a database; returns the new page's id.
    pub fn create_page(&self, data_source: &str, properties: &Value) -> Result<String, ApiError> {
        let body = json!({
            "parent": { "type": "data_source_id", "data_source_id": data_source },
            "properties": properties,
        });
        let page = self.send(Method::Post, "/pages", &body)?;
        page.get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ApiError::Transient("response had no page id".into()))
    }

    pub fn update_page(&self, page_id: &str, properties: &Value) -> Result<(), ApiError> {
        let body = json!({ "properties": properties });
        self.send(Method::Patch, &page_path(page_id)?, &body)
            .map(drop)
    }

    /// Moves a page to Notion's trash (recoverable there for 30 days).
    pub fn trash_page(&self, page_id: &str) -> Result<(), ApiError> {
        let body = json!({ "in_trash": true });
        match self.send(Method::Patch, &page_path(page_id)?, &body) {
            Ok(_) | Err(ApiError::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn send(&self, method: Method, path: &str, body: &Value) -> Result<Value, ApiError> {
        let url = format!("{}{path}", self.base_url);
        let request = match method {
            Method::Post => self.agent.post(&url),
            Method::Patch => self.agent.patch(&url),
        };
        let mut response = request
            .header("Authorization", &self.auth)
            .header("Notion-Version", NOTION_VERSION)
            .send_json(body)
            .map_err(|e| ApiError::Transient(e.to_string()))?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        let json: Value = response.body_mut().read_json().unwrap_or(Value::Null);
        let message = || {
            json.get("message")
                .and_then(Value::as_str)
                .unwrap_or("no details")
                .to_owned()
        };
        match status {
            200..=299 => Ok(json),
            401 => Err(ApiError::Unauthorized),
            404 => Err(ApiError::NotFound(message())),
            429 => Err(ApiError::RateLimited {
                retry_after: Duration::from_secs(retry_after.unwrap_or(30).clamp(1, 600)),
            }),
            400..=499 => Err(ApiError::Rejected(format!("{status}: {}", message()))),
            _ => Err(ApiError::Transient(format!("HTTP {status}: {}", message()))),
        }
    }
}

#[derive(Clone, Copy)]
enum Method {
    Post,
    Patch,
}

/// Page ids come from Notion, but they end up in a URL path: allow only UUID characters.
fn page_path(page_id: &str) -> Result<String, ApiError> {
    let valid = !page_id.is_empty()
        && page_id.len() <= 36
        && page_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if valid {
        Ok(format!("/pages/{page_id}"))
    } else {
        Err(ApiError::Rejected(format!("invalid page id {page_id:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// A fake Notion: answers each request with the next canned
    /// `(status, extra headers, body)` and reports what it received.
    fn fake_notion(
        replies: Vec<(u16, &'static str, String)>,
    ) -> (String, mpsc::Receiver<(String, String, Value)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for (status, headers, body) in replies {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let mut head = String::new();
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut buf = vec![0; len];
                reader.read_exact(&mut buf).unwrap();
                let json = serde_json::from_slice(&buf).unwrap_or(Value::Null);
                tx.send((request_line.trim().to_owned(), head, json))
                    .unwrap();
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                reader.get_mut().write_all(reply.as_bytes()).unwrap();
            }
        });
        (format!("http://{addr}/v1"), rx)
    }

    fn client(base_url: String) -> Client {
        Client {
            base_url,
            ..Client::new("ntn_test")
        }
    }

    #[test]
    fn creates_page_with_auth_and_version_headers() {
        let (url, seen) = fake_notion(vec![(200, "", r#"{"id":"page-123"}"#.into())]);
        let id = client(url)
            .create_page("ds-1", &json!({ "Task": {} }))
            .unwrap();
        assert_eq!(id, "page-123");
        let (line, head, body) = seen.recv().unwrap();
        assert_eq!(line, "POST /v1/pages HTTP/1.1");
        let head = head.to_ascii_lowercase();
        assert!(head.contains("authorization: bearer ntn_test"));
        assert!(head.contains("notion-version: 2025-09-03"));
        assert_eq!(body["parent"]["data_source_id"], "ds-1");
    }

    #[test]
    fn follows_pagination_when_listing_projects() {
        let page = |id: &str, more: bool, cursor: &str| {
            json!({
                "results": [{ "id": id, "properties": {
                    "Name": { "type": "title", "title": [{ "plain_text": id }] }
                }}],
                "has_more": more,
                "next_cursor": if more { json!(cursor) } else { Value::Null },
            })
            .to_string()
        };
        let (url, seen) = fake_notion(vec![
            (200, "", page("a", true, "c2")),
            (200, "", page("b", false, "")),
        ]);
        let projects = client(url).tracked_projects("ds-p").unwrap();
        let names: Vec<_> = projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        let (line, _, first) = seen.recv().unwrap();
        assert_eq!(line, "POST /v1/data_sources/ds-p/query HTTP/1.1");
        assert!(first.get("start_cursor").is_none());
        assert_eq!(seen.recv().unwrap().2["start_cursor"], "c2");
    }

    #[test]
    fn maps_error_statuses() {
        let (url, _seen) = fake_notion(vec![
            (401, "", r#"{"message":"bad token"}"#.into()),
            (404, "", r#"{"message":"gone"}"#.into()),
            (429, "Retry-After: 7\r\n", "{}".into()),
            (400, "", r#"{"message":"Hours is not a number"}"#.into()),
            (502, "", "oops".into()),
            (404, "", "{}".into()),
        ]);
        let c = client(url);
        let id = "42f3edf3-128f-81ca-83ef-c576a2e10c84";
        let props = json!({});
        assert_eq!(c.update_page(id, &props), Err(ApiError::Unauthorized));
        assert_eq!(
            c.update_page(id, &props),
            Err(ApiError::NotFound("gone".into()))
        );
        assert_eq!(
            c.update_page(id, &props),
            Err(ApiError::RateLimited {
                retry_after: Duration::from_secs(7)
            })
        );
        assert_eq!(
            c.update_page(id, &props),
            Err(ApiError::Rejected("400: Hours is not a number".into()))
        );
        assert!(matches!(
            c.update_page(id, &props),
            Err(ApiError::Transient(_))
        ));
        // Trashing a page that's already gone counts as done.
        assert_eq!(c.trash_page(id), Ok(()));
    }

    /// Talks to the real Notion API with a bogus token. Run with
    /// `cargo test -- --ignored live_` to check TLS, headers and error mapping.
    #[test]
    #[ignore = "needs network access to api.notion.com"]
    fn live_bad_token_is_unauthorized() {
        let result =
            Client::new("ntn_invalid").tracked_projects(super::super::PROJECTS_DATA_SOURCE);
        assert_eq!(result, Err(ApiError::Unauthorized));
    }

    #[test]
    fn page_path_accepts_only_uuids() {
        assert!(page_path("42f3edf3-128f-81ca-83ef-c576a2e10c84").is_ok());
        assert!(page_path("42f3edf3128f81ca83efc576a2e10c84").is_ok());
        assert!(page_path("../users").is_err());
        assert!(page_path("").is_err());
    }
}
