//! Local Git clone cache for the repositories the AI investigation reads.
//! Clones are shallow, blob-filtered and sparsely checked out so large assets
//! never travel over the slow link; every investigation refreshes its clone
//! before the first tool call.

use crate::get_setting;
use rusqlite::Connection;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::Mutex;

pub const MAX_TREE_ENTRIES: usize = 400;
pub const MAX_FILE_CHARS: usize = 16 * 1024;
pub const MAX_SEARCH_RESULTS: usize = 10;

const GIT_ATTEMPTS: usize = 3;
const CLONE_TIMEOUT_SECS: u64 = 900;
const CHECKOUT_TIMEOUT_SECS: u64 = 900;
const FETCH_TIMEOUT_SECS: u64 = 300;
const RESET_TIMEOUT_SECS: u64 = 60;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SEARCH_SNIPPET_CHARS: usize = 240;

/// Files with these extensions are binary assets; they are excluded from the
/// sparse checkout so the clone only transfers source code.
const SKIP_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".ico", ".icns", ".tif", ".tiff", ".psd",
    ".psb", ".ai", ".pdf", ".mp4", ".mov", ".avi", ".mkv", ".webm", ".mpg", ".mpeg", ".flv",
    ".mp3", ".wav", ".m4a", ".zip", ".7z", ".rar", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".apk",
    ".aab", ".aar", ".jar", ".war", ".ipa", ".exe", ".msi", ".dmg", ".pkg", ".deb", ".rpm", ".dll",
    ".so", ".dylib", ".a", ".lib", ".bin", ".hex", ".o", ".obj", ".class", ".pyc", ".ttf", ".otf",
    ".ttc", ".woff", ".woff2", ".eot", ".icc", ".icm", ".fbx", ".blend", ".stl", ".glb",
];

/// Cache root: the `repo_cache_dir` setting when present, otherwise
/// `~/.cache/kb-repos`.
pub fn cache_root(conn: &Connection) -> PathBuf {
    if let Some(configured) = get_setting(conn, "repo_cache_dir") {
        let configured = configured.trim();
        if !configured.is_empty() {
            return PathBuf::from(configured);
        }
    }
    match std::env::var("HOME") {
        Ok(home) if !home.trim().is_empty() => PathBuf::from(home).join(".cache").join("kb-repos"),
        _ => PathBuf::from("repo-cache"),
    }
}

/// Clones or refreshes `full_name` and returns the local checkout path.
pub async fn ensure_latest(root: &Path, full_name: &str) -> Result<PathBuf, String> {
    let remote = format!("https://github.com/{}.git", full_name);
    ensure_latest_from(root, full_name, &remote).await
}

pub async fn ensure_latest_from(
    root: &Path,
    full_name: &str,
    remote: &str,
) -> Result<PathBuf, String> {
    let directory = dir_name(full_name)?;
    let path = root.join(directory);
    let _guard = fetch_lock().lock().await;

    let mut healthy = path.join(".git").is_dir();
    if healthy {
        let head = git_output(
            &configured_args(&["rev-parse", "--verify", "--quiet", "HEAD"]),
            Some(&path),
            30,
            None,
        )
        .await;
        healthy = matches!(head, Ok(outcome) if outcome.success);
    }

    if healthy {
        run_git_with_retries(
            &configured_args(&["fetch", "--depth", "1", "--quiet", "origin", "HEAD"]),
            Some(&path),
            FETCH_TIMEOUT_SECS,
            None,
        )
        .await
        .map_err(|error| format!("更新本地代码副本失败：{}", error))?;
        run_git(
            &["reset", "--hard", "--quiet", "FETCH_HEAD"],
            Some(&path),
            RESET_TIMEOUT_SECS,
            None,
        )
        .await
        .map_err(|error| format!("更新本地代码副本失败：{}", error))?;
        return Ok(path);
    }

    tokio::fs::create_dir_all(root)
        .await
        .map_err(|error| format!("无法创建代码缓存目录：{}", error))?;
    let path_text = path.to_string_lossy().to_string();
    let mut last_error = String::new();
    let mut cloned = false;
    for attempt in 1..=GIT_ATTEMPTS {
        if path.exists() {
            tokio::fs::remove_dir_all(&path)
                .await
                .map_err(|error| format!("清理损坏的本地副本失败：{}", error))?;
        }
        match run_git(
            &configured_args(&[
                "clone",
                "--depth",
                "1",
                "--filter=blob:none",
                "--sparse",
                "--quiet",
                remote,
                &path_text,
            ]),
            None,
            CLONE_TIMEOUT_SECS,
            None,
        )
        .await
        {
            Ok(_) => {
                cloned = true;
                break;
            }
            Err(error) => {
                last_error = error;
                if attempt < GIT_ATTEMPTS {
                    tokio::time::sleep(Duration::from_secs(10 * attempt as u64)).await;
                }
            }
        }
    }
    if !cloned {
        return Err(format!("首次克隆代码仓库失败：{}", last_error));
    }

    let mut patterns = String::from("/*\n");
    for extension in SKIP_EXTENSIONS {
        patterns.push('!');
        patterns.push('*');
        patterns.push_str(extension);
        patterns.push('\n');
    }
    run_git_with_retries(
        &["sparse-checkout", "set", "--no-cone", "--stdin"],
        Some(&path),
        CHECKOUT_TIMEOUT_SECS,
        Some(&patterns),
    )
    .await
    .map_err(|error| format!("初始化本地检出失败：{}", error))?;
    Ok(path)
}

fn dir_name(full_name: &str) -> Result<String, String> {
    let trimmed = full_name.trim();
    let mut parts = trimmed.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(format!("仓库名不合法：{}", trimmed));
    };
    if !valid_part(owner) || !valid_part(repo) {
        return Err(format!("仓库名不合法：{}", trimmed));
    }
    Ok(format!("{}__{}", owner, repo))
}

fn valid_part(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
}

/// All tracked files at HEAD with their blob sizes, straight from the local
/// object database (no network, includes assets skipped by the checkout).
pub fn list_files(dir: &Path) -> Result<(Vec<(String, u64)>, bool), String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-tree", "-r", "-l", "-z", "HEAD"])
        .output()
        .map_err(|error| format!("无法读取本地代码副本：{}", error))?;
    if !output.status.success() {
        return Err(format!(
            "无法列出仓库文件：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();
    let mut truncated = false;
    for item in raw.split('\0') {
        if item.is_empty() {
            continue;
        }
        let Some((meta, path)) = item.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split_whitespace();
        let _mode = fields.next();
        let kind = fields.next().unwrap_or("");
        let _oid = fields.next();
        if kind != "blob" || path.is_empty() {
            continue;
        }
        if entries.len() >= MAX_TREE_ENTRIES {
            truncated = true;
            break;
        }
        let size = fields
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        entries.push((path.to_string(), size));
    }
    Ok((entries, truncated))
}

/// Reads one text file from the local checkout, refusing paths outside the
/// repository and binary or oversized files.
pub fn read_file(dir: &Path, path: &str) -> Result<String, String> {
    let relative = relative_path(path)?;
    let display = relative.to_string_lossy().to_string();
    let full = dir.join(&relative);
    let canonical_root = dir
        .canonicalize()
        .map_err(|error| format!("读取本地代码副本失败：{}", error))?;
    let canonical = match full.canonicalize() {
        Ok(value) => value,
        Err(_) => {
            return Err(if is_tracked(dir, &display) {
                format!("{} 是图片或二进制资源，已从本地副本跳过，无法读取", display)
            } else {
                format!("文件不存在：{}", display)
            });
        }
    };
    if !canonical.starts_with(&canonical_root) {
        return Err("路径超出仓库范围".to_string());
    }
    let metadata =
        std::fs::metadata(&canonical).map_err(|error| format!("读取文件失败：{}", error))?;
    if metadata.is_dir() {
        return Err(format!("{} 是目录，不能读取", display));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(format!("文件过大（{} 字节），已跳过", metadata.len()));
    }
    let bytes = std::fs::read(&canonical).map_err(|error| format!("读取文件失败：{}", error))?;
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return Err(format!("{} 是二进制文件，无法读取", display));
    }
    Ok(truncate_chars(
        &String::from_utf8_lossy(&bytes),
        MAX_FILE_CHARS,
    ))
}

fn relative_path(path: &str) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("read_file 需要提供 path 参数".to_string());
    }
    let mut clean = PathBuf::new();
    for component in Path::new(trimmed).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            _ => return Err("路径不合法：只能是仓库内的相对路径".to_string()),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("路径不合法：只能是仓库内的相对路径".to_string());
    }
    Ok(clean)
}

fn is_tracked(dir: &Path, path: &str) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-files", "--error-unmatch", "--", path])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub path: String,
    pub line: String,
    pub text: String,
}

/// Case-insensitive literal search over the checked-out source files.
pub async fn search_code(dir: &Path, query: &str) -> Result<(Vec<SearchHit>, bool), String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("search_code 需要提供 query 参数".to_string());
    }
    if query.chars().count() > 100 {
        return Err("搜索关键词过长（最多 100 个字符）".to_string());
    }
    if query.contains('\n') || query.contains('\0') {
        return Err("搜索关键词不能包含换行".to_string());
    }
    let outcome = git_output(
        &["grep", "-n", "-I", "-i", "-F", "-e", query],
        Some(dir),
        RESET_TIMEOUT_SECS,
        None,
    )
    .await?;
    match outcome.code {
        Some(0) => {}
        Some(1) => return Ok((Vec::new(), false)),
        _ => {
            return Err(format!(
                "搜索失败：{}",
                truncate_chars(outcome.stderr.trim(), 400)
            ));
        }
    }
    let mut hits = Vec::new();
    let mut more = false;
    // Host git 2.34 has no `grep -m`, so cap two matches per file here.
    let mut per_file: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for line in outcome.stdout.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(path), Some(number), Some(text)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let seen = per_file.entry(path).or_insert(0);
        if *seen >= 2 {
            more = true;
            continue;
        }
        if hits.len() >= MAX_SEARCH_RESULTS {
            more = true;
            break;
        }
        *seen += 1;
        hits.push(SearchHit {
            path: path.to_string(),
            line: number.to_string(),
            text: truncate_chars(text.trim(), MAX_SEARCH_SNIPPET_CHARS),
        });
    }
    Ok((hits, more))
}

fn fetch_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn configured_args<'a>(rest: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "-c",
        "http.version=HTTP/1.1",
        "-c",
        "protocol.file.allow=always",
        "-c",
        "http.lowSpeedLimit=1000",
        "-c",
        "http.lowSpeedTime=60",
    ];
    args.extend_from_slice(rest);
    args
}

struct GitOutcome {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

async fn git_output(
    args: &[&str],
    dir: Option<&Path>,
    timeout_secs: u64,
    stdin_text: Option<&str>,
) -> Result<GitOutcome, String> {
    let mut command = tokio::process::Command::new("git");
    command.args(args);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.kill_on_drop(true);
    command.stdin(if stdin_text.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    });
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("无法运行 git：{}", error))?;
    if let Some(text) = stdin_text {
        use tokio::io::AsyncWriteExt;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "无法写入 git 输入".to_string())?;
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|error| format!("无法写入 git 输入：{}", error))?;
        drop(stdin);
    }
    let output = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait_with_output())
        .await
        .map_err(|_| {
            format!(
                "git {} 超时（{} 秒）",
                args.first().copied().unwrap_or(""),
                timeout_secs
            )
        })?
        .map_err(|error| format!("git 运行失败：{}", error))?;
    Ok(GitOutcome {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

async fn run_git_with_retries(
    args: &[&str],
    dir: Option<&Path>,
    timeout_secs: u64,
    stdin_text: Option<&str>,
) -> Result<String, String> {
    let mut last_error = String::new();
    for attempt in 1..=GIT_ATTEMPTS {
        match run_git(args, dir, timeout_secs, stdin_text).await {
            Ok(output) => return Ok(output),
            Err(error) => {
                last_error = error;
                if attempt < GIT_ATTEMPTS {
                    tokio::time::sleep(Duration::from_secs(5 * attempt as u64)).await;
                }
            }
        }
    }
    Err(last_error)
}

async fn run_git(
    args: &[&str],
    dir: Option<&Path>,
    timeout_secs: u64,
    stdin_text: Option<&str>,
) -> Result<String, String> {
    let outcome = git_output(args, dir, timeout_secs, stdin_text).await?;
    if !outcome.success {
        let detail = outcome.stderr.trim();
        let detail = if detail.is_empty() {
            String::new()
        } else {
            format!("：{}", truncate_chars(detail, 400))
        };
        return Err(format!(
            "git {} 失败{}",
            args.first().copied().unwrap_or(""),
            detail
        ));
    }
    Ok(outcome.stdout)
}

fn truncate_chars(value: &str, maximum: usize) -> String {
    if value.chars().count() <= maximum {
        return value.to_string();
    }
    value.chars().take(maximum).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    struct TempTree(PathBuf);

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_root(tag: &str) -> TempTree {
        let path = std::env::temp_dir().join(format!("kb-{}-{}", tag, uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        TempTree(path)
    }

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {:?} failed", args);
    }

    fn build_source(root: &Path) -> PathBuf {
        let source = root.join("source");
        std::fs::create_dir_all(source.join("src")).unwrap();
        std::fs::create_dir_all(source.join("docs")).unwrap();
        run(&source, &["init", "-q"]);
        run(&source, &["config", "uploadpack.allowFilter", "true"]);
        std::fs::write(source.join("src/main.rs"), "fn main() { /* needle */ }\n").unwrap();
        std::fs::write(source.join("docs/shot.png"), "not really a png").unwrap();
        run(&source, &["add", "-A"]);
        run(&source, &["commit", "-qm", "init"]);
        source
    }

    #[test]
    fn dir_names_are_validated() {
        assert_eq!(dir_name("owner/repo").unwrap(), "owner__repo");
        assert!(dir_name("owner").is_err());
        assert!(dir_name("owner/repo/extra").is_err());
        assert!(dir_name("../repo").is_err());
        assert!(dir_name("owner/..").is_err());
    }

    #[test]
    fn cache_root_prefers_setting() {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::db::initialize(&mut conn).unwrap();
        let default = cache_root(&conn);
        assert!(default.to_string_lossy().contains("kb-repos"));
        crate::set_setting(&conn, "repo_cache_dir", "/tmp/kb-test-cache").unwrap();
        assert_eq!(cache_root(&conn), PathBuf::from("/tmp/kb-test-cache"));
    }

    #[tokio::test]
    async fn clone_refresh_and_local_tools() {
        if !git_available() {
            return;
        }
        let root = temp_root("repo");
        let source = build_source(&root.0);
        let cache = root.0.join("cache");
        let remote = format!("file://{}", source.to_string_lossy());

        let repo = ensure_latest_from(&cache, "owner/repo", &remote)
            .await
            .unwrap();
        assert!(repo.join("src/main.rs").exists());
        assert!(
            !repo.join("docs/shot.png").exists(),
            "binary assets must stay out of the checkout"
        );

        let (entries, truncated) = list_files(&repo).unwrap();
        assert!(!truncated);
        assert!(entries
            .iter()
            .any(|(path, size)| path == "docs/shot.png" && *size == 16));
        assert!(entries.iter().any(|(path, _)| path == "src/main.rs"));

        assert!(read_file(&repo, "src/main.rs").unwrap().contains("needle"));
        let error = read_file(&repo, "docs/shot.png").unwrap_err();
        assert!(error.contains("跳过"), "unexpected error: {}", error);
        assert!(read_file(&repo, "../Cargo.toml").is_err());
        assert!(read_file(&repo, "/etc/passwd").is_err());

        let (hits, more) = search_code(&repo, "needle").await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "src/main.rs");
        assert_eq!(hits[0].line, "1");
        assert!(!more);
        let (empty, _) = search_code(&repo, "zzz-not-present").await.unwrap();
        assert!(empty.is_empty());

        std::fs::write(
            source.join("src/main.rs"),
            "fn main() { /* refreshed */ }\n",
        )
        .unwrap();
        run(&source, &["add", "-A"]);
        run(&source, &["commit", "-qm", "update"]);
        ensure_latest_from(&cache, "owner/repo", &remote)
            .await
            .unwrap();
        assert!(read_file(&repo, "src/main.rs")
            .unwrap()
            .contains("refreshed"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_file_rejects_symlink_escape() {
        if !git_available() {
            return;
        }
        let root = temp_root("symlink");
        let source = build_source(&root.0);
        std::os::unix::fs::symlink("/etc/hosts", source.join("src/escape.txt")).unwrap();
        run(&source, &["add", "-A"]);
        run(&source, &["commit", "-qm", "symlink"]);
        let cache = root.0.join("cache");
        let remote = format!("file://{}", source.to_string_lossy());
        let repo = ensure_latest_from(&cache, "owner/repo", &remote)
            .await
            .unwrap();
        let error = read_file(&repo, "src/escape.txt").unwrap_err();
        assert!(error.contains("仓库范围"), "unexpected error: {}", error);
    }
}
