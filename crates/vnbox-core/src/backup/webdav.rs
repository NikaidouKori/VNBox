//! WebDAV 云端备份客户端：目录逐级创建、流式上传 / 下载备份包、PROPFIND 历史列表解析与远端删除。

use std::fmt;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use percent_encoding::percent_decode_str;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE};
use reqwest::{Method, RequestBuilder, Response, StatusCode, Url};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio::io::AsyncWriteExt;

use super::BACKUP_FILENAME_FORMAT;
use crate::error::{CoreError, CoreResult};
use crate::models::WebDavSyncSettings;
use crate::util::is_safe_filename;

pub const DEFAULT_REMOTE_PATH: &str = "/VNBox/Backups";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const META_TIMEOUT: Duration = Duration::from_secs(20);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:getcontentlength/>
    <d:getlastmodified/>
    <d:resourcetype/>
  </d:prop>
</d:propfind>"#;

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("VNBox/0.1")
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .expect("failed to initialize WebDAV HTTP client")
});

/// 远端 WebDAV 目录中的单个备份压缩包条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBackupEntry {
    pub filename: String,
    pub size_bytes: Option<i64>,
    /// 优先取 WebDAV `getlastmodified`，缺失时从文件名解析。
    pub modified_at: Option<DateTime<Utc>>,
}

/// 已校验配置的 WebDAV 客户端，所有远端操作都限定在 `remote_path` 目录内。
#[derive(Clone)]
pub struct WebDavClient {
    server: Url,
    username: String,
    password: String,
    segments: Vec<String>,
}

impl fmt::Debug for WebDavClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebDavClient")
            .field("server", &self.server)
            .field("username", &self.username)
            .field(
                "password",
                &if self.password.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("segments", &self.segments)
            .finish()
    }
}

fn parse_remote_segments(raw_path: &str) -> CoreResult<Vec<String>> {
    let trimmed = raw_path.trim();
    let effective = if trimmed.is_empty() {
        DEFAULT_REMOTE_PATH
    } else {
        trimmed
    };
    let mut segments = Vec::new();
    for seg in effective.split(['/', '\\']).map(str::trim) {
        match seg {
            "" | "." => {}
            ".." => return Err("远端路径不能包含「..」上级目录段。".into()),
            _ => segments.push(seg.to_string()),
        }
    }
    Ok(segments)
}

fn http_error(action: &str, status: StatusCode) -> CoreError {
    let code = status.as_u16();
    match code {
        401 | 403 => format!("WebDAV 认证未通过（HTTP {code}），请核对账号或应用专用密码。"),
        404 => format!("{action}失败（HTTP 404）：远端路径不存在，请检查服务器根地址配置。"),
        405 => format!("{action}被服务器拒绝（HTTP 405），请确认服务器地址指向 WebDAV 端点。"),
        507 => format!("{action}失败（HTTP 507）：云端存储空间不足。"),
        _ => format!("{action}失败（HTTP {code}）。"),
    }
    .into()
}

fn ensure_status(
    resp: &Response,
    action: &str,
    accept: impl Fn(StatusCode) -> bool,
) -> CoreResult<()> {
    let status = resp.status();
    if status.is_success() || accept(status) {
        Ok(())
    } else {
        Err(http_error(action, status))
    }
}

impl WebDavClient {
    pub fn new(sync: &WebDavSyncSettings) -> CoreResult<Self> {
        let server_url = sync.server_url.trim();
        if server_url.is_empty() {
            return Err("请先填写 WebDAV 服务器地址（以 http:// 或 https:// 开头）。".into());
        }
        let server = Url::parse(server_url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .ok_or("服务器地址格式无效，请输入完整的 http(s):// 地址。")?;
        let (username, password) = (sync.username.trim(), sync.password.trim());
        if username.is_empty() || password.is_empty() {
            return Err("请填写完整的 WebDAV 账号与应用密码。".into());
        }
        Ok(Self {
            server,
            username: username.to_string(),
            password: password.to_string(),
            segments: parse_remote_segments(&sync.remote_path)?,
        })
    }

    /// 远端备份目录的展示路径，如 `/VNBox/Backups`。
    pub fn remote_display_path(&self) -> String {
        format!("/{}", self.segments.join("/"))
    }

    /// 拼接前 `depth` 级远端目录（带末尾斜杠）或其中文件的 URL，各路径段自动百分号编码。
    fn url(&self, depth: usize, file: Option<&str>) -> Url {
        let mut url = self.server.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty()
                .extend(&self.segments[..depth])
                .push(file.unwrap_or(""));
        }
        url
    }

    fn file_url(&self, filename: &str) -> CoreResult<Url> {
        if !is_safe_filename(filename) {
            return Err("无效的远端备份文件名。".into());
        }
        Ok(self.url(self.segments.len(), Some(filename)))
    }

    fn request(&self, method: Method, url: Url, timeout: Duration) -> RequestBuilder {
        HTTP.request(method, url)
            .timeout(timeout)
            .basic_auth(&self.username, Some(&self.password))
    }

    fn propfind(&self, url: Url, depth: &'static str, timeout: Duration) -> RequestBuilder {
        let method = Method::from_bytes(b"PROPFIND").expect("valid PROPFIND method");
        self.request(method, url, timeout)
            .header("Depth", depth)
            .header(CONTENT_TYPE, "application/xml; charset=utf-8")
            .body(PROPFIND_BODY)
    }

    async fn send(req: RequestBuilder, action: &str) -> CoreResult<Response> {
        req.send()
            .await
            .map_err(|e| format!("{action}失败：无法连接 WebDAV 服务器（{e}）").into())
    }

    /// 测试账号连接：对服务器根地址发送 `PROPFIND Depth: 0`。
    pub async fn check_connection(&self) -> CoreResult<()> {
        let req = self.propfind(self.server.clone(), "0", PROBE_TIMEOUT);
        let resp = Self::send(req, "连接测试").await?;
        ensure_status(&resp, "连接测试", |_| false)
    }

    async fn dir_exists(&self, depth: usize) -> CoreResult<bool> {
        let req = self.propfind(self.url(depth, None), "0", META_TIMEOUT);
        let status = Self::send(req, "访问远端目录").await?.status();
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(http_error("访问远端目录", status));
        }
        Ok(status.is_success())
    }

    /// 确保远端备份目录存在；不存在时逐级发送 `MKCOL` 创建。
    pub async fn ensure_dir(&self) -> CoreResult<()> {
        if self.dir_exists(self.segments.len()).await? {
            return Ok(());
        }
        let mkcol = Method::from_bytes(b"MKCOL").expect("valid MKCOL method");
        for depth in 1..=self.segments.len() {
            if self.dir_exists(depth).await? {
                continue;
            }
            let req = self.request(mkcol.clone(), self.url(depth, None), META_TIMEOUT);
            let resp = Self::send(req, "创建远端目录").await?;
            // 目录已存在时服务器返回 405
            ensure_status(&resp, "创建远端目录", |s| {
                s == StatusCode::METHOD_NOT_ALLOWED
            })
            .map_err(|e| {
                format!(
                    "{}（目录 /{}）",
                    e.as_str(),
                    self.segments[..depth].join("/")
                )
            })?;
        }
        Ok(())
    }

    pub async fn upload(&self, filename: &str, local: &Path) -> CoreResult<()> {
        let url = self.file_url(filename)?;
        let file = tokio::fs::File::open(local)
            .await
            .map_err(|e| format!("读取本地备份包失败：{e}"))?;
        let len = file
            .metadata()
            .await
            .map_err(|e| format!("读取备份包大小失败：{e}"))?
            .len();
        let req = self
            .request(Method::PUT, url, TRANSFER_TIMEOUT)
            .header(CONTENT_TYPE, "application/zip")
            .header(CONTENT_LENGTH, len)
            .body(file);
        let resp = Self::send(req, "上传备份包").await?;
        ensure_status(&resp, "上传备份包", |_| false)
    }

    pub async fn download(&self, filename: &str, dest: &Path) -> CoreResult<()> {
        let req = self.request(Method::GET, self.file_url(filename)?, TRANSFER_TIMEOUT);
        let mut resp = Self::send(req, "下载云端备份").await?;
        ensure_status(&resp, "下载云端备份", |_| false)?;
        let expected_len = resp.content_length();

        let write_result: CoreResult<u64> = async {
            let mut out = tokio::fs::File::create(dest)
                .await
                .map_err(|e| format!("创建本地临时下载文件失败：{e}"))?;
            let mut written: u64 = 0;
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("接收云端备份数据中断：{e}"))?
            {
                out.write_all(&chunk)
                    .await
                    .map_err(|e| format!("写入本地临时备份文件失败：{e}"))?;
                written += chunk.len() as u64;
            }
            out.flush()
                .await
                .map_err(|e| format!("写入本地临时备份文件失败：{e}"))?;
            Ok(written)
        }
        .await;

        let written = match write_result {
            Ok(n) => n,
            Err(err) => {
                let _ = tokio::fs::remove_file(dest).await;
                return Err(err);
            }
        };
        if written == 0 {
            let _ = tokio::fs::remove_file(dest).await;
            return Err("下载的云端备份文件为空。".into());
        }
        if let Some(expected) = expected_len
            && written != expected
        {
            let _ = tokio::fs::remove_file(dest).await;
            return Err(format!(
                "下载云端备份不完整（已接收 {written} / 预期 {expected} 字节），请重试。"
            )
            .into());
        }
        Ok(())
    }

    /// 查询远端目录中的 `.zip` 备份包，按时间由新到旧排序；目录尚未创建时返回空列表。
    pub async fn list_backups(&self) -> CoreResult<Vec<RemoteBackupEntry>> {
        let dir = self.url(self.segments.len(), None);
        let resp = Self::send(
            self.propfind(dir.clone(), "1", META_TIMEOUT),
            "获取云端备份列表",
        )
        .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(Vec::new());
        }
        ensure_status(&resp, "获取云端备份列表", |_| false)?;
        let xml = resp
            .text()
            .await
            .map_err(|e| format!("读取云端目录响应失败：{e}"))?;
        parse_backup_listing(&xml, &dir)
    }

    pub async fn delete(&self, filename: &str) -> CoreResult<()> {
        let req = self.request(Method::DELETE, self.file_url(filename)?, META_TIMEOUT);
        let resp = Self::send(req, "删除云端备份").await?;
        ensure_status(&resp, "删除云端备份", |s| s == StatusCode::NOT_FOUND)
    }
}

#[derive(Deserialize)]
struct Multistatus {
    #[serde(rename = "response", default)]
    responses: Vec<DavResponse>,
}

#[derive(Deserialize)]
struct DavResponse {
    href: String,
    #[serde(default)]
    propstat: Vec<PropStat>,
}

#[derive(Deserialize)]
struct PropStat {
    #[serde(default)]
    prop: Prop,
}

/// 属性值一律按字符串读取：服务器常在 404 propstat 中返回空元素，按数字反序列化会导致整体解析失败。
#[derive(Deserialize, Default)]
#[serde(default)]
struct Prop {
    getcontentlength: Option<String>,
    getlastmodified: Option<String>,
    resourcetype: Option<ResourceType>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ResourceType {
    collection: Option<IgnoredAny>,
}

fn parse_http_date(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    DateTime::parse_from_rfc2822(raw)
        .or_else(|_| DateTime::parse_from_rfc3339(raw))
        .ok()
        .map(|dt| dt.to_utc())
}

/// 从 `vnbox-backup-YYYYMMDD-HHMMSS.zip`（本地时间）提取兜底时间。
fn backup_time_from_filename(filename: &str) -> Option<DateTime<Utc>> {
    let naive = NaiveDateTime::parse_from_str(filename, BACKUP_FILENAME_FORMAT).ok()?;
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map(|dt| dt.to_utc())
}

/// 解析 href（绝对 URL 或路径）中最后一段并百分号解码；目录或不安全的文件名返回 `None`。
fn href_filename(href: &str, dir: &Url) -> Option<String> {
    let url = dir.join(href.trim()).ok()?;
    let raw = url.path_segments()?.next_back().filter(|s| !s.is_empty())?;
    let name = percent_decode_str(raw)
        .decode_utf8_lossy()
        .trim()
        .to_string();
    is_safe_filename(&name).then_some(name)
}

/// 解析 `PROPFIND`（`Depth: 1`）返回的 multistatus XML，提取所有 `.zip` 备份包并按时间由新到旧排序。
fn parse_backup_listing(xml: &str, dir: &Url) -> CoreResult<Vec<RemoteBackupEntry>> {
    let status: Multistatus =
        quick_xml::de::from_str(xml).map_err(|e| format!("解析云端目录响应失败：{e}"))?;
    let mut entries: Vec<RemoteBackupEntry> = Vec::new();
    for resp in status.responses {
        let props = || resp.propstat.iter().map(|p| &p.prop);
        if props().any(|p| {
            p.resourcetype
                .as_ref()
                .is_some_and(|r| r.collection.is_some())
        }) {
            continue;
        }
        let Some(filename) = href_filename(&resp.href, dir) else {
            continue;
        };
        if !filename.to_ascii_lowercase().ends_with(".zip")
            || entries.iter().any(|e| e.filename == filename)
        {
            continue;
        }
        entries.push(RemoteBackupEntry {
            size_bytes: props()
                .find_map(|p| p.getcontentlength.as_deref()?.trim().parse().ok())
                .filter(|&n: &i64| n >= 0),
            modified_at: props()
                .find_map(|p| parse_http_date(p.getlastmodified.as_deref()?))
                .or_else(|| backup_time_from_filename(&filename)),
            filename,
        });
    }
    entries.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.filename.cmp(&a.filename))
    });
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(server_url: &str) -> WebDavClient {
        WebDavClient::new(&WebDavSyncSettings {
            enabled: true,
            server_url: server_url.into(),
            username: "kori".into(),
            password: "app-secret".into(),
            remote_path: "/VNBox/Backups".into(),
            ..WebDavSyncSettings::default()
        })
        .unwrap()
    }

    #[test]
    fn builds_urls_with_or_without_base_trailing_slash() {
        for base in [
            "https://dav.jianguoyun.com/dav/",
            "https://dav.jianguoyun.com/dav",
        ] {
            let c = client(base);
            assert_eq!(
                c.url(2, None).as_str(),
                "https://dav.jianguoyun.com/dav/VNBox/Backups/"
            );
            assert_eq!(
                c.file_url("vnbox-backup-20261128-145500.zip")
                    .unwrap()
                    .as_str(),
                "https://dav.jianguoyun.com/dav/VNBox/Backups/vnbox-backup-20261128-145500.zip"
            );
        }
        assert!(client("https://a.com/dav").file_url("../x.zip").is_err());
        let debug_str = format!("{:?}", client("https://a.com/dav"));
        assert!(!debug_str.contains("app-secret"));
        assert!(debug_str.contains("[REDACTED]"));
    }

    #[test]
    fn rejects_parent_segments_and_defaults_remote_path() {
        assert!(parse_remote_segments("../secret").is_err());
        assert_eq!(
            parse_remote_segments("  ").unwrap(),
            vec!["VNBox", "Backups"]
        );
        assert!(backup_time_from_filename("vnbox-backup-20261128-143015.zip").is_some());
        assert!(backup_time_from_filename("other.zip").is_none());
    }

    #[test]
    fn parses_propfind_multistatus_and_sorts_newest_first() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/dav/VNBox/Backups/</D:href>
    <D:propstat>
      <D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
    <D:propstat>
      <D:prop><D:getcontentlength/></D:prop>
      <D:status>HTTP/1.1 404 Not Found</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/VNBox/Backups/vnbox-backup-20261127-101500.zip</D:href>
    <D:propstat>
      <D:prop>
        <D:getcontentlength>1048576</D:getcontentlength>
        <D:getlastmodified>Fri, 27 Nov 2026 02:15:00 GMT</D:getlastmodified>
        <D:resourcetype/>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>https://dav.jianguoyun.com/dav/VNBox/Backups/%E5%A4%87%E4%BB%BD&amp;1.zip</D:href>
    <D:propstat>
      <D:prop>
        <D:getcontentlength>2097152</D:getcontentlength>
        <D:getlastmodified>Sat, 28 Nov 2026 07:30:00 GMT</D:getlastmodified>
        <D:resourcetype/>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/VNBox/Backups/subfolder.zip</D:href>
    <D:propstat>
      <D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/VNBox/Backups/notes.txt</D:href>
    <D:propstat><D:prop><D:getcontentlength>12</D:getcontentlength></D:prop></D:propstat>
  </D:response>
</D:multistatus>"#;

        let dir = Url::parse("https://dav.jianguoyun.com/dav/VNBox/Backups/").unwrap();
        let list = parse_backup_listing(xml, &dir).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].filename, "备份&1.zip");
        assert_eq!(list[0].size_bytes, Some(2_097_152));
        assert!(list[0].modified_at.is_some());
        assert_eq!(list[1].filename, "vnbox-backup-20261127-101500.zip");
        assert_eq!(list[1].size_bytes, Some(1_048_576));
    }

    #[test]
    fn end_to_end_mkcol_upload_list_download_and_delete() {
        use std::collections::{HashMap, HashSet};
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct MockDav {
            dirs: HashSet<String>,
            files: HashMap<String, Vec<u8>>,
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(MockDav {
            dirs: HashSet::from(["/dav".to_string()]),
            files: HashMap::new(),
        }));

        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    continue;
                }
                let parts: Vec<&str> = req_line.split_whitespace().collect();
                let (method, path) = (
                    parts[0].to_string(),
                    parts[1].trim_end_matches('/').to_string(),
                );

                let (mut content_len, mut depth, mut authed) = (0usize, "0".to_string(), false);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(rest) = lower.strip_prefix("content-length:") {
                        content_len = rest.trim().parse().unwrap_or(0);
                    } else if let Some(rest) = lower.strip_prefix("depth:") {
                        depth = rest.trim().to_string();
                    } else if lower.starts_with("authorization: basic ") {
                        authed = true;
                    }
                }
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);

                let mut st = state.lock().unwrap();
                let (status, resp_body) = match method.as_str() {
                    _ if !authed => ("401 Unauthorized", Vec::new()),
                    "PROPFIND" if !st.dirs.contains(&path) => ("404 Not Found", Vec::new()),
                    "PROPFIND" => {
                        let mut xml = format!(
                            r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>{path}/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>"#
                        );
                        if depth == "1" {
                            for (k, v) in st
                                .files
                                .iter()
                                .filter(|(k, _)| k.starts_with(&format!("{path}/")))
                            {
                                xml.push_str(&format!(
                                    "<d:response><d:href>{k}</d:href><d:propstat><d:prop><d:getcontentlength>{}</d:getcontentlength><d:resourcetype/></d:prop></d:propstat></d:response>",
                                    v.len()
                                ));
                            }
                        }
                        xml.push_str("</d:multistatus>");
                        ("207 Multi-Status", xml.into_bytes())
                    }
                    "MKCOL" => {
                        st.dirs.insert(path);
                        ("201 Created", Vec::new())
                    }
                    "PUT" => {
                        st.files.insert(path, body);
                        ("201 Created", Vec::new())
                    }
                    "GET" => match st.files.get(&path) {
                        Some(bytes) => ("200 OK", bytes.clone()),
                        None => ("404 Not Found", Vec::new()),
                    },
                    "DELETE" => {
                        st.files.remove(&path);
                        ("204 No Content", Vec::new())
                    }
                    _ => ("405 Method Not Allowed", Vec::new()),
                };
                drop(st);

                let mut stream = reader.into_inner();
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&resp_body);
            }
        });

        crate::db::block_on(async {
            let c = client(&format!("http://{addr}/dav/"));
            let name = "vnbox-backup-20261128-150000.zip";

            // 远端目录尚未创建时返回空列表而非报错
            assert!(c.list_backups().await.unwrap().is_empty());
            // 逐级 MKCOL 创建 /dav/VNBox 与 /dav/VNBox/Backups
            c.ensure_dir().await.unwrap();
            c.ensure_dir().await.unwrap();

            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join(name);
            let payload = b"PK\x03\x04mock-zip-archive-payload";
            std::fs::write(&src, payload).unwrap();
            c.upload(name, &src).await.unwrap();

            let listed = c.list_backups().await.unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].filename, name);
            assert_eq!(listed[0].size_bytes, Some(payload.len() as i64));
            assert!(listed[0].modified_at.is_some());

            let dst = tmp.path().join("downloaded.zip");
            c.download(name, &dst).await.unwrap();
            assert_eq!(std::fs::read(&dst).unwrap(), payload);

            c.delete(name).await.unwrap();
            assert!(c.list_backups().await.unwrap().is_empty());
        });
    }

    #[test]
    fn check_connection_rejects_non_webdav_405() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream);
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_len = rest.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body);
                let mut stream = reader.into_inner();
                let _ = stream.write_all(
                    b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });

        crate::db::block_on(async {
            let c = client(&format!("http://{addr}/"));
            let err = c.check_connection().await.unwrap_err();
            assert!(err.as_str().contains("405"), "unexpected error: {err:?}");
        });
    }
}
