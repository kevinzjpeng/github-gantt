mod ai;
mod db;
mod developer_matching;
mod feedback;
mod feishu_report;
mod github;
mod investigation;
mod issue_intelligence;
mod labels;
mod profile_analysis;
mod repo_cache;
mod resources;
mod tasks;
mod triage;

use askama::Template;
use axum::{
    extract::{Form, Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Json, Router,
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use bcrypt::{hash, verify, DEFAULT_COST};
use pulldown_cmark::{html, Parser};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tower_http::services::ServeDir;
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    db: Arc<Mutex<Connection>>,
    feishu_config: FeishuConfig,
    triage_manual_running: Arc<std::sync::atomic::AtomicBool>,
    analysis_running: Arc<std::sync::atomic::AtomicBool>,
    issue_label_running: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone)]
struct FeishuConfig {
    app_id: String,
    app_secret: String,
    redirect_uri: String,
    base_url: String,
}

#[derive(Debug, Deserialize)]
struct ArticleForm {
    title: String,
    content: String,
    author: String,
    categories: Option<String>,
    projects: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProjectForm {
    name: String,
    description: String,
    csrf_token: String,
}

#[derive(Debug, Deserialize)]
struct ProjectDeleteForm {
    csrf_token: String,
}

#[derive(Debug, Deserialize)]
struct ProjectListQuery {
    error: Option<String>,
    notice: Option<String>,
    archived: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LoginForm {
    username: String,
    password: String,
}

#[derive(Debug, Deserialize)]
struct RegisterForm {
    username: String,
    password: String,
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    q: String,
}

#[derive(Debug, Deserialize)]
struct CategoryQuery {
    category: Option<String>,
    author: Option<String>,
    project: Option<String>,
}

#[derive(Debug, Clone)]
struct User {
    id: i64,
    username: String,
    display_name: String,
    role: String,
    feishu_open_id: Option<String>,
    avatar_url: Option<String>,
    en_name: Option<String>,
    github_login: Option<String>,
}

// 飞书 OAuth 相关结构
#[derive(Debug, Deserialize)]
struct FeishuAuthCodeQuery {
    code: String,
    state: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FeishuTokenResponse {
    code: i32,
    #[serde(alias = "msg", alias = "message")]
    msg: String,
    data: Option<FeishuTokenData>,
}

#[derive(Debug, Deserialize)]
struct FeishuTokenData {
    access_token: String,
    token_type: String,
    expires_in: i32,
}

#[derive(Debug, Deserialize)]
struct FeishuUserInfo {
    code: i32,
    #[serde(alias = "msg", alias = "message")]
    msg: String,
    data: Option<FeishuUserData>,
}

#[derive(Debug, Deserialize)]
struct FeishuUserData {
    open_id: String,
    name: String,
    en_name: Option<String>,
    avatar_url: Option<String>,
    email: Option<String>,
}

#[derive(Debug, Clone)]
struct Role {
    id: i64,
    name: String,
    description: String,
    permissions: String,
}

#[derive(Debug, Deserialize)]
struct RoleForm {
    name: String,
    description: String,
    permissions: Vec<String>,
}

#[derive(Debug, Clone)]
struct Article {
    id: i64,
    title: String,
    content: String,
    summary: String,
    author: String,
    author_avatar_url: Option<String>,
    created_at: String,
    updated_at: String,
    categories: Vec<String>,
    tags: Vec<String>,
    images: Vec<String>,
    projects: Vec<String>,
}

#[derive(Debug, Clone)]
struct MediaFile {
    id: i64,
    name: String,
    path: String,
    size: i64,
    media_type: String,
    uploaded_at: String,
    size_formatted: String,
    thumbnails: Vec<MediaThumbnail>,
    referenced_by: Vec<(i64, String)>,
}

#[derive(Debug, Clone)]
struct MediaThumbnail {
    id: i64,
    name: String,
    path: String,
    size: i64,
    size_formatted: String,
}

fn get_media_type(filename: &str) -> String {
    let ext = filename.split('.').last().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" => "image".to_string(),
        "mp4" | "avi" | "mov" | "wmv" | "flv" | "webm" | "mkv" => "video".to_string(),
        "mp3" | "wav" | "ogg" | "flac" | "aac" | "m4a" => "audio".to_string(),
        _ => "file".to_string(),
    }
}

fn format_size(size: i64) -> String {
    if size < 1024 {
        format!("{} B", size)
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}

fn generate_summary(content: &str, max_len: usize) -> String {
    // Strip Markdown formatting
    let stripped = strip_markdown(content);

    // Take first paragraph or first max_len chars
    let first_para = stripped.split("\n\n").next().unwrap_or(&stripped);
    let clean = first_para.trim().replace('\n', " ");
    if clean.len() <= max_len {
        clean
    } else {
        let truncated: String = clean.chars().take(max_len).collect();
        format!("{}...", truncated)
    }
}

fn strip_markdown(text: &str) -> String {
    let mut result = text.to_string();

    // Remove headers (#, ##, ###, etc.)
    let header_re = regex::Regex::new(r"(?m)^#+\s+").unwrap();
    result = header_re.replace_all(&result, "").to_string();

    // Remove bold (**text** or __text__)
    let bold_re = regex::Regex::new(r"\*\*([^*]+)\*\*|__([^_]+)__").unwrap();
    result = bold_re.replace_all(&result, "$1$2").to_string();

    // Remove italic (*text* or _text_)
    let italic_re = regex::Regex::new(r"\*([^*]+)\*|_([^_]+)_").unwrap();
    result = italic_re.replace_all(&result, "$1$2").to_string();

    // Remove links [text](url)
    let link_re = regex::Regex::new(r"\[([^\]]+)\]\([^)]+\)").unwrap();
    result = link_re.replace_all(&result, "$1").to_string();

    // Remove images ![alt](url)
    let image_re = regex::Regex::new(r"!\[[^\]]*\]\([^)]+\)").unwrap();
    result = image_re.replace_all(&result, "").to_string();

    // Remove code blocks (```code```)
    let code_block_re = regex::Regex::new(r"```[\s\S]*?```").unwrap();
    result = code_block_re.replace_all(&result, "").to_string();

    // Remove inline code (`code`)
    let inline_code_re = regex::Regex::new(r"`([^`]+)`").unwrap();
    result = inline_code_re.replace_all(&result, "$1").to_string();

    // Remove blockquotes (>)
    let blockquote_re = regex::Regex::new(r"(?m)^>\s+").unwrap();
    result = blockquote_re.replace_all(&result, "").to_string();

    // Remove list markers (-, *, +, 1., 2., etc.)
    let list_re = regex::Regex::new(r"(?m)^[\s]*[-*+]\s+|^[\s]*\d+\.\s+").unwrap();
    result = list_re.replace_all(&result, "").to_string();

    // Remove horizontal rules (---, ***, ___)
    let hr_re = regex::Regex::new(r"(?m)^[-*_]{3,}$").unwrap();
    result = hr_re.replace_all(&result, "").to_string();

    result
}

fn get_article_categories(db: &Connection, article_id: i64) -> (Vec<String>, Vec<String>) {
    let mut cats = Vec::new();
    let mut tags = Vec::new();
    if let Ok(mut stmt) = db.prepare(
        "SELECT c.name FROM categories c JOIN article_categories ac ON c.id = ac.category_id WHERE ac.article_id = ?"
    ) {
        if let Ok(rows) = stmt.query_map([article_id], |row| row.get::<_, String>(0)) {
            cats = rows.filter_map(|r| r.ok()).collect();
        }
    }
    if let Ok(mut stmt) = db.prepare(
        "SELECT t.name FROM tags t JOIN article_tags at2 ON t.id = at2.tag_id WHERE at2.article_id = ?"
    ) {
        if let Ok(rows) = stmt.query_map([article_id], |row| row.get::<_, String>(0)) {
            tags = rows.filter_map(|r| r.ok()).collect();
        }
    }
    (cats, tags)
}

fn get_setting(db: &Connection, key: &str) -> Option<String> {
    db.query_row("SELECT value FROM settings WHERE key = ?", [key], |row| {
        row.get::<_, String>(0)
    })
    .ok()
}

fn set_setting(db: &Connection, key: &str, value: &str) -> Result<(), rusqlite::Error> {
    db.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)",
        (key, value),
    )?;
    Ok(())
}

fn get_author_avatar(
    db: &Connection,
    feishu_open_id: Option<&str>,
    author: &str,
) -> Option<String> {
    // First try to find by feishu_open_id
    if let Some(open_id) = feishu_open_id {
        if let Ok(avatar) = db.query_row(
            "SELECT avatar_url FROM users WHERE feishu_open_id = ?",
            [open_id],
            |row| row.get::<_, Option<String>>(0),
        ) {
            if avatar.is_some() {
                return avatar;
            }
        }
    }
    // Fallback to display_name
    db.query_row(
        "SELECT avatar_url FROM users WHERE display_name = ?",
        [author],
        |row| row.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

fn get_all_categories(db: &Connection) -> Vec<String> {
    let mut cats = Vec::new();
    if let Ok(mut stmt) = db.prepare("SELECT name FROM categories ORDER BY name") {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
            cats = rows.filter_map(|r| r.ok()).collect();
        }
    }
    cats
}

fn get_article_projects(db: &Connection, article_id: i64) -> Vec<String> {
    let mut projects = Vec::new();
    if let Ok(mut stmt) = db.prepare(
        "SELECT p.name FROM projects p
         JOIN article_projects ap ON p.id = ap.project_id
         WHERE ap.article_id = ?
         ORDER BY p.name",
    ) {
        if let Ok(rows) = stmt.query_map([article_id], |row| row.get::<_, String>(0)) {
            projects = rows.filter_map(|r| r.ok()).collect();
        }
    }
    projects
}

fn get_all_projects(db: &Connection) -> Vec<String> {
    let mut projects = Vec::new();
    if let Ok(mut stmt) = db.prepare("SELECT name FROM projects ORDER BY name") {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
            projects = rows.filter_map(|r| r.ok()).collect();
        }
    }
    projects
}

fn extract_images_from_content(content: &str) -> Vec<String> {
    let mut images = Vec::new();

    // Extract from Markdown image syntax: ![alt](url)
    let md_re = regex::Regex::new(r"!\[[^\]]*\]\(([^)]+)\)").unwrap();
    for cap in md_re.captures_iter(content) {
        if let Some(url) = cap.get(1) {
            images.push(url.as_str().to_string());
            if images.len() >= 3 {
                break;
            }
        }
    }

    // Extract from HTML img tags: <img src="url">
    if images.len() < 3 {
        let html_re = regex::Regex::new(r#"<img[^>]+src="([^"]+)""#).unwrap();
        for cap in html_re.captures_iter(content) {
            if let Some(url) = cap.get(1) {
                images.push(url.as_str().to_string());
                if images.len() >= 3 {
                    break;
                }
            }
        }
    }

    images
}

fn get_all_roles(db: &Connection) -> Vec<Role> {
    let mut roles = Vec::new();
    if let Ok(mut stmt) =
        db.prepare("SELECT id, name, description, permissions FROM roles ORDER BY id")
    {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok(Role {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2).unwrap_or_default(),
                permissions: row.get(3).unwrap_or_default(),
            })
        }) {
            roles = rows.filter_map(|r| r.ok()).collect();
        }
    }
    roles
}

#[derive(Template)]
#[template(path = "list.html")]
struct ListTemplate {
    articles: Vec<Article>,
    current_user: Option<User>,
    categories: Vec<String>,
    selected_category: Option<String>,
    authors: Vec<String>,
    selected_author: Option<String>,
    projects: Vec<String>,
    selected_project: Option<String>,
    site_title: String,
}

#[derive(Template)]
#[template(path = "view.html")]
struct ViewTemplate {
    article: Article,
    html_content: String,
    current_user: Option<User>,
    can_edit: bool,
    site_title: String,
}

#[derive(Template)]
#[template(path = "edit.html")]
struct EditTemplate {
    article: Option<Article>,
    current_user: Option<User>,
    site_title: String,
    all_categories: Vec<String>,
    all_projects: Vec<String>,
    users: Vec<String>,
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchTemplate {
    query: String,
    articles: Vec<Article>,
    current_user: Option<User>,
    site_title: String,
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    error: Option<String>,
    site_title: String,
}

#[derive(Template)]
#[template(path = "register.html")]
struct RegisterTemplate {
    error: Option<String>,
    site_title: String,
}

#[derive(Template)]
#[template(path = "admin.html")]
struct AdminTemplate {
    users: Vec<User>,
    articles: Vec<Article>,
    current_user: Option<User>,
    site_title: String,
}

#[derive(Template)]
#[template(path = "admin/dashboard.html")]
struct AdminDashboardTemplate {
    current_user: Option<User>,
    user_count: i64,
    article_count: i64,
    category_count: i64,
    role_count: i64,
    github_issue_summary: tasks::TaskSummary,
}

#[derive(Template)]
#[template(path = "admin/users.html")]
struct AdminUsersTemplate {
    current_user: Option<User>,
    users: Vec<User>,
    roles: Vec<Role>,
}

#[derive(Template)]
#[template(path = "admin/roles.html")]
struct AdminRolesTemplate {
    current_user: Option<User>,
    roles: Vec<Role>,
}

#[derive(Template)]
#[template(path = "admin/articles.html")]
struct AdminArticlesTemplate {
    current_user: Option<User>,
    articles: Vec<Article>,
}

#[derive(Template)]
#[template(path = "admin/categories.html")]
struct AdminCategoriesTemplate {
    current_user: Option<User>,
    categories: Vec<String>,
}

#[derive(Template)]
#[template(path = "admin/media.html")]
struct AdminMediaTemplate {
    current_user: Option<User>,
    media_files: Vec<MediaFile>,
    total_count: i64,
    total_size_formatted: String,
}

#[derive(Template)]
#[template(path = "admin/mcp.html")]
struct AdminMcpTemplate {
    current_user: Option<User>,
    mcp_token: Option<String>,
}

#[derive(Template)]
#[template(path = "profile/mcp.html")]
struct ProfileMcpTemplate {
    current_user: Option<User>,
    mcp_token: Option<String>,
}

fn render_markdown(content: &str) -> String {
    let mut options = pulldown_cmark::Options::empty();
    options.insert(pulldown_cmark::Options::ENABLE_TABLES);
    options.insert(pulldown_cmark::Options::ENABLE_STRIKETHROUGH);
    options.insert(pulldown_cmark::Options::ENABLE_TASKLISTS);
    let parser = Parser::new_ext(content, options);
    let mut html_output = String::new();
    html::push_html(&mut html_output, parser);
    html_output
}

fn get_current_user(jar: &CookieJar, state: &AppState) -> Option<User> {
    let token = jar.get("session_token")?.value();
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let result = db.query_row(
        "SELECT user_id FROM sessions WHERE token = ?",
        [token],
        |row| row.get::<_, i64>(0),
    );

    if let Ok(user_id) = result {
        let user_result = db.query_row(
            "SELECT id, username, display_name, role, feishu_open_id, avatar_url, en_name, github_login FROM users WHERE id = ?",
            [user_id],
            |row| {
                Ok(User {
                    id: row.get(0)?,
                    username: row.get(1)?,
                    display_name: row.get(2).unwrap_or_default(),
                    role: row.get(3)?,
                    feishu_open_id: row.get(4)?,
                    avatar_url: row.get(5).unwrap_or_default(),
                    en_name: row.get(6).unwrap_or_default(),
                    github_login: row.get(7)?,
                })
            },
        );
        match user_result {
            Ok(user) => Some(user),
            Err(_) => None,
        }
    } else {
        None
    }
}

fn create_session(db: &Connection, user_id: i64) -> Result<(String, String), String> {
    let session_token = Uuid::new_v4().to_string();
    let csrf_token = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO sessions (token, user_id, csrf_token) VALUES (?1, ?2, ?3)",
        (&session_token, user_id, &csrf_token),
    )
    .map_err(|error| format!("Failed to create session: {}", error))?;
    Ok((session_token, csrf_token))
}

fn current_session_token(jar: &CookieJar) -> Option<String> {
    jar.get("session_token")
        .map(|cookie| cookie.value().to_string())
}

fn get_or_create_csrf_token(db: &Connection, jar: &CookieJar) -> Option<String> {
    let session_token = current_session_token(jar)?;
    let stored = db
        .query_row(
            "SELECT csrf_token FROM sessions WHERE token = ?1",
            [&session_token],
            |row| row.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .filter(|token| !token.is_empty());

    if let Some(token) = stored {
        return Some(token);
    }

    let token = Uuid::new_v4().to_string();
    db.execute(
        "UPDATE sessions SET csrf_token = ?1 WHERE token = ?2",
        (&token, &session_token),
    )
    .ok()?;
    Some(token)
}

fn verify_csrf(db: &Connection, jar: &CookieJar, submitted: &str) -> bool {
    get_or_create_csrf_token(db, jar)
        .map(|expected| expected == submitted)
        .unwrap_or(false)
}

async fn list(
    jar: CookieJar,
    Query(query): Query<CategoryQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let current_user = current_user.unwrap();
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let categories = get_all_categories(&db);
    let projects = get_all_projects(&db);
    let selected_category = query.category.clone();
    let selected_author = query.author.clone();
    let selected_project = query.project.clone();
    let my_articles = selected_author.as_deref() == Some("me");

    // Get all authors
    let mut author_stmt = db
        .prepare("SELECT DISTINCT author FROM articles WHERE author IS NOT NULL ORDER BY author")
        .unwrap();
    let authors: Vec<String> = author_stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    let articles: Vec<Article> = if my_articles {
        // Filter by current user
        let mut stmt = db.prepare(
            "SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles WHERE author = ? ORDER BY updated_at DESC"
        ).unwrap();
        stmt.query_map([&current_user.display_name], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (cats, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories: cats,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect()
    } else if let Some(ref author_name) = selected_author {
        // Filter by specific author
        let mut stmt = db.prepare(
            "SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles WHERE author = ? ORDER BY updated_at DESC"
        ).unwrap();
        stmt.query_map([author_name.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (cats, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories: cats,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect()
    } else if let Some(ref project_name) = selected_project {
        // Filter by project
        let mut stmt = db.prepare(
            "SELECT a.id, a.title, a.content, a.author, a.feishu_open_id, a.created_at, a.updated_at
             FROM articles a
             JOIN article_projects ap ON a.id = ap.article_id
             JOIN projects p ON p.id = ap.project_id
             WHERE p.name = ?
             ORDER BY a.updated_at DESC"
        ).unwrap();
        stmt.query_map([project_name.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (cats, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories: cats,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect()
    } else if let Some(ref cat_name) = selected_category {
        // Filter by category
        let mut stmt = db.prepare(
            "SELECT a.id, a.title, a.content, a.author, a.feishu_open_id, a.created_at, a.updated_at
             FROM articles a
             JOIN article_categories ac ON a.id = ac.article_id
             JOIN categories c ON c.id = ac.category_id
             WHERE c.name = ?
             ORDER BY a.updated_at DESC"
        ).unwrap();
        stmt.query_map([cat_name.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (cats, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories: cats,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect()
    } else {
        // All articles
        let mut stmt = db.prepare(
            "SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles ORDER BY updated_at DESC"
        ).unwrap();
        stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (cats, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories: cats,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect()
    };

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(
        ListTemplate {
            articles,
            current_user: Some(current_user),
            categories,
            selected_category,
            authors,
            selected_author,
            projects,
            selected_project,
            site_title,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn list_by_author(
    jar: CookieJar,
    Path(author): Path<String>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut stmt = db.prepare(
        "SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles WHERE author = ? ORDER BY updated_at DESC"
    ).unwrap();
    let articles: Vec<Article> = stmt
        .query_map([&author], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (cats, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories: cats,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect();

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(
        ListTemplate {
            articles,
            current_user,
            categories: vec![],
            selected_category: None,
            authors: vec![],
            selected_author: None,
            projects: vec![],
            selected_project: None,
            site_title,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn view(jar: CookieJar, Path(id): Path<i64>, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let article = db
        .query_row(
            "SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles WHERE id = ?",
            [id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            },
        )
        .unwrap();
    let (categories, tags) = get_article_categories(&db, article.0);
    let author_avatar_url = get_author_avatar(&db, article.4.as_deref(), &article.3);
    let article = Article {
        id: article.0,
        title: article.1,
        content: article.2.clone(),
        summary: generate_summary(&article.2, 30),
        author: article.3,
        author_avatar_url,
        created_at: article.5,
        updated_at: article.6,
        categories,
        tags,
        images: extract_images_from_content(&article.2),
        projects: get_article_projects(&db, article.0),
    };
    let html_content = render_markdown(&article.content);
    let can_edit = if let Some(ref user) = current_user {
        user.role == "admin" || article.author == user.display_name
    } else {
        false
    };
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(
        ViewTemplate {
            article,
            html_content,
            current_user,
            can_edit,
            site_title,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn new(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    let all_categories = get_all_categories(&db);
    let all_projects = get_all_projects(&db);
    let users: Vec<String> = db
        .prepare("SELECT display_name FROM users ORDER BY display_name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    Html(
        EditTemplate {
            article: None,
            current_user,
            site_title,
            all_categories,
            all_projects,
            users,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn create(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<ArticleForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    db.execute(
        "INSERT INTO articles (title, content, author) VALUES (?, ?, ?)",
        (&form.title, &form.content, &form.author),
    )
    .unwrap();

    // Get the article ID
    let article_id: i64 = db
        .query_row(
            "SELECT id FROM articles WHERE title = ? AND author = ? ORDER BY id DESC LIMIT 1",
            [&form.title, &form.author],
            |row| row.get(0),
        )
        .unwrap();

    // Handle categories
    if let Some(categories_str) = form.categories {
        let categories: Vec<&str> = categories_str
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        for category_name in categories {
            // Insert category if not exists
            db.execute(
                "INSERT OR IGNORE INTO categories (name) VALUES (?)",
                [category_name],
            )
            .unwrap();

            // Get category ID
            let category_id: i64 = db
                .query_row(
                    "SELECT id FROM categories WHERE name = ?",
                    [category_name],
                    |row| row.get(0),
                )
                .unwrap();

            // Link article to category
            db.execute(
                "INSERT OR IGNORE INTO article_categories (article_id, category_id) VALUES (?, ?)",
                [article_id, category_id],
            )
            .unwrap();
        }
    }

    // Handle projects
    if let Some(projects_str) = form.projects {
        let projects: Vec<&str> = projects_str
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        for project_name in projects {
            // Insert project if not exists
            db.execute(
                "INSERT OR IGNORE INTO projects (name) VALUES (?)",
                [project_name],
            )
            .unwrap();

            // Get project ID
            let project_id: i64 = db
                .query_row(
                    "SELECT id FROM projects WHERE name = ?",
                    [project_name],
                    |row| row.get(0),
                )
                .unwrap();

            // Link article to project
            db.execute(
                "INSERT OR IGNORE INTO article_projects (article_id, project_id) VALUES (?, ?)",
                [article_id, project_id],
            )
            .unwrap();
        }
    }

    Redirect::to("/").into_response()
}

async fn edit(jar: CookieJar, Path(id): Path<i64>, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let article = db
        .query_row(
            "SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles WHERE id = ?",
            [id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            },
        )
        .unwrap();
    let (categories, tags) = get_article_categories(&db, article.0);
    let author_avatar_url = get_author_avatar(&db, article.4.as_deref(), &article.3);
    let article = Article {
        id: article.0,
        title: article.1,
        content: article.2.clone(),
        summary: generate_summary(&article.2, 30),
        author: article.3,
        author_avatar_url,
        created_at: article.5,
        updated_at: article.6,
        categories,
        tags,
        images: extract_images_from_content(&article.2),
        projects: get_article_projects(&db, article.0),
    };

    let user = current_user.as_ref().unwrap();
    if user.role != "admin" && article.author != user.display_name {
        return Redirect::to("/").into_response();
    }

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    let all_categories = get_all_categories(&db);
    let all_projects = get_all_projects(&db);
    let users: Vec<String> = db
        .prepare("SELECT display_name FROM users ORDER BY display_name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    Html(
        EditTemplate {
            article: Some(article),
            current_user,
            site_title,
            all_categories,
            all_projects,
            users,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn update(
    jar: CookieJar,
    Path(id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<ArticleForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let article_author: String = db
        .query_row("SELECT author FROM articles WHERE id = ?", [id], |row| {
            row.get(0)
        })
        .unwrap();

    let user = current_user.as_ref().unwrap();
    if user.role != "admin" && article_author != user.display_name {
        return Redirect::to("/").into_response();
    }

    db.execute(
        "UPDATE articles SET title = ?, content = ?, author = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        (&form.title, &form.content, &form.author, id),
    )
    .unwrap();

    // Handle categories - first remove existing
    db.execute("DELETE FROM article_categories WHERE article_id = ?", [id])
        .unwrap();

    // Add new categories
    if let Some(categories_str) = form.categories {
        let categories: Vec<&str> = categories_str
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        for category_name in categories {
            // Insert category if not exists
            db.execute(
                "INSERT OR IGNORE INTO categories (name) VALUES (?)",
                [category_name],
            )
            .unwrap();

            // Get category ID
            let category_id: i64 = db
                .query_row(
                    "SELECT id FROM categories WHERE name = ?",
                    [category_name],
                    |row| row.get(0),
                )
                .unwrap();

            // Link article to category
            db.execute(
                "INSERT OR IGNORE INTO article_categories (article_id, category_id) VALUES (?, ?)",
                [id, category_id],
            )
            .unwrap();
        }
    }

    // Handle projects - first remove existing
    db.execute("DELETE FROM article_projects WHERE article_id = ?", [id])
        .unwrap();

    // Add new projects
    if let Some(projects_str) = form.projects {
        let projects: Vec<&str> = projects_str
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        for project_name in projects {
            // Insert project if not exists
            db.execute(
                "INSERT OR IGNORE INTO projects (name) VALUES (?)",
                [project_name],
            )
            .unwrap();

            // Get project ID
            let project_id: i64 = db
                .query_row(
                    "SELECT id FROM projects WHERE name = ?",
                    [project_name],
                    |row| row.get(0),
                )
                .unwrap();

            // Link article to project
            db.execute(
                "INSERT OR IGNORE INTO article_projects (article_id, project_id) VALUES (?, ?)",
                [id, project_id],
            )
            .unwrap();
        }
    }

    Redirect::to(&format!("/article/{}", id)).into_response()
}

async fn delete(jar: CookieJar, Path(id): Path<i64>, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    // Check if article exists and get author
    let article_author: Result<String, _> =
        db.query_row("SELECT author FROM articles WHERE id = ?", [id], |row| {
            row.get(0)
        });

    match article_author {
        Ok(author) => {
            let user = current_user.as_ref().unwrap();
            if user.role != "admin" && author != user.display_name {
                return Redirect::to("/").into_response();
            }

            // Delete article and related data
            let _ = db.execute("DELETE FROM article_categories WHERE article_id = ?", [id]);
            let _ = db.execute("DELETE FROM articles WHERE id = ?", [id]);
            Redirect::to("/").into_response()
        }
        Err(_) => {
            // Article doesn't exist, redirect to list
            Redirect::to("/").into_response()
        }
    }
}

async fn upload_media(
    jar: CookieJar,
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }

    while let Some(field) = multipart.next_field().await.unwrap_or(None) {
        let file_name = field.file_name().unwrap_or("unknown").to_string();
        let content_type = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_string();
        let data = field.bytes().await.unwrap_or_default();

        if data.is_empty() {
            continue;
        }

        // Determine media type
        let media_type = if content_type.starts_with("image/") {
            "image"
        } else if content_type.starts_with("video/") {
            "video"
        } else if content_type.starts_with("audio/") {
            "audio"
        } else {
            "file"
        };

        let now = chrono::Utc::now();
        let year = now.format("%Y").to_string();
        let month = now.format("%m").to_string();

        // Create directory
        let dir_path = format!("static/media/{}/{}", year, month);
        std::fs::create_dir_all(&dir_path).unwrap_or_default();

        // Determine file extension and convert to WebP if image
        let mut final_name = file_name.clone();
        let mut final_data = data.to_vec();
        let mut media_type_final = media_type.to_string();

        if media_type == "image" {
            // Convert to WebP
            let webp_name = std::path::Path::new(&file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("image")
                .to_string()
                + ".webp";

            if let Ok(img) = image::load_from_memory(&data) {
                let mut buffer = std::io::Cursor::new(Vec::new());
                if img.write_to(&mut buffer, image::ImageFormat::WebP).is_ok() {
                    final_name = webp_name;
                    final_data = buffer.into_inner();
                    media_type_final = "image".to_string();
                }
            }
        }

        let file_path = format!("{}/{}", year, month);
        let full_path = format!("{}/{}", dir_path, final_name);

        // Save file
        if std::fs::write(&full_path, &final_data).is_err() {
            continue;
        }

        // Insert into database
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = db.execute(
            "INSERT INTO media (path, name, size, media_type, uploaded_at) VALUES (?, ?, ?, ?, ?)",
            (
                file_path,
                final_name,
                final_data.len() as i64,
                media_type_final,
                now.to_rfc3339(),
            ),
        );
    }

    // Return success - redirect back to referer or root
    Redirect::to(&std::env::var("HTTP_REFERER").unwrap_or_else(|_| "/".to_string())).into_response()
}

async fn api_list_media(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut stmt = db
        .prepare("SELECT id, name, path, size, media_type, uploaded_at FROM media ORDER BY uploaded_at DESC")
        .unwrap();
    let media: Vec<(i64, String, String, i64, String, String)> = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    let result: Vec<serde_json::Value> = media
        .into_iter()
        .map(|(id, name, path, size, media_type, uploaded_at)| {
            let url = format!("/media/{}/{}", path, name);
            serde_json::json!({
                "id": id,
                "name": name,
                "url": url,
                "path": path,
                "size": size,
                "media_type": media_type,
                "uploaded_at": uploaded_at,
                "size_formatted": format_size(size),
            })
        })
        .collect();

    Json(result).into_response()
}

async fn search(
    jar: CookieJar,
    Query(query): Query<SearchQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let pattern = format!("%{}%", query.q);
    let mut stmt = db
        .prepare(
            "SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles WHERE title LIKE ? OR content LIKE ? ORDER BY updated_at DESC",
        )
        .unwrap();
    let articles: Vec<Article> = stmt
        .query_map([&pattern, &pattern], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (categories, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect();
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(
        SearchTemplate {
            query: query.q,
            articles,
            current_user,
            site_title,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn login_page() -> impl IntoResponse {
    let db = get_db_connection();
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(
        LoginTemplate {
            error: None,
            site_title,
        }
        .render()
        .unwrap(),
    )
}

fn get_db_connection() -> rusqlite::Connection {
    rusqlite::Connection::open("kb.db").unwrap()
}

async fn login_submit(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<LoginForm>,
) -> Response {
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let result = db.query_row(
        "SELECT id, password_hash FROM users WHERE username = ?",
        [&form.username],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
    );

    match result {
        Ok((user_id, password_hash)) => {
            if verify(&form.password, &password_hash).unwrap_or(false) {
                let (token, _csrf_token) = create_session(&db, user_id).unwrap();
                let cookie = Cookie::build(("session_token", token))
                    .path("/")
                    .http_only(true)
                    .secure(true)
                    .same_site(SameSite::Lax);
                return (jar.add(cookie), Redirect::to("/")).into_response();
            }
        }
        Err(_) => {}
    }

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(
        LoginTemplate {
            error: Some("用户名或密码错误".to_string()),
            site_title,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn register_page() -> impl IntoResponse {
    let db = get_db_connection();
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(
        RegisterTemplate {
            error: None,
            site_title,
        }
        .render()
        .unwrap(),
    )
}

async fn register_submit(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<RegisterForm>,
) -> Response {
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    // Check if username exists
    let exists: bool = db
        .query_row(
            "SELECT COUNT(*) FROM users WHERE username = ?",
            [&form.username],
            |row| Ok(row.get::<_, i64>(0)? > 0),
        )
        .unwrap_or(false);

    if exists {
        let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
        return Html(
            RegisterTemplate {
                error: Some("用户名已存在".to_string()),
                site_title,
            }
            .render()
            .unwrap(),
        )
        .into_response();
    }

    let password_hash = hash(&form.password, DEFAULT_COST).unwrap();
    let role = if form.username == "admin" {
        "admin"
    } else {
        "user"
    };

    db.execute(
        "INSERT INTO users (username, password_hash, display_name, role) VALUES (?, ?, ?, ?)",
        (&form.username, &password_hash, &form.display_name, role),
    )
    .unwrap();

    let user_id = db.last_insert_rowid();
    let (token, _csrf_token) = create_session(&db, user_id).unwrap();

    let cookie = Cookie::build(("session_token", token))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax);
    (jar.add(cookie), Redirect::to("/")).into_response()
}

async fn logout(jar: CookieJar, State(state): State<AppState>) -> impl IntoResponse {
    if let Some(cookie) = jar.get("session_token") {
        let token = cookie.value();
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = db.execute("DELETE FROM sessions WHERE token = ?", [token]);
    }
    let cookie = Cookie::build(("session_token", ""))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax);
    jar.remove(cookie)
}

// --- Local password change ---

#[derive(Debug, Deserialize)]
struct PasswordForm {
    csrf_token: String,
    current_password: String,
    new_password: String,
    confirm_password: String,
}

#[derive(Debug, Deserialize)]
struct ProfilePasswordQuery {
    notice: Option<String>,
}

#[derive(Template)]
#[template(path = "profile/password.html")]
struct ProfilePasswordTemplate {
    current_user: Option<User>,
    local_login_enabled: bool,
    notice: Option<String>,
    error: Option<String>,
    csrf_token: String,
}

/// Accounts created by Feishu login hold a random UUID as their hash, so there is
/// no current password to prove and nothing local to rotate.
fn local_login_enabled(user: &User) -> bool {
    user.feishu_open_id.is_none()
}

fn password_change_error(
    username: &str,
    current: &str,
    new: &str,
    confirm: &str,
) -> Option<&'static str> {
    if new != confirm {
        return Some("两次输入的新密码不一致");
    }
    if new == current {
        return Some("新密码不能与当前密码相同");
    }
    if new.chars().count() < 10 {
        return Some("新密码至少 10 位");
    }
    let classes = [
        new.chars().any(|c| c.is_ascii_lowercase()),
        new.chars().any(|c| c.is_ascii_uppercase()),
        new.chars().any(|c| c.is_ascii_digit()),
        new.chars().any(|c| !c.is_alphanumeric()),
    ];
    if classes.iter().filter(|present| **present).count() < 3 {
        return Some("新密码需要包含大写、小写、数字、符号中的至少三类");
    }
    if new.eq_ignore_ascii_case(username) {
        return Some("新密码不能与用户名相同");
    }
    None
}

fn render_password_page(
    db: &Connection,
    jar: &CookieJar,
    user: User,
    error: Option<String>,
) -> Response {
    let local_login = local_login_enabled(&user);
    Html(
        ProfilePasswordTemplate {
            notice: None,
            local_login_enabled: local_login,
            current_user: Some(user),
            error,
            csrf_token: get_or_create_csrf_token(db, jar).unwrap_or_default(),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn profile_password_page(
    jar: CookieJar,
    Query(query): Query<ProfilePasswordQuery>,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let local_login = local_login_enabled(&user);
    Html(
        ProfilePasswordTemplate {
            notice: decoded_notice(query.notice.as_deref()),
            local_login_enabled: local_login,
            current_user: Some(user),
            error: None,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn profile_password_submit(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<PasswordForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return render_password_page(
            &db,
            &jar,
            user,
            Some("会话校验失败，请重新提交".to_string()),
        );
    }
    if !local_login_enabled(&user) {
        return render_password_page(
            &db,
            &jar,
            user,
            Some("该账号通过飞书登录，没有本地密码需要修改。".to_string()),
        );
    }

    let Ok(Some(stored_hash)) = db.query_row(
        "SELECT password_hash FROM users WHERE id = ?",
        [user.id],
        |row| row.get::<_, String>(0).map(Some),
    ) else {
        return render_password_page(&db, &jar, user, Some("账号不存在".to_string()));
    };
    if !verify(&form.current_password, &stored_hash).unwrap_or(false) {
        return render_password_page(&db, &jar, user, Some("当前密码不正确".to_string()));
    }
    if let Some(message) = password_change_error(
        &user.username,
        &form.current_password,
        &form.new_password,
        &form.confirm_password,
    ) {
        return render_password_page(&db, &jar, user, Some(message.to_string()));
    }
    let Ok(new_hash) = hash(&form.new_password, DEFAULT_COST) else {
        return render_password_page(
            &db,
            &jar,
            user,
            Some("密码加密失败，请稍后再试".to_string()),
        );
    };
    if db
        .execute(
            "UPDATE users SET password_hash = ?1 WHERE id = ?2",
            rusqlite::params![&new_hash, user.id],
        )
        .is_err()
    {
        return render_password_page(
            &db,
            &jar,
            user,
            Some("密码更新失败，请稍后再试".to_string()),
        );
    }

    // A changed password should not leave every other device signed in, but it must
    // not sign the person who just changed it out of their own session.
    match current_session_token(&jar) {
        Some(token) => {
            let _ = db.execute(
                "DELETE FROM sessions WHERE user_id = ?1 AND token <> ?2",
                rusqlite::params![user.id, token],
            );
        }
        None => {
            let _ = db.execute("DELETE FROM sessions WHERE user_id = ?1", [user.id]);
        }
    }

    redirect_to_notice("/profile/password", "密码已更新，其他登录状态已失效。")
}

// --- Feishu connection settings ---

const DEFAULT_FEISHU_BASE_URL: &str = "https://open.feishu.cn";
const FEISHU_ENV_PLACEHOLDERS: [&str; 2] = ["your_app_id", "your_app_secret"];

/// Feishu and Lark only answer over TLS, so a pasted host or an http:// value is
/// upgraded instead of trusted.
fn feishu_base_url(raw: &str) -> String {
    let value = raw.trim().trim_end_matches('/');
    let host = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .unwrap_or(value);
    if host.is_empty() {
        return DEFAULT_FEISHU_BASE_URL.to_string();
    }
    format!("https://{}", host)
}

fn feishu_api_url(base: &str, path: &str) -> String {
    format!("{}{}", feishu_base_url(base), path)
}

fn feishu_setting(db: &Connection, key: &str) -> Option<String> {
    get_setting(db, key)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn feishu_env_value(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || FEISHU_ENV_PLACEHOLDERS.contains(&value) {
        return None;
    }
    Some(value.to_string())
}

/// The environment file stays the bootstrap: it is what a host needs before
/// anybody opens the page, and clearing an override on the page falls back to it.
fn effective_feishu_config(db: &Connection, from_env: &FeishuConfig) -> FeishuConfig {
    FeishuConfig {
        app_id: feishu_setting(db, "feishu_app_id")
            .or_else(|| feishu_env_value(&from_env.app_id))
            .unwrap_or_default(),
        app_secret: feishu_setting(db, "feishu_app_secret")
            .or_else(|| feishu_env_value(&from_env.app_secret))
            .unwrap_or_default(),
        redirect_uri: feishu_setting(db, "feishu_redirect_uri")
            .or_else(|| feishu_env_value(&from_env.redirect_uri))
            .unwrap_or_default(),
        base_url: feishu_base_url(
            &feishu_setting(db, "feishu_base_url")
                .or_else(|| feishu_env_value(&from_env.base_url))
                .unwrap_or_default(),
        ),
    }
}

fn feishu_value_source(db: &Connection, key: &str, env_value: &str) -> &'static str {
    if feishu_setting(db, key).is_some() {
        "数据库"
    } else if feishu_env_value(env_value).is_some() {
        "环境变量"
    } else {
        "未配置"
    }
}

// 飞书 OAuth 处理函数
async fn feishu_login(State(state): State<AppState>) -> impl IntoResponse {
    let config = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        effective_feishu_config(&db, &state.feishu_config)
    };
    let auth_url = format!(
        "{}?app_id={}&redirect_uri={}&state={}",
        feishu_api_url(&config.base_url, "/open-apis/authen/v1/authorize"),
        config.app_id,
        urlencoding::encode(&config.redirect_uri),
        Uuid::new_v4()
    );
    Redirect::to(&auth_url)
}

// Feishu token endpoints answer with live access and refresh tokens, so only
// the status fields may reach the journal.
fn feishu_response_status(body: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(value) => {
            let code = value["code"]
                .as_i64()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "-".to_string());
            let message = value["msg"]
                .as_str()
                .or_else(|| value["message"].as_str())
                .unwrap_or("-");
            format!("code={} msg={} bytes={}", code, message, body.len())
        }
        Err(_) => format!("unparsable body bytes={}", body.len()),
    }
}

async fn feishu_callback(
    jar: CookieJar,
    State(state): State<AppState>,
    Query(query): Query<FeishuAuthCodeQuery>,
) -> Response {
    let config = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        effective_feishu_config(&db, &state.feishu_config)
    };

    // 1. 用 code 换取 access_token
    let client = reqwest::Client::new();

    // 先获取 tenant_access_token
    let token_resp = client
        .post(feishu_api_url(
            &config.base_url,
            "/open-apis/auth/v3/app_access_token/internal",
        ))
        .json(&serde_json::json!({
            "app_id": config.app_id,
            "app_secret": config.app_secret
        }))
        .send()
        .await;

    let token_resp = match token_resp {
        Ok(resp) => resp,
        Err(e) => {
            eprintln!("Feishu token request failed: {:?}", e);
            return Redirect::to("/login?error=feishu_token_failed").into_response();
        }
    };

    let token_text = token_resp.text().await.unwrap_or_default();
    eprintln!(
        "Feishu app_access_token response: {}",
        feishu_response_status(&token_text)
    );

    let token_data: serde_json::Value = match serde_json::from_str(&token_text) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("Failed to parse token response: {:?}", e);
            return Redirect::to("/login?error=feishu_token_parse_failed").into_response();
        }
    };

    let app_access_token = match token_data["app_access_token"].as_str() {
        Some(token) => token,
        None => return Redirect::to("/login?error=feishu_no_token").into_response(),
    };

    // 2. 用 user_access_token 获取用户信息
    let user_token_resp = client
        .post(feishu_api_url(
            &config.base_url,
            "/open-apis/authen/v1/oidc/access_token",
        ))
        .header("Authorization", format!("Bearer {}", app_access_token))
        .json(&serde_json::json!({
            "grant_type": "authorization_code",
            "code": query.code
        }))
        .send()
        .await;

    let user_token_resp = match user_token_resp {
        Ok(resp) => resp,
        Err(e) => {
            eprintln!("Feishu user token request failed: {:?}", e);
            return Redirect::to("/login?error=feishu_user_token_failed").into_response();
        }
    };

    let user_token_text = user_token_resp.text().await.unwrap_or_default();
    eprintln!(
        "Feishu user_access_token response: {}",
        feishu_response_status(&user_token_text)
    );

    let user_token_data: FeishuTokenResponse = match serde_json::from_str(&user_token_text) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("Failed to parse user token response: {:?}", e);
            return Redirect::to("/login?error=feishu_user_token_parse_failed").into_response();
        }
    };

    let user_access_token = match user_token_data.data {
        Some(data) => data.access_token,
        None => return Redirect::to("/login?error=feishu_no_user_token").into_response(),
    };

    // 3. 获取用户信息
    let user_info_resp = client
        .get(feishu_api_url(
            &config.base_url,
            "/open-apis/authen/v1/user_info",
        ))
        .header("Authorization", format!("Bearer {}", user_access_token))
        .send()
        .await;

    let user_info_resp = match user_info_resp {
        Ok(resp) => resp,
        Err(e) => {
            println!("Feishu user_info request error: {}", e);
            return Redirect::to("/login?error=feishu_user_info_failed").into_response();
        }
    };

    let user_info: FeishuUserInfo = match user_info_resp.json().await {
        Ok(data) => data,
        Err(_) => {
            return Redirect::to("/login?error=feishu_user_info_parse_failed").into_response()
        }
    };

    let feishu_user = match user_info.data {
        Some(data) => data,
        None => return Redirect::to("/login?error=feishu_no_user_info").into_response(),
    };

    // 4. 创建或更新本地用户
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    // 检查是否已存在该飞书用户
    let existing_user: Option<i64> = db
        .query_row(
            "SELECT id FROM users WHERE feishu_open_id = ?",
            [&feishu_user.open_id],
            |row| row.get(0),
        )
        .ok();

    let user_id = if let Some(id) = existing_user {
        // 更新现有用户
        db.execute(
            "UPDATE users SET display_name = ?, avatar_url = ? WHERE id = ?",
            (&feishu_user.name, &feishu_user.avatar_url, id),
        )
        .unwrap();
        id
    } else {
        // 创建新用户
        let username = format!(
            "feishu_{}",
            &feishu_user.open_id[..8.min(feishu_user.open_id.len())]
        );
        let password_hash = hash(&Uuid::new_v4().to_string(), DEFAULT_COST).unwrap();

        db.execute(
            "INSERT INTO users (username, password_hash, display_name, role, feishu_open_id, avatar_url) VALUES (?, ?, ?, 'user', ?, ?)",
            (&username, &password_hash, &feishu_user.name, &feishu_user.open_id, &feishu_user.avatar_url),
        ).unwrap();

        db.last_insert_rowid()
    };

    // 飞书通讯录即项目成员：登录时补齐尚未加入的项目
    let _ = tasks::add_feishu_members(&db, None);

    // 5. 创建 session
    let (token, _csrf_token) = create_session(&db, user_id).unwrap();

    let cookie = Cookie::build(("session_token", token))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax);
    (jar.add(cookie), Redirect::to("/")).into_response()
}

async fn admin_panel(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    let mut stmt = db.prepare("SELECT id, username, display_name, role, feishu_open_id, avatar_url, en_name, github_login FROM users ORDER BY id").unwrap();
    let users = stmt
        .query_map([], |row| {
            Ok(User {
                id: row.get(0)?,
                username: row.get(1)?,
                display_name: row.get(2)?,
                role: row.get(3)?,
                feishu_open_id: row.get(4)?,
                avatar_url: row.get(5)?,
                en_name: row.get(6)?,
                github_login: row.get(7)?,
            })
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    let mut stmt = db.prepare("SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles ORDER BY updated_at DESC").unwrap();
    let articles: Vec<Article> = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (categories, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect();

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(
        AdminTemplate {
            users,
            articles,
            current_user,
            site_title,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn admin_promote_user(
    jar: CookieJar,
    Path(user_id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let _ = db.execute("UPDATE users SET role = 'admin' WHERE id = ?", [user_id]);
    Redirect::to("/admin").into_response()
}

async fn admin_demote_user(
    jar: CookieJar,
    Path(user_id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    // Prevent demoting yourself
    if current_user.as_ref().unwrap().id == user_id {
        return Redirect::to("/admin").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let _ = db.execute("UPDATE users SET role = 'user' WHERE id = ?", [user_id]);
    Redirect::to("/admin").into_response()
}

async fn admin_delete_user(
    jar: CookieJar,
    Path(user_id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    // Prevent deleting yourself
    if current_user.as_ref().unwrap().id == user_id {
        return Redirect::to("/admin").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let _ = db.execute("DELETE FROM sessions WHERE user_id = ?", [user_id]);
    let _ = db.execute("DELETE FROM users WHERE id = ?", [user_id]);
    Redirect::to("/admin").into_response()
}

// New professional admin panel routes
async fn admin_dashboard(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let user_count: i64 = db
        .query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))
        .unwrap_or(0);
    let article_count: i64 = db
        .query_row("SELECT COUNT(*) FROM articles", [], |row| row.get(0))
        .unwrap_or(0);
    let category_count: i64 = db
        .query_row("SELECT COUNT(*) FROM categories", [], |row| row.get(0))
        .unwrap_or(0);
    let role_count: i64 = db
        .query_row("SELECT COUNT(*) FROM roles", [], |row| row.get(0))
        .unwrap_or(0);
    let github_tasks = tasks::list_tasks(
        &db,
        &tasks::TaskFilters {
            source: "github".to_string(),
            ..tasks::TaskFilters::default()
        },
        current_user.as_ref().unwrap().id,
        true,
    )
    .unwrap_or_default();
    let github_issue_summary = tasks::summarize_tasks(&github_tasks);

    Html(
        AdminDashboardTemplate {
            current_user,
            user_count,
            article_count,
            category_count,
            role_count,
            github_issue_summary,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn admin_users_page(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut stmt = db.prepare("SELECT id, username, display_name, role, feishu_open_id, avatar_url, en_name, github_login FROM users ORDER BY id").unwrap();
    let users = stmt
        .query_map([], |row| {
            Ok(User {
                id: row.get(0)?,
                username: row.get(1)?,
                display_name: row.get(2)?,
                role: row.get(3)?,
                feishu_open_id: row.get(4)?,
                avatar_url: row.get(5)?,
                en_name: row.get(6)?,
                github_login: row.get(7)?,
            })
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    let roles = get_all_roles(&db);

    Html(
        AdminUsersTemplate {
            current_user,
            users,
            roles,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

// Sync Feishu organization users with local users
async fn admin_feishu_sync(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let config = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
            return redirect_to_notice("/admin/feishu", "CSRF 校验失败，请重新打开飞书连接页面");
        }
        effective_feishu_config(&db, &state.feishu_config)
    };
    let client = reqwest::Client::new();

    // 1. Get tenant_access_token
    let tenant_resp = client
        .post(feishu_api_url(
            &config.base_url,
            "/open-apis/auth/v3/tenant_access_token/internal",
        ))
        .json(&serde_json::json!({
            "app_id": config.app_id,
            "app_secret": config.app_secret
        }))
        .send()
        .await;

    let tenant_resp = match tenant_resp {
        Ok(resp) => resp,
        Err(_) => return redirect_to_notice("/admin/feishu", "飞书令牌请求失败，请检查网络或地址"),
    };

    let tenant_data: serde_json::Value = match tenant_resp.json().await {
        Ok(data) => data,
        Err(_) => return redirect_to_notice("/admin/feishu", "飞书令牌响应无法解析"),
    };

    let tenant_access_token = match tenant_data["tenant_access_token"].as_str() {
        Some(token) => token,
        None => {
            return redirect_to_notice(
                "/admin/feishu",
                &format!(
                    "飞书未返回令牌：{}",
                    feishu_response_status(&tenant_data.to_string())
                ),
            )
        }
    };

    // 2. Get all departments recursively
    let mut all_dept_ids: Vec<String> = Vec::new();
    let mut dept_queue: Vec<String> = vec!["0".to_string()]; // Start with root department

    while let Some(dept_id) = dept_queue.pop() {
        let mut page_token: Option<String> = None;

        loop {
            let mut query_params = vec![
                ("page_size", "50".to_string()),
                ("department_id_type", "open_department_id".to_string()),
            ];

            if let Some(ref token) = page_token {
                query_params.push(("page_token", token.clone()));
            }

            // Correct API endpoint: department_id in URL path
            let api_url = feishu_api_url(
                &config.base_url,
                &format!("/open-apis/contact/v3/departments/{}/children", dept_id),
            );
            let depts_resp = client
                .get(&api_url)
                .header("Authorization", format!("Bearer {}", tenant_access_token))
                .query(&query_params)
                .send()
                .await;

            let depts_resp = match depts_resp {
                Ok(resp) => resp,
                Err(e) => {
                    println!("Failed to get departments: {:?}", e);
                    break;
                }
            };

            let depts_text = depts_resp.text().await.unwrap_or_default();
            println!("Departments API response for {}: {}", dept_id, depts_text);

            let depts_data: serde_json::Value = match serde_json::from_str(&depts_text) {
                Ok(data) => data,
                Err(e) => {
                    println!("Failed to parse departments response: {:?}", e);
                    break;
                }
            };

            if let Some(items) = depts_data["data"]["items"].as_array() {
                for dept in items {
                    if let Some(open_dept_id) = dept["open_department_id"].as_str() {
                        all_dept_ids.push(open_dept_id.to_string());
                        dept_queue.push(open_dept_id.to_string());
                    }
                }
            }

            // Check if there are more pages
            page_token = depts_data["data"]["page_token"]
                .as_str()
                .map(|s| s.to_string());
            if page_token.is_none() || depts_data["data"]["has_more"].as_bool() != Some(true) {
                break;
            }
        }
    }

    println!("Found {} departments", all_dept_ids.len());

    // 3. Get users from all departments
    let mut feishu_users: Vec<(String, String, Option<String>, Option<String>)> = Vec::new(); // (name, open_id, avatar_url, en_name)
    let mut seen_open_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for dept_id in &all_dept_ids {
        let mut page_token: Option<String> = None;

        loop {
            let mut query_params = vec![
                ("department_id", dept_id.clone()),
                ("page_size", "50".to_string()),
                ("user_id_type", "open_id".to_string()),
                ("department_id_type", "open_department_id".to_string()),
            ];

            if let Some(ref token) = page_token {
                query_params.push(("page_token", token.clone()));
            }

            let users_resp = client
                .get(feishu_api_url(
                    &config.base_url,
                    "/open-apis/contact/v3/users/find_by_department",
                ))
                .header("Authorization", format!("Bearer {}", tenant_access_token))
                .query(&query_params)
                .send()
                .await;

            if let Ok(users_resp) = users_resp {
                if let Ok(users_data) = users_resp.json::<serde_json::Value>().await {
                    if let Some(user_items) = users_data["data"]["items"].as_array() {
                        for user in user_items {
                            if let (Some(name), Some(open_id)) =
                                (user["name"].as_str(), user["open_id"].as_str())
                            {
                                // Avoid duplicates
                                if seen_open_ids.contains(open_id) {
                                    continue;
                                }
                                seen_open_ids.insert(open_id.to_string());

                                let avatar_url = user["avatar"]["avatar_origin"]
                                    .as_str()
                                    .map(|s| s.to_string());
                                let en_name = user["en_name"].as_str().map(|s| s.to_string());
                                feishu_users.push((
                                    name.to_string(),
                                    open_id.to_string(),
                                    avatar_url,
                                    en_name,
                                ));
                            }
                        }
                    }

                    // Check if there are more pages
                    page_token = users_data["data"]["page_token"]
                        .as_str()
                        .map(|s| s.to_string());
                    if page_token.is_none()
                        || users_data["data"]["has_more"].as_bool() != Some(true)
                    {
                        break;
                    }
                } else {
                    break;
                }
            } else {
                break;
            }
        }
    }

    println!("Found {} unique Feishu users", feishu_users.len());

    // 4. Update/Create local users
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut updated_count = 0;
    let mut created_count = 0;

    for (name, open_id, avatar_url, en_name) in &feishu_users {
        // Check if user exists
        let existing_user: Option<i64> = db
            .query_row(
                "SELECT id FROM users WHERE feishu_open_id = ?",
                [open_id],
                |row| row.get(0),
            )
            .ok();

        if let Some(user_id) = existing_user {
            // Update existing user
            let result = db.execute(
                "UPDATE users SET avatar_url = ?, display_name = ?, en_name = ? WHERE id = ?",
                (avatar_url, name, en_name, user_id),
            );
            if let Ok(count) = result {
                updated_count += count;
            }
        } else {
            // Create new user
            let username = format!("feishu_{}", &open_id[..8.min(open_id.len())]);
            let password_hash =
                bcrypt::hash(&Uuid::new_v4().to_string(), bcrypt::DEFAULT_COST).unwrap();

            let result = db.execute(
                "INSERT INTO users (username, password_hash, display_name, role, feishu_open_id, avatar_url, en_name) VALUES (?, ?, ?, 'user', ?, ?, ?)",
                (&username, &password_hash, name, open_id, avatar_url, en_name),
            );
            if let Ok(count) = result {
                created_count += count;
            }
        }
    }

    let member_count = tasks::add_feishu_members(&db, None).unwrap_or(0);

    let summary = format!(
        "通讯录 {} 人 · 更新 {} · 新建 {} · 补项目成员 {}",
        feishu_users.len(),
        updated_count,
        created_count,
        member_count
    );
    println!("Synced Feishu directory: {}", summary);
    let _ = set_setting(&db, "feishu_last_sync_at", &github::sql_now());
    let _ = set_setting(&db, "feishu_last_sync_result", &summary);
    redirect_to_notice("/admin/feishu", &format!("同步完成：{}", summary))
}

#[derive(Debug, Deserialize)]
struct FeishuPageQuery {
    notice: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FeishuConfigForm {
    app_id: Option<String>,
    app_secret: Option<String>,
    clear_secret: Option<String>,
    redirect_uri: Option<String>,
    base_url: Option<String>,
    csrf_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FeishuAutomationForm {
    ai_triage_enabled: Option<String>,
    ai_triage_time: Option<String>,
    ai_triage_max_tasks: Option<String>,
    ai_triage_concurrency: Option<String>,
    feishu_report_enabled: Option<String>,
    feishu_report_recipient_type: Option<String>,
    feishu_report_recipient_id: Option<String>,
    feishu_report_title: Option<String>,
    feishu_report_max_items: Option<String>,
    feishu_report_timeout_seconds: Option<String>,
    csrf_token: Option<String>,
}

#[derive(Template)]
#[template(path = "admin/feishu.html")]
struct AdminFeishuTemplate {
    current_user: Option<User>,
    csrf_token: String,
    notice: Option<String>,
    app_id: String,
    app_id_source: &'static str,
    secret_label: String,
    secret_source: &'static str,
    redirect_uri: String,
    redirect_source: &'static str,
    base_url: String,
    base_source: &'static str,
    configured: bool,
    last_check_at: Option<String>,
    last_check_result: Option<String>,
    last_sync_at: Option<String>,
    last_sync_result: Option<String>,
    triage_enabled: bool,
    triage_time: String,
    triage_max_tasks: usize,
    triage_concurrency: usize,
    report_enabled: bool,
    report_recipient_type: String,
    report_recipient_id: String,
    report_title: String,
    report_max_items: usize,
    report_timeout_seconds: u64,
    last_report_at: Option<String>,
    last_report_status: Option<String>,
    last_report_attempts: Option<i64>,
    last_report_recipient: Option<String>,
    last_report_result: Option<String>,
}

fn trimmed_or_none(raw: Option<String>) -> Option<String> {
    raw.map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Writing an empty value clears the override so the environment file answers
/// again; this is what keeps the page from trapping a host that has no env file.
fn save_feishu_setting(db: &Connection, key: &str, raw: &Option<String>) -> bool {
    match trimmed_or_none(raw.clone()) {
        Some(value) => set_setting(db, key, &value).is_ok(),
        None => db
            .execute("DELETE FROM settings WHERE key = ?1", [key])
            .map(|_| true)
            .unwrap_or(false),
    }
}

fn parse_automation_form(
    form: &FeishuAutomationForm,
) -> Result<(triage::TriageConfig, feishu_report::ReportConfig), String> {
    let recipient_type = feishu_report::parse_recipient_type(
        form.feishu_report_recipient_type
            .as_deref()
            .unwrap_or("open_id"),
    )?;
    let raw_recipient_id = form
        .feishu_report_recipient_id
        .as_deref()
        .unwrap_or("")
        .trim();
    let recipient_id = if raw_recipient_id.is_empty() {
        String::new()
    } else {
        feishu_report::parse_recipient_id(&recipient_type, raw_recipient_id)?
    };
    Ok((
        triage::TriageConfig {
            enabled: triage::parse_enabled(form.ai_triage_enabled.as_deref().unwrap_or(""))?,
            schedule_time: triage::parse_schedule_time(
                form.ai_triage_time
                    .as_deref()
                    .unwrap_or(triage::DEFAULT_TRIAGE_TIME),
            )?,
            max_tasks: triage::parse_max_tasks(
                form.ai_triage_max_tasks
                    .as_deref()
                    .unwrap_or(&triage::DEFAULT_MAX_TASKS.to_string()),
            )?,
            concurrency: triage::parse_concurrency(
                form.ai_triage_concurrency
                    .as_deref()
                    .unwrap_or(&triage::DEFAULT_CONCURRENCY.to_string()),
            )?,
        },
        feishu_report::ReportConfig {
            enabled: triage::parse_enabled(form.feishu_report_enabled.as_deref().unwrap_or(""))?,
            recipient_type,
            recipient_id,
            title: feishu_report::normalize_title(
                form.feishu_report_title.as_deref().unwrap_or(""),
            )?,
            max_items: feishu_report::parse_max_items(
                form.feishu_report_max_items
                    .as_deref()
                    .unwrap_or(&feishu_report::DEFAULT_REPORT_MAX_ITEMS.to_string()),
            )?,
            timeout_seconds: feishu_report::parse_timeout_seconds(
                form.feishu_report_timeout_seconds
                    .as_deref()
                    .unwrap_or(&feishu_report::DEFAULT_REPORT_TIMEOUT_SECONDS.to_string()),
            )?,
        },
    ))
}

async fn admin_feishu_page(
    jar: CookieJar,
    Query(query): Query<FeishuPageQuery>,
    State(state): State<AppState>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let effective = effective_feishu_config(&db, &state.feishu_config);
    let from_env = &state.feishu_config;
    let triage_config = triage::TriageConfig::load(&db);
    let report_config = feishu_report::ReportConfig::load(&db);
    let last_report = feishu_report::latest_delivery(&db).unwrap_or(None);
    let secret_label = match feishu_setting(&db, "feishu_app_secret") {
        Some(value) => github::mask_token(&value),
        None if feishu_env_value(&from_env.app_secret).is_some() => {
            "未保存（走环境变量）".to_string()
        }
        None => "未配置".to_string(),
    };

    Html(
        AdminFeishuTemplate {
            notice: decoded_notice(query.notice.as_deref()),
            app_id: effective.app_id.clone(),
            app_id_source: feishu_value_source(&db, "feishu_app_id", &from_env.app_id),
            secret_label,
            secret_source: feishu_value_source(&db, "feishu_app_secret", &from_env.app_secret),
            redirect_uri: effective.redirect_uri.clone(),
            redirect_source: feishu_value_source(
                &db,
                "feishu_redirect_uri",
                &from_env.redirect_uri,
            ),
            base_url: effective.base_url.clone(),
            base_source: feishu_value_source(&db, "feishu_base_url", &from_env.base_url),
            configured: !(effective.app_id.is_empty() || effective.app_secret.is_empty()),
            last_check_at: feishu_setting(&db, "feishu_last_check_at"),
            last_check_result: feishu_setting(&db, "feishu_last_check_result"),
            last_sync_at: feishu_setting(&db, "feishu_last_sync_at"),
            last_sync_result: feishu_setting(&db, "feishu_last_sync_result"),
            triage_enabled: triage_config.enabled,
            triage_time: triage_config.schedule_time.format("%H:%M").to_string(),
            triage_max_tasks: triage_config.max_tasks,
            triage_concurrency: triage_config.concurrency,
            report_enabled: report_config.enabled,
            report_recipient_type: report_config.recipient_type.clone(),
            report_recipient_id: report_config.recipient_id,
            report_title: report_config.title.clone(),
            report_max_items: report_config.max_items,
            report_timeout_seconds: report_config.timeout_seconds,
            last_report_at: last_report
                .as_ref()
                .map(|delivery| delivery.created_at.clone()),
            last_report_status: last_report.as_ref().map(|delivery| delivery.status.clone()),
            last_report_attempts: last_report.as_ref().map(|delivery| delivery.attempts),
            last_report_recipient: last_report.as_ref().map(|delivery| {
                format!("{} · {}", delivery.recipient_type, delivery.recipient_label)
            }),
            last_report_result: last_report.and_then(|delivery| {
                delivery
                    .sent_at
                    .map(|sent_at| format!("已发送 · {}", sent_at))
                    .or(delivery.last_error)
            }),
            current_user: Some(user),
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn admin_feishu_save(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<FeishuConfigForm>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
        return redirect_to_notice("/admin/feishu", "CSRF 校验失败，请重新打开飞书连接页面");
    }
    let _ = user;

    let mut saved: Vec<&str> = Vec::new();
    if save_feishu_setting(&db, "feishu_app_id", &form.app_id) {
        saved.push("App ID");
    }
    if form.clear_secret.is_some() {
        if db
            .execute("DELETE FROM settings WHERE key = 'feishu_app_secret'", [])
            .is_ok()
        {
            saved.push("已清除保存的密钥");
        }
    } else if let Some(secret) = trimmed_or_none(form.app_secret.clone()) {
        if set_setting(&db, "feishu_app_secret", &secret).is_ok() {
            saved.push("App Secret");
        }
    }
    if save_feishu_setting(&db, "feishu_redirect_uri", &form.redirect_uri) {
        saved.push("回调地址");
    }
    let base_url = trimmed_or_none(form.base_url.clone());
    if save_feishu_setting(
        &db,
        "feishu_base_url",
        &base_url
            .as_deref()
            .map(|value| feishu_base_url(value).to_string()),
    ) {
        saved.push("接口地址");
    }

    if saved.is_empty() {
        return redirect_to_notice("/admin/feishu", "没有需要保存的改动（密钥留空即保持不变）");
    }
    redirect_to_notice(
        "/admin/feishu",
        &format!("已保存：{}。改动立即生效，无需重启。", saved.join("、")),
    )
}

async fn admin_feishu_automation_save(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<FeishuAutomationForm>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let (triage_config, report_config) = match parse_automation_form(&form) {
        Ok(config) => config,
        Err(error) => return redirect_to_notice("/admin/feishu", &format!("保存失败：{}", error)),
    };
    let mut db = state.db.lock().unwrap_or_else(|error| error.into_inner());
    if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
        return redirect_to_notice("/admin/feishu", "CSRF 校验失败，请重新打开飞书连接页面");
    }
    let _ = user;
    if let Err(error) = feishu_report::save_settings(&mut db, &triage_config, &report_config) {
        return redirect_to_notice("/admin/feishu", &error);
    }
    redirect_to_notice("/admin/feishu", "每日分诊与飞书日报设置已保存，立即生效。")
}

async fn admin_feishu_report_test(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let (feishu, report, triage_config) = {
        let db = state.db.lock().unwrap_or_else(|error| error.into_inner());
        if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
            return redirect_to_notice("/admin/feishu", "CSRF 校验失败，请重新打开飞书连接页面");
        }
        let _ = user;
        (
            effective_feishu_config(&db, &state.feishu_config),
            feishu_report::ReportConfig::load(&db),
            triage::TriageConfig::load(&db),
        )
    };
    let summary = match feishu_report::send_test(&feishu, &report, &triage_config).await {
        Ok(()) => "飞书日报测试发送成功".to_string(),
        Err(error) => format!("飞书日报测试发送失败：{}", error),
    };
    redirect_to_notice("/admin/feishu", &summary)
}

async fn admin_feishu_test(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };

    let config = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
            return redirect_to_notice("/admin/feishu", "CSRF 校验失败，请重新打开飞书连接页面");
        }
        let _ = user;
        effective_feishu_config(&db, &state.feishu_config)
    };

    if config.app_id.is_empty() || config.app_secret.is_empty() {
        return redirect_to_notice(
            "/admin/feishu",
            "还没有可用的 App ID 与密钥：数据库和环境变量都没提供。",
        );
    }

    let client = reqwest::Client::new();
    let summary = match client
        .post(feishu_api_url(
            &config.base_url,
            "/open-apis/auth/v3/tenant_access_token/internal",
        ))
        .json(&serde_json::json!({
            "app_id": config.app_id,
            "app_secret": config.app_secret
        }))
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            if status.is_success() && parsed["code"].as_i64() == Some(0) {
                "连接成功：已取到 tenant_access_token（只用于本次校验，不记录）".to_string()
            } else {
                format!("连接失败：{}", feishu_response_status(&body))
            }
        }
        Err(error) => format!("请求失败：{}", error),
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let _ = set_setting(&db, "feishu_last_check_at", &github::sql_now());
    let _ = set_setting(&db, "feishu_last_check_result", &summary);
    redirect_to_notice("/admin/feishu", &summary)
}

async fn admin_roles_page(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let roles = get_all_roles(&db);

    Html(
        AdminRolesTemplate {
            current_user,
            roles,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn admin_articles_page(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut stmt = db.prepare("SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles ORDER BY updated_at DESC").unwrap();
    let articles: Vec<Article> = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(
            |(id, title, content, author, feishu_open_id, created_at, updated_at)| {
                let (categories, tags) = get_article_categories(&db, id);
                let summary = generate_summary(&content, 100);
                let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
                let images = extract_images_from_content(&content);
                Article {
                    id,
                    title,
                    content,
                    summary,
                    author,
                    author_avatar_url,
                    created_at,
                    updated_at,
                    categories,
                    tags,
                    images,
                    projects: get_article_projects(&db, id),
                }
            },
        )
        .collect();

    Html(
        AdminArticlesTemplate {
            current_user,
            articles,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn admin_categories_page(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let categories = get_all_categories(&db);

    Html(
        AdminCategoriesTemplate {
            current_user,
            categories,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn admin_media_page(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    // Get all media files
    let mut stmt = db.prepare("SELECT id, name, path, size, media_type, uploaded_at FROM media ORDER BY uploaded_at DESC").unwrap();
    let all_media: Vec<(i64, String, String, i64, String, String)> = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    // Separate original images from thumbnails
    // Thumbnail pattern: filename-WIDTHxHEIGHT.ext
    let mut originals: Vec<MediaFile> = Vec::new();
    let mut thumbnails_map: std::collections::HashMap<String, Vec<MediaThumbnail>> =
        std::collections::HashMap::new();

    for (id, name, path, size, media_type, uploaded_at) in &all_media {
        // Check if this is a thumbnail (contains -WIDTHxHEIGHT pattern)
        let is_thumbnail = regex::Regex::new(r"-\d+x\d+\.")
            .map(|re| re.is_match(name))
            .unwrap_or(false);

        if is_thumbnail {
            // Extract original filename by removing -WIDTHxHEIGHT part
            let original_name = regex::Regex::new(r"-\d+x\d+(\.webp|\.jpg|\.png|\.gif)$")
                .ok()
                .and_then(|re| {
                    let replaced = re.replace(name, "$1");
                    Some(replaced.to_string())
                })
                .unwrap_or_else(|| name.clone());

            // Extract original path
            let original_path = regex::Regex::new(r"-\d+x\d+(\.webp|\.jpg|\.png|\.gif)$")
                .ok()
                .and_then(|re| {
                    let replaced = re.replace(path, "$1");
                    Some(replaced.to_string())
                })
                .unwrap_or_else(|| path.clone());

            let thumbnail = MediaThumbnail {
                id: *id,
                name: name.clone(),
                path: path.clone(),
                size: *size,
                size_formatted: format_size(*size),
            };

            thumbnails_map
                .entry(original_name)
                .or_insert_with(Vec::new)
                .push(thumbnail);
        } else {
            // This is an original file
            originals.push(MediaFile {
                id: *id,
                name: name.clone(),
                path: path.clone(),
                size: *size,
                media_type: media_type.clone(),
                uploaded_at: uploaded_at.clone(),
                size_formatted: format_size(*size),
                thumbnails: Vec::new(),
                referenced_by: Vec::new(),
            });
        }
    }

    // Attach thumbnails to their originals
    for original in &mut originals {
        if let Some(thumbnails) = thumbnails_map.get(&original.name) {
            original.thumbnails = thumbnails.clone();
        }
    }

    // Scan articles for media references
    let mut refs_map: std::collections::HashMap<String, Vec<(i64, String)>> =
        std::collections::HashMap::new();
    let mut article_stmt = db
        .prepare("SELECT id, title, content FROM articles WHERE content IS NOT NULL")
        .unwrap();
    let article_refs: Vec<(i64, String, String)> = article_stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    for (article_id, title, content) in &article_refs {
        // Find all /media/ references in content
        let re = regex::Regex::new(r#"/media/([^\s\)"]+)"#).unwrap();
        for cap in re.captures_iter(content) {
            let media_path = cap[1].to_string();
            refs_map
                .entry(media_path)
                .or_insert_with(Vec::new)
                .push((*article_id, title.clone()));
        }
    }

    // Attach references to media files
    for original in &mut originals {
        let media_url = format!("{}/{}", original.path, original.name);
        if let Some(refs) = refs_map.get(&media_url) {
            original.referenced_by = refs.clone();
        } else {
            original.referenced_by = Vec::new();
        }
        // Also check thumbnails for references
        for thumb in &mut original.thumbnails {
            let thumb_url = format!("{}/{}", thumb.path, thumb.name);
            if let Some(refs) = refs_map.get(&thumb_url) {
                // Merge with original's references
                for r in refs {
                    if !original.referenced_by.contains(r) {
                        original.referenced_by.push(r.clone());
                    }
                }
            }
        }
    }

    let total_count = originals.len() as i64;
    let total_size: i64 = originals.iter().map(|m| m.size).sum();

    let total_size_formatted = if total_size < 1024 * 1024 {
        format!("{:.1} MB", total_size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", total_size as f64 / (1024.0 * 1024.0 * 1024.0))
    };

    Html(
        AdminMediaTemplate {
            current_user,
            media_files: originals,
            total_count,
            total_size_formatted,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn admin_delete_media(
    jar: CookieJar,
    Path(media_id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    // Get media file info
    if let Ok((path, name)) = db.query_row(
        "SELECT path, name FROM media WHERE id = ?",
        [media_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ) {
        // Extract base name without extension
        let base_name = name.rsplit_once('.').map(|(n, _)| n).unwrap_or(&name);

        // Find all thumbnails for this original file
        // Thumbnail format: base_name-WIDTHxHEIGHT.ext
        let mut stmt = db
            .prepare("SELECT id, name, path FROM media WHERE name LIKE ? AND path = ? AND id != ?")
            .unwrap();

        let thumb_pattern = format!("{}-%", base_name);
        let thumbnails: Vec<(i64, String, String)> = stmt
            .query_map([&thumb_pattern, &path, &media_id.to_string()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();

        // Filter actual thumbnails (contains -WIDTHxHEIGHT pattern)
        let actual_thumbnails: Vec<(i64, String, String)> = thumbnails
            .into_iter()
            .filter(|(_, thumb_name, _)| {
                // Check if filename matches pattern: base_name-WIDTHxHEIGHT.ext
                if let Some(ext_start) = thumb_name.rfind('.') {
                    let before_ext = &thumb_name[..ext_start];
                    if let Some(dash_pos) = before_ext.rfind('-') {
                        let size_part = &before_ext[dash_pos + 1..];
                        // Check if it's WIDTHxHEIGHT format
                        size_part.contains('x')
                            && size_part.split('x').count() == 2
                            && size_part.split('x').all(|s| s.parse::<u32>().is_ok())
                    } else {
                        false
                    }
                } else {
                    false
                }
            })
            .collect();

        // Delete thumbnail physical files and database records
        for (thumb_id, thumb_name, thumb_path) in &actual_thumbnails {
            let file_path = format!("static/media/{}/{}", thumb_path, thumb_name);
            let _ = std::fs::remove_file(&file_path);
            let _ = db.execute("DELETE FROM media WHERE id = ?", [thumb_id]);
        }

        // Delete original file physical file and database record
        let file_path = format!("static/media/{}/{}", path, name);
        let _ = std::fs::remove_file(&file_path);
        let _ = db.execute("DELETE FROM media WHERE id = ?", [media_id]);
    }

    Redirect::to("/admin/media").into_response()
}

async fn admin_upload_media(
    jar: CookieJar,
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    while let Some(field) = multipart.next_field().await.unwrap_or(None) {
        let file_name = field.file_name().unwrap_or("unknown").to_string();
        let content_type = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_string();
        let data = field.bytes().await.unwrap_or_default();

        if data.is_empty() {
            continue;
        }

        // Determine media type and create path
        let media_type = if content_type.starts_with("image/") {
            "image"
        } else if content_type.starts_with("video/") {
            "video"
        } else if content_type.starts_with("audio/") {
            "audio"
        } else {
            "file"
        };

        let now = chrono::Utc::now();
        let year = now.format("%Y").to_string();
        let month = now.format("%m").to_string();

        // Create directory
        let dir_path = format!("static/media/{}/{}", year, month);
        std::fs::create_dir_all(&dir_path).unwrap_or_default();

        // Determine file extension and convert to WebP if image
        let mut final_name = file_name.clone();
        let mut final_data = data.to_vec();
        let mut media_type_final = media_type.to_string();

        if media_type == "image" {
            // Convert to WebP
            let webp_name = std::path::Path::new(&file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("image")
                .to_string()
                + ".webp";

            // Use image crate to convert
            if let Ok(img) = image::load_from_memory(&data) {
                let mut buffer = std::io::Cursor::new(Vec::new());
                if img.write_to(&mut buffer, image::ImageFormat::WebP).is_ok() {
                    final_name = webp_name;
                    final_data = buffer.into_inner();
                    media_type_final = "image".to_string();
                }
            }
        }

        let file_path = format!("{}/{}", year, month);
        let full_path = format!("{}/{}", dir_path, final_name);

        // Save file
        if std::fs::write(&full_path, &final_data).is_err() {
            continue;
        }

        // Insert into database
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = db.execute(
            "INSERT INTO media (path, name, size, media_type, uploaded_at) VALUES (?, ?, ?, ?, ?)",
            (
                file_path,
                final_name,
                final_data.len() as i64,
                media_type_final,
                now.to_rfc3339(),
            ),
        );
    }

    Redirect::to("/admin/media").into_response()
}

#[derive(Template)]
#[template(path = "admin/ai_providers.html")]
struct AiProvidersTemplate {
    providers: Vec<issue_intelligence::Provider>,
    csrf_token: String,
    error: Option<String>,
    notice: Option<String>,
    encryption_ready: bool,
    default_prompt: String,
}

#[derive(Debug, Deserialize)]
struct AiProviderForm {
    csrf_token: String,
    provider_id: Option<i64>,
    name: String,
    protocol: String,
    api_url: String,
    secret_ref: Option<String>,
    secret: Option<String>,
    model: String,
    timeout_seconds: Option<String>,
    prompt: Option<String>,
    enabled: Option<String>,
    is_default: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IntelligenceRunForm {
    csrf_token: String,
}

#[derive(Debug, Deserialize)]
struct IntelligenceSettingsForm {
    csrf_token: String,
    stale_days: String,
    max_tasks: String,
    developer_hours_per_task: String,
    dev_ai_enabled: String,
    dev_ai_provider_id: String,
    dev_ai_max_repos: String,
    dev_ai_max_commits: String,
    dev_ai_max_prs: String,
    dev_ai_days: String,
    dev_ai_prompt: String,
    dev_ai_apply_mode: String,
    ai_investigation_steps: String,
    ai_deep_investigation_steps: String,
    investigation_auto_enabled: Option<String>,
    investigation_auto_schedule_time: Option<String>,
}

#[derive(Template)]
#[template(path = "tasks/intelligence.html")]
struct IntelligenceTemplate {
    current_user: Option<User>,
    summary: Option<issue_intelligence::ReportSummary>,
    history: Vec<issue_intelligence::ReportSummary>,
    candidates: Vec<issue_intelligence::AnalysisView>,
    clusters: Vec<issue_intelligence::ClusterView>,
    suggestions: Vec<developer_matching::SuggestionView>,
    stale_days: i64,
    max_tasks: i64,
    developer_hours_per_task: i64,
    dev_ai_enabled: bool,
    dev_ai_provider_id: String,
    dev_ai_max_repos: usize,
    dev_ai_max_commits: usize,
    dev_ai_max_prs: usize,
    dev_ai_days: i64,
    dev_ai_prompt: String,
    dev_ai_apply_mode: String,
    ai_investigation_steps: i64,
    ai_deep_investigation_steps: i64,
    investigation_auto_enabled: bool,
    investigation_auto_schedule_time: String,
    providers: Vec<issue_intelligence::Provider>,
    labels: Vec<labels::Label>,
    label_state: labels::LabelRunState,
    label_running: bool,
    label_auto: bool,
    label_ai_ready: bool,
    csrf_token: String,
    error: Option<String>,
    notice: Option<String>,
    analysis_running: bool,
}

#[derive(Debug, Deserialize)]
struct DeveloperProfileForm {
    csrf_token: String,
    user_id: Option<i64>,
    skills: String,
    weekly_capacity_hours: String,
    wip_limit: String,
    notes: String,
    github_login: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeveloperAiRunForm {
    csrf_token: String,
}

#[derive(Debug, Deserialize)]
struct DeveloperAiDecisionForm {
    csrf_token: String,
}

struct DeveloperCard {
    profile: developer_matching::ProfileView,
    analysis: Option<profile_analysis::AnalysisView>,
    avatar_url: Option<String>,
}

#[derive(Template)]
#[template(path = "tasks/developers.html")]
struct DevelopersTemplate {
    current_user: Option<User>,
    cards: Vec<DeveloperCard>,
    ai_enabled: bool,
    developer_hours_per_task: i64,
    csrf_token: String,
    error: Option<String>,
    notice: Option<String>,
}

#[derive(Template)]
#[template(path = "admin/settings.html")]
struct AdminSettingsTemplate {
    current_user: Option<User>,
    site_title: String,
    ai_protocol: ai::AiProtocol,
    ai_api_url: String,
    ai_api_key_configured: bool,
    ai_model: String,
    ai_classification_prompt: String,
    ai_timeout_seconds: u64,
    csrf_token: String,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SettingsForm {
    csrf_token: String,
    site_title: String,
    ai_protocol: Option<String>,
    ai_api_url: Option<String>,
    ai_api_key: Option<String>,
    clear_ai_api_key: Option<String>,
    ai_model: Option<String>,
    ai_classification_prompt: Option<String>,
    ai_timeout_seconds: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AdminSettingsQuery {
    error: Option<String>,
    notice: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReviewForm {
    csrf_token: String,
    state: String,
    final_priority: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AssignmentDecisionForm {
    csrf_token: String,
    decision: String,
    candidate_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct TriageDecisionForm {
    csrf_token: String,
    decision: String,
    final_status: Option<String>,
    final_priority: Option<String>,
}

#[derive(Template)]
#[template(path = "tasks/calibration.html")]
struct CalibrationTemplate {
    current_user: Option<User>,
    view: feedback::CalibrationView,
    csrf_token: String,
    error: Option<String>,
    notice: Option<String>,
    latest_run: Option<triage::TriageRun>,
    triage_running: bool,
}

#[derive(Debug, Deserialize)]
struct BeautifyForm {
    content: String,
    prompt: Option<String>,
}

fn settings_error_message(error: Option<&str>) -> Option<String> {
    match error {
        Some("csrf") => Some("会话校验失败，请重新提交".to_string()),
        Some("invalid_protocol") => Some("请选择有效的 AI API 协议，设置未保存".to_string()),
        Some("invalid_timeout") => {
            Some("AI 超时必须为 5 到 120 之间的整数秒，设置未保存".to_string())
        }
        Some("invalid_prompt") => {
            Some("任务分类提示词不能超过 4000 个字符，设置未保存".to_string())
        }
        Some("invalid_url") => {
            Some("AI API 地址必须为有效的 HTTP 或 HTTPS 地址，设置未保存".to_string())
        }
        Some("invalid") => Some("供应商配置无效，请检查名称、密钥、超时和提示词".to_string()),
        _ => None,
    }
}

async fn admin_ai_page(
    jar: CookieJar,
    Query(query): Query<AdminSettingsQuery>,
    State(state): State<AppState>,
) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    Html(
        AiProvidersTemplate {
            providers: issue_intelligence::list_providers(&db).unwrap_or_default(),
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: settings_error_message(query.error.as_deref()),
            notice: decoded_notice(query.notice.as_deref()),
            encryption_ready: std::env::var("KB_SECRET_KEY")
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false),
            default_prompt: issue_intelligence::DEFAULT_PROMPT.to_string(),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn admin_ai_save(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<AiProviderForm>,
) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/admin/ai?error=csrf").into_response();
    }
    let timeout_seconds = form
        .timeout_seconds
        .as_deref()
        .and_then(|value| ai::parse_timeout_seconds(value).ok())
        .unwrap_or(ai::DEFAULT_AI_TIMEOUT_SECONDS);
    let input = issue_intelligence::ProviderInput {
        name: form.name,
        protocol: form.protocol,
        api_url: form.api_url,
        model: form.model,
        timeout_seconds,
        prompt: form
            .prompt
            .unwrap_or_else(|| issue_intelligence::DEFAULT_PROMPT.to_string()),
        secret_ref: form.secret_ref.unwrap_or_default(),
        secret: form.secret.unwrap_or_default(),
        enabled: form.enabled.as_deref() != Some("0"),
        is_default: form.is_default.as_deref() == Some("1"),
    };
    if let Err(error) = issue_intelligence::save_provider(&db, &input, form.provider_id) {
        eprintln!("AI provider validation failed: {}", error);
        return Redirect::to("/admin/ai?error=invalid").into_response();
    }
    Redirect::to("/admin/ai?notice=saved").into_response()
}

async fn admin_ai_delete(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(provider_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
        return Redirect::to("/admin/ai?error=csrf").into_response();
    }
    let _ = db.execute("DELETE FROM ai_providers WHERE id=?1", [provider_id]);
    Redirect::to("/admin/ai?notice=deleted").into_response()
}

#[derive(Debug, Deserialize)]
struct AiProviderTestForm {
    csrf_token: String,
}

async fn admin_ai_test(
    jar: CookieJar,
    Path(provider_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<AiProviderTestForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return json_error(StatusCode::UNAUTHORIZED, "未登录");
    };
    if !user_is_admin(&user) {
        return json_error(StatusCode::FORBIDDEN, "仅管理员可测试 AI 供应商");
    }
    let (provider, config) = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, &form.csrf_token) {
            return json_error(StatusCode::FORBIDDEN, "CSRF 校验失败，请刷新页面后重试");
        }
        match issue_intelligence::provider_test_config(&db, provider_id) {
            Ok(ok) => ok,
            Err(error) if error.contains("不存在") => {
                return json_error(StatusCode::NOT_FOUND, &error);
            }
            Err(error) => return json_error(StatusCode::BAD_REQUEST, &error),
        }
    };

    let started = Instant::now();
    match config
        .complete(
            Some("你是 AI 连通性测试助手。"),
            "这是一条连通性测试，请只回复 OK。",
            64,
        )
        .await
    {
        Ok(reply) => {
            let reply: String = reply.trim().chars().take(200).collect();
            Json(serde_json::json!({
                "ok": true,
                "provider": provider.name,
                "protocol": provider.protocol,
                "model": provider.model,
                "elapsed_ms": started.elapsed().as_millis() as u64,
                "reply": reply,
            }))
            .into_response()
        }
        Err(error) => {
            eprintln!(
                "AI provider test failed (provider {}): {}",
                provider.id, error
            );
            json_error(StatusCode::BAD_GATEWAY, &error)
        }
    }
}

async fn intelligence_page(
    jar: CookieJar,
    Query(query): Query<TaskListQuery>,
    State(state): State<AppState>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let is_admin = user_is_admin(&user);
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let summary = issue_intelligence::latest_report(&db, user.id, is_admin).unwrap_or_default();
    let analysis_running = summary
        .as_ref()
        .map(|report| report.status == "running")
        .unwrap_or(false)
        || state
            .analysis_running
            .load(std::sync::atomic::Ordering::SeqCst);
    let history = issue_intelligence::report_history(&db, user.id, is_admin).unwrap_or_default();
    let mut candidates = summary
        .as_ref()
        .map(|report| {
            issue_intelligence::analyses(&db, report.id, user.id, is_admin).unwrap_or_default()
        })
        .unwrap_or_default();
    feedback::decorate_issues(&db, &mut candidates, user.id, is_admin).unwrap_or_default();
    let visible_tasks: std::collections::HashSet<i64> =
        candidates.iter().map(|item| item.task_id).collect();
    let clusters = summary
        .as_ref()
        .map(|report| issue_intelligence::clusters(&db, report.id, is_admin).unwrap_or_default())
        .unwrap_or_default();
    let mut suggestions = summary
        .as_ref()
        .map(|report| {
            developer_matching::suggestions_for_report(&db, report.id).unwrap_or_default()
        })
        .unwrap_or_default()
        .into_iter()
        .filter(|suggestion| visible_tasks.contains(&suggestion.task_id))
        .collect::<Vec<_>>();
    feedback::decorate_assignments(&db, &mut suggestions, user.id, is_admin).unwrap_or_default();
    let stale_days = get_setting(&db, "issue_stale_days")
        .and_then(|value| value.parse().ok())
        .unwrap_or(90);
    let max_tasks = get_setting(&db, "issue_max_tasks")
        .and_then(|value| value.parse().ok())
        .unwrap_or(200);
    let developer_hours_per_task = get_setting(&db, "developer_hours_per_task")
        .and_then(|value| value.parse().ok())
        .unwrap_or(4);
    let ai_investigation_steps = investigation::clamp_steps(
        get_setting(&db, "ai_investigation_steps")
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(investigation::DEFAULT_INVESTIGATION_STEPS),
    );
    let ai_deep_investigation_steps = investigation::clamp_steps(
        get_setting(&db, "ai_deep_investigation_steps")
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(investigation::DEFAULT_DEEP_INVESTIGATION_STEPS),
    );
    let dev_ai = profile_analysis::load_settings(&db);
    let providers = issue_intelligence::list_providers(&db).unwrap_or_default();
    let investigation_auto_enabled = get_setting(&db, "investigation_auto_enabled")
        .map(|value| value == "1")
        .unwrap_or(false);
    let investigation_auto_schedule_time =
        get_setting(&db, "investigation_auto_schedule_time")
            .unwrap_or_else(|| investigation::DEFAULT_AUTO_SCHEDULE_TIME.to_string());
    let label_state = labels::load_state(&db);
    let label_running = state
        .issue_label_running
        .load(std::sync::atomic::Ordering::SeqCst);
    let label_auto = labels::auto_enabled(&db);
    let label_ai_ready = labels::ai_ready(&db);
    let all_labels = labels::list_labels(&db).unwrap_or_default();
    Html(
        IntelligenceTemplate {
            current_user: Some(user),
            summary,
            history,
            candidates,
            clusters,
            suggestions,
            stale_days,
            max_tasks,
            developer_hours_per_task,
            dev_ai_enabled: dev_ai.enabled,
            dev_ai_provider_id: dev_ai
                .provider_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            dev_ai_max_repos: dev_ai.max_repos,
            dev_ai_max_commits: dev_ai.max_commits,
            dev_ai_max_prs: dev_ai.max_prs,
            dev_ai_days: dev_ai.days,
            dev_ai_prompt: dev_ai.prompt,
            dev_ai_apply_mode: dev_ai.apply_mode.as_str().to_string(),
            ai_investigation_steps,
            ai_deep_investigation_steps,
            investigation_auto_enabled,
            investigation_auto_schedule_time,
            providers,
            labels: all_labels,
            label_state,
            label_running,
            label_auto,
            label_ai_ready,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: task_error_message(query.error.as_deref()),
            notice: match query.notice.as_deref() {
                Some("analysis_started") => {
                    Some("已开始后台全局分析，运行期间本页会自动刷新".to_string())
                }
                Some("analysis_running") => {
                    Some("全局分析已经在后台运行，请等待完成".to_string())
                }
                Some("label_started") => {
                    Some("已开始后台 AI 打标，运行期间本页会自动刷新".to_string())
                }
                Some("label_running") => Some("打标任务已经在后台运行，请等待完成".to_string()),
                Some("label_saved") => Some("标签库已更新".to_string()),
                Some("label_auto_saved") => Some("自动补标设置已保存".to_string()),
                other => decoded_notice(other),
            },
            analysis_running,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn intelligence_run(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<IntelligenceRunForm>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let is_admin = user_is_admin(&user);
    {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, &form.csrf_token) {
            return Redirect::to("/tasks/intelligence?error=csrf").into_response();
        }
    }
    if state
        .analysis_running
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        return Redirect::to("/tasks/intelligence?notice=analysis_running").into_response();
    }
    let db = state.db.clone();
    let flag = state.analysis_running.clone();
    tokio::spawn(async move {
        let _guard = RunFlagGuard(flag);
        match issue_intelligence::run(db, user.id, is_admin, None).await {
            Ok(report_id) => eprintln!("Issue intelligence run finished: report={}", report_id),
            Err(error) => eprintln!("Issue intelligence run failed: {}", error),
        }
    });
    Redirect::to("/tasks/intelligence?notice=analysis_started").into_response()
}

async fn intelligence_status(jar: CookieJar, State(state): State<AppState>) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return json_error(StatusCode::UNAUTHORIZED, "未登录");
    };
    if !user_is_admin(&user) {
        return json_error(StatusCode::FORBIDDEN, "仅管理员可查看分析状态");
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let report = issue_intelligence::latest_report(&db, user.id, true)
        .ok()
        .flatten();
    let running = report
        .as_ref()
        .map(|report| report.status == "running")
        .unwrap_or(false)
        || state
            .analysis_running
            .load(std::sync::atomic::Ordering::SeqCst);
    let history = issue_intelligence::report_history(&db, user.id, true).unwrap_or_default();
    let report_json = |report: &issue_intelligence::ReportSummary| {
        serde_json::json!({
            "id": report.id,
            "status": report.status,
            "scanned_count": report.scanned_count,
            "analyzed_count": report.analyzed_count,
            "duplicate_count": report.duplicate_count,
            "stale_count": report.stale_count,
            "error_count": report.error_count,
            "duration_seconds": report.duration_seconds,
            "message": report.message,
            "created_at": report.created_at,
        })
    };
    Json(serde_json::json!({
        "running": running,
        "report": report.as_ref().map(|report| report_json(report)),
        "history": history.iter().map(|report| report_json(report)).collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn intelligence_settings(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<IntelligenceSettingsForm>,
) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/tasks/intelligence?error=csrf").into_response();
    }
    let Ok(stale_days) = form.stale_days.parse::<i64>() else {
        return Redirect::to("/tasks/intelligence?error=invalid").into_response();
    };
    let Ok(max_tasks) = form.max_tasks.parse::<i64>() else {
        return Redirect::to("/tasks/intelligence?error=invalid").into_response();
    };
    let Ok(developer_hours_per_task) = form.developer_hours_per_task.parse::<i64>() else {
        return Redirect::to("/tasks/intelligence?error=invalid").into_response();
    };
    if !(1..=3650).contains(&stale_days)
        || !(1..=500).contains(&max_tasks)
        || !(1..=40).contains(&developer_hours_per_task)
    {
        return Redirect::to("/tasks/intelligence?error=invalid").into_response();
    }
    let Ok(ai_investigation_steps) = form.ai_investigation_steps.parse::<i64>() else {
        return Redirect::to("/tasks/intelligence?error=invalid").into_response();
    };
    let Ok(ai_deep_investigation_steps) = form.ai_deep_investigation_steps.parse::<i64>() else {
        return Redirect::to("/tasks/intelligence?error=invalid").into_response();
    };
    if !(3..=30).contains(&ai_investigation_steps)
        || !(3..=30).contains(&ai_deep_investigation_steps)
    {
        return Redirect::to("/tasks/intelligence?error=invalid").into_response();
    }
    let _ = set_setting(&db, "issue_stale_days", &stale_days.to_string());
    let _ = set_setting(&db, "issue_max_tasks", &max_tasks.to_string());
    let _ = set_setting(
        &db,
        "developer_hours_per_task",
        &developer_hours_per_task.to_string(),
    );
    let _ = set_setting(
        &db,
        "ai_investigation_steps",
        &ai_investigation_steps.to_string(),
    );
    let _ = set_setting(
        &db,
        "ai_deep_investigation_steps",
        &ai_deep_investigation_steps.to_string(),
    );
    let investigation_auto_enabled = form.investigation_auto_enabled.as_deref() == Some("1");
    let _ = set_setting(
        &db,
        "investigation_auto_enabled",
        if investigation_auto_enabled { "1" } else { "0" },
    );
    let schedule_time = form
        .investigation_auto_schedule_time
        .as_deref()
        .unwrap_or(investigation::DEFAULT_AUTO_SCHEDULE_TIME);
    let schedule_time = if chrono::NaiveTime::parse_from_str(schedule_time, "%H:%M").is_ok() {
        schedule_time.to_string()
    } else {
        investigation::DEFAULT_AUTO_SCHEDULE_TIME.to_string()
    };
    let _ = set_setting(&db, "investigation_auto_schedule_time", &schedule_time);
    let profile_settings =
        match profile_analysis::parse_settings(&profile_analysis::SettingsInput {
            enabled: form.dev_ai_enabled == "1",
            provider_id: form.dev_ai_provider_id,
            max_repos: form.dev_ai_max_repos,
            max_commits: form.dev_ai_max_commits,
            max_prs: form.dev_ai_max_prs,
            days: form.dev_ai_days,
            prompt: form.dev_ai_prompt,
            apply_mode: form.dev_ai_apply_mode,
        }) {
            Ok(settings) => settings,
            Err(error) => {
                eprintln!("Developer profile AI settings rejected: {}", error);
                return Redirect::to("/tasks/intelligence?error=invalid").into_response();
            }
        };
    if let Err(error) = profile_analysis::save_settings(&db, &profile_settings) {
        eprintln!("Developer profile AI settings save failed: {}", error);
        return Redirect::to("/tasks/intelligence?error=invalid").into_response();
    }
    Redirect::to("/tasks/intelligence").into_response()
}

#[derive(Debug, Deserialize)]
struct LabelRunForm {
    csrf_token: String,
    mode: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LabelLibraryForm {
    csrf_token: String,
    action: String,
    label_id: Option<String>,
    group_name: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LabelAutoForm {
    csrf_token: String,
    enabled: Option<String>,
}

async fn task_labels_update(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let csrf_token = pairs
        .iter()
        .find(|(key, _)| key == "csrf_token")
        .map(|(_, value)| value.as_str())
        .unwrap_or_default();
    if !verify_csrf(&db, &jar, csrf_token) {
        return redirect_to_error(&format!("/tasks/{}", task_id), "csrf");
    }
    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        match tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)) {
            Ok(access) => access,
            Err(_) => return redirect_to_error("/tasks", "permission"),
        };
    let mut label_ids = Vec::new();
    for (key, _) in &pairs {
        let Some(raw) = key.strip_prefix("label_") else {
            continue;
        };
        if let Ok(id) = raw.parse::<i64>() {
            if !label_ids.contains(&id) {
                label_ids.push(id);
            }
        }
    }
    match labels::set_task_labels(&db, task_id, &label_ids, &access) {
        Ok(_) => redirect_to_notice(&format!("/tasks/{}", task_id), "标签已保存"),
        Err(code) => redirect_to_error(&format!("/tasks/{}", task_id), &code),
    }
}

async fn task_labels_run(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<LabelRunForm>,
) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error("/tasks/intelligence", "csrf");
    }
    if !labels::ai_ready(&db) {
        return redirect_to_error("/tasks/intelligence", "label_ai_unavailable");
    }
    let mode = match form.mode.as_deref() {
        Some("all") => "all",
        _ => "missing",
    }
    .to_string();
    if state
        .issue_label_running
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return Redirect::to("/tasks/intelligence?notice=label_running").into_response();
    }
    let db = state.db.clone();
    let running = state.issue_label_running.clone();
    tokio::spawn(async move {
        let summary = labels::run_batch(db, mode, running).await;
        eprintln!("Issue labeling finished: {}", summary.message);
    });
    Redirect::to("/tasks/intelligence?notice=label_started").into_response()
}

async fn task_labels_status(jar: CookieJar, State(state): State<AppState>) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let running = state
        .issue_label_running
        .load(std::sync::atomic::Ordering::SeqCst);
    Json(labels::status(&db, running)).into_response()
}

async fn task_labels_library(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<LabelLibraryForm>,
) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error("/tasks/intelligence", "csrf");
    }
    let label_id = optional_id_to_i64(form.label_id).unwrap_or_default();
    let group_name = form.group_name.unwrap_or_default();
    let name = form.name.unwrap_or_default();
    match labels::save_label(&db, form.action.trim(), label_id, &group_name, &name) {
        Ok(_) => Redirect::to("/tasks/intelligence?notice=label_saved").into_response(),
        Err(code) => redirect_to_error("/tasks/intelligence", &code),
    }
}

async fn task_labels_auto(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<LabelAutoForm>,
) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error("/tasks/intelligence", "csrf");
    }
    let enabled = form.enabled.as_deref() == Some("1");
    let _ = set_setting(&db, labels::AUTO_SETTING, if enabled { "1" } else { "0" });
    Redirect::to("/tasks/intelligence?notice=label_auto_saved").into_response()
}

async fn intelligence_review(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(analysis_id): Path<i64>,
    Form(form): Form<ReviewForm>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/tasks/intelligence?error=csrf").into_response();
    }
    let decision = match form.state.as_str() {
        "reviewed" if form.final_priority.is_some() => feedback::Decision::Modified,
        "reviewed" => feedback::Decision::Accepted,
        "dismissed" => feedback::Decision::Rejected,
        _ => return Redirect::to("/tasks/intelligence?error=invalid").into_response(),
    };
    if let Err(error) = feedback::decide_issue(
        &db,
        analysis_id,
        decision,
        form.final_priority.as_deref(),
        user.id,
        user_is_admin(&user),
    ) {
        eprintln!("Issue feedback decision failed: {}", error);
        return Redirect::to("/tasks/intelligence?error=feedback_failed").into_response();
    }
    Redirect::to("/tasks/intelligence?notice=decided").into_response()
}

async fn intelligence_batch_review(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let csrf_token = pairs
        .iter()
        .find(|(key, _)| key == "csrf_token")
        .map(|(_, value)| value.as_str())
        .unwrap_or_default();
    if !verify_csrf(&db, &jar, csrf_token) {
        return redirect_to_error("/tasks/intelligence", "csrf");
    }
    let mut ids: Vec<i64> = Vec::new();
    for (key, value) in &pairs {
        if key != "ids" {
            continue;
        }
        if let Ok(id) = value.parse::<i64>() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return redirect_to_error("/tasks/intelligence", "invalid");
    }
    let mut applied = 0usize;
    let mut failed = 0usize;
    for id in ids {
        match feedback::decide_issue(
            &db,
            id,
            feedback::Decision::Accepted,
            None,
            user.id,
            user_is_admin(&user),
        ) {
            Ok(()) => applied += 1,
            Err(error) => {
                failed += 1;
                eprintln!("Batch issue review {} failed: {}", id, error);
            }
        }
    }
    let message = if failed == 0 {
        format!("批量采纳完成：成功 {} 条", applied)
    } else {
        format!(
            "批量采纳完成：成功 {} 条，未处理 {} 条（可能已处理、证据已变化或无权限）",
            applied, failed
        )
    };
    redirect_to_notice("/tasks/intelligence", &message)
}

async fn calibration_page(
    jar: CookieJar,
    Query(query): Query<TaskListQuery>,
    State(state): State<AppState>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let is_admin = user_is_admin(&user);
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let view = match feedback::calibration(&db, user.id, is_admin) {
        Ok(view) => view,
        Err(error) => {
            eprintln!("Calibration query failed: {}", error);
            return Redirect::to("/tasks?error=classification_failed").into_response();
        }
    };
    let latest_run = triage::list_runs(&db, 1)
        .ok()
        .and_then(|runs| runs.into_iter().next());
    let triage_running = latest_run
        .as_ref()
        .map(|run| run.status == "running")
        .unwrap_or(false)
        || state
            .triage_manual_running
            .load(std::sync::atomic::Ordering::SeqCst);
    Html(
        CalibrationTemplate {
            current_user: Some(user),
            view,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: task_error_message(query.error.as_deref()),
            notice: match query.notice.as_deref() {
                Some("triaged_started") => {
                    Some("已开始后台运行每日分类，运行期间本页会自动刷新".to_string())
                }
                Some("triaged_running") => {
                    Some("每日分类已经在后台运行，请等待完成".to_string())
                }
                other => decoded_notice(other),
            },
            latest_run,
            triage_running,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

struct RunFlagGuard(Arc<std::sync::atomic::AtomicBool>);

impl Drop for RunFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

async fn calibration_run(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<IntelligenceRunForm>,
) -> Response {
    if let Err(response) = admin_only(&jar, &state) {
        return response;
    }
    {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, &form.csrf_token) {
            return Redirect::to("/tasks/calibration?error=csrf").into_response();
        }
        if triage::running(&db).unwrap_or(false) {
            return Redirect::to("/tasks/calibration?notice=triaged_running").into_response();
        }
    }
    if state
        .triage_manual_running
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        return Redirect::to("/tasks/calibration?notice=triaged_running").into_response();
    }
    let db = state.db.clone();
    let flag = state.triage_manual_running.clone();
    tokio::spawn(async move {
        let _guard = RunFlagGuard(flag);
        let summary = triage::run(db, triage::TriageTrigger::Manual).await;
        eprintln!(
            "Manual AI triage finished: status={} message={}",
            summary.status, summary.message
        );
    });
    Redirect::to("/tasks/calibration?notice=triaged_started").into_response()
}

async fn triage_review(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(suggestion_id): Path<i64>,
    Form(form): Form<TriageDecisionForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/tasks/calibration?error=csrf").into_response();
    }
    let decision = match feedback::Decision::parse(&form.decision) {
        Ok(decision) => decision,
        Err(_) => return Redirect::to("/tasks/calibration?error=invalid").into_response(),
    };
    if let Err(error) = feedback::decide_triage(
        &db,
        suggestion_id,
        decision,
        form.final_status.as_deref(),
        form.final_priority.as_deref(),
        user.id,
        user_is_admin(&user),
    ) {
        eprintln!("Triage feedback decision failed: {}", error);
        return Redirect::to("/tasks/calibration?error=feedback_failed").into_response();
    }
    Redirect::to("/tasks/calibration?notice=decided").into_response()
}

async fn assignment_decision(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(analysis_id): Path<i64>,
    Form(form): Form<AssignmentDecisionForm>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/tasks/intelligence?error=csrf").into_response();
    }
    let decision = match feedback::Decision::parse(&form.decision) {
        Ok(decision) => decision,
        Err(_) => return Redirect::to("/tasks/intelligence?error=invalid").into_response(),
    };
    if let Err(error) = feedback::decide_assignment(
        &db,
        analysis_id,
        form.candidate_id,
        decision,
        user.id,
        user_is_admin(&user),
    ) {
        eprintln!("Assignment feedback decision failed: {}", error);
        return Redirect::to("/tasks/intelligence?error=feedback_failed").into_response();
    }
    Redirect::to("/tasks/intelligence?notice=assigned").into_response()
}

async fn developers_page(
    jar: CookieJar,
    Query(query): Query<ProjectListQuery>,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let developer_hours_per_task = get_setting(&db, "developer_hours_per_task")
        .and_then(|value| value.parse().ok())
        .unwrap_or(4);
    let analyses = profile_analysis::latest_analyses(&db).unwrap_or_default();
    let avatars: std::collections::HashMap<i64, String> = db
        .prepare("SELECT id, avatar_url FROM users WHERE COALESCE(TRIM(avatar_url), '') != ''")
        .and_then(|mut stmt| {
            stmt.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
        })
        .unwrap_or_default();
    let cards = developer_matching::list_profiles(&db)
        .unwrap_or_default()
        .into_iter()
        .map(|profile| {
            let analysis = analyses
                .iter()
                .find(|analysis| analysis.user_id == profile.user_id)
                .cloned();
            let avatar_url = avatars.get(&profile.user_id).cloned();
            DeveloperCard {
                profile,
                analysis,
                avatar_url,
            }
        })
        .collect();
    Html(
        DevelopersTemplate {
            current_user: Some(user),
            cards,
            ai_enabled: profile_analysis::load_settings(&db).enabled,
            developer_hours_per_task,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: task_error_message(query.error.as_deref()),
            notice: match query.notice.as_deref() {
                Some("ai_done") => {
                    Some("AI 画像分析完成，草稿已生成，请在成员卡片中确认应用".to_string())
                }
                Some("ai_applied") => {
                    Some("已应用 AI 画像草稿：技能标签已合并，备注已更新".to_string())
                }
                Some("ai_dismissed") => Some("已忽略该 AI 画像草稿".to_string()),
                other => decoded_notice(other),
            },
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn developer_profile_save(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<DeveloperProfileForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let target_user_id = form.user_id.unwrap_or(user.id);
    if !user_is_admin(&user) && target_user_id != user.id {
        return Redirect::to("/tasks/developers?error=permission").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/tasks/developers?error=csrf").into_response();
    }
    let Ok(weekly_capacity_hours) = form.weekly_capacity_hours.parse::<i64>() else {
        return Redirect::to("/tasks/developers?error=invalid").into_response();
    };
    let Ok(wip_limit) = form.wip_limit.parse::<i64>() else {
        return Redirect::to("/tasks/developers?error=invalid").into_response();
    };
    let skills = match developer_matching::parse_skills(&form.skills) {
        Ok(skills) => skills,
        Err(_) => return Redirect::to("/tasks/developers?error=invalid").into_response(),
    };
    let github_login_update = match form.github_login.as_deref() {
        None => None,
        Some(raw) => match github::normalize_github_login(raw) {
            Ok(login) => {
                if let Some(ref value) = login {
                    let taken: i64 = db
                        .query_row(
                            "SELECT COUNT(*) FROM users
                             WHERE id <> ?1 AND lower(COALESCE(github_login, '')) = lower(?2)",
                            params![target_user_id, value],
                            |row| row.get(0),
                        )
                        .unwrap_or(0);
                    if taken > 0 {
                        return Redirect::to("/tasks/developers?error=github_taken")
                            .into_response();
                    }
                }
                Some(login)
            }
            Err(_) => {
                return Redirect::to("/tasks/developers?error=github_invalid").into_response()
            }
        },
    };
    let input = developer_matching::ProfileInput {
        skills,
        weekly_capacity_hours,
        wip_limit,
        notes: form.notes,
    };
    if let Err(error) = developer_matching::save_profile(&db, target_user_id, &input) {
        eprintln!("Developer profile validation failed: {}", error);
        return Redirect::to("/tasks/developers?error=invalid").into_response();
    }
    if let Some(login) = github_login_update {
        if let Err(error) = db.execute(
            "UPDATE users SET github_login = ?1 WHERE id = ?2",
            params![login, target_user_id],
        ) {
            eprintln!("Developer profile GitHub login save failed: {}", error);
            return Redirect::to("/tasks/developers?error=github_taken").into_response();
        }
    }
    Redirect::to("/tasks/developers?notice=saved").into_response()
}

async fn developer_ai_analyze(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(target_user_id): Path<i64>,
    Form(form): Form<DeveloperAiRunForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, &form.csrf_token) {
            return Redirect::to("/tasks/developers?error=csrf").into_response();
        }
        if !user_is_admin(&user) && user.id != target_user_id {
            return Redirect::to("/tasks/developers?error=permission").into_response();
        }
        let has_login = db
            .query_row(
                "SELECT github_login FROM users WHERE id=?1",
                [target_user_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten()
            .map(|login| !login.trim().is_empty())
            .unwrap_or(false);
        if !has_login {
            return Redirect::to("/tasks/developers?error=github_missing").into_response();
        }
        if !profile_analysis::load_settings(&db).enabled {
            return Redirect::to("/tasks/developers?error=ai_disabled").into_response();
        }
    }
    match profile_analysis::run(
        state.db.clone(),
        user.id,
        user_is_admin(&user),
        target_user_id,
    )
    .await
    {
        Ok(_) => Redirect::to("/tasks/developers?notice=ai_done").into_response(),
        Err(error) => {
            eprintln!("Developer profile analysis failed: {}", error);
            Redirect::to("/tasks/developers?error=ai_failed").into_response()
        }
    }
}

async fn developer_ai_apply(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(analysis_id): Path<i64>,
    Form(form): Form<DeveloperAiDecisionForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/tasks/developers?error=csrf").into_response();
    }
    match profile_analysis::apply_analysis(&db, analysis_id, user.id, user_is_admin(&user)) {
        Ok(()) => Redirect::to("/tasks/developers?notice=ai_applied").into_response(),
        Err(error) => {
            eprintln!("Developer profile draft apply failed: {}", error);
            Redirect::to("/tasks/developers?error=ai_failed").into_response()
        }
    }
}

async fn developer_ai_dismiss(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(analysis_id): Path<i64>,
    Form(form): Form<DeveloperAiDecisionForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/tasks/developers?error=csrf").into_response();
    }
    match profile_analysis::dismiss_analysis(&db, analysis_id, user.id, user_is_admin(&user)) {
        Ok(()) => Redirect::to("/tasks/developers?notice=ai_dismissed").into_response(),
        Err(error) => {
            eprintln!("Developer profile draft dismiss failed: {}", error);
            Redirect::to("/tasks/developers?error=ai_failed").into_response()
        }
    }
}

async fn admin_settings_page(
    jar: CookieJar,
    Query(query): Query<AdminSettingsQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    let ai_protocol = ai::AiProtocol::parse(
        &get_setting(&db, "ai_protocol").unwrap_or_else(|| "openai".to_string()),
    )
    .unwrap_or_default();
    let ai_api_url = get_setting(&db, "ai_api_url").unwrap_or_default();
    let ai_api_key_configured = get_setting(&db, "ai_api_key")
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false);
    let ai_model = get_setting(&db, "ai_model").unwrap_or_else(|| "qwen3.7-plus".to_string());
    let ai_classification_prompt = get_setting(&db, "ai_classification_prompt")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| ai::DEFAULT_CLASSIFICATION_PROMPT.to_string());
    let ai_timeout_seconds = get_setting(&db, "ai_timeout_seconds")
        .and_then(|value| ai::parse_timeout_seconds(&value).ok())
        .unwrap_or(ai::DEFAULT_AI_TIMEOUT_SECONDS);
    let csrf_token = get_or_create_csrf_token(&db, &jar).unwrap_or_default();

    Html(
        AdminSettingsTemplate {
            current_user,
            site_title,
            ai_protocol,
            ai_api_url,
            ai_api_key_configured,
            ai_model,
            ai_classification_prompt,
            ai_timeout_seconds,
            csrf_token,
            error: settings_error_message(query.error.as_deref()),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

#[derive(Template)]
#[template(path = "teams.html")]
struct TeamsTemplate {
    current_user: Option<User>,
    teams: Vec<TeamView>,
    all_users: Vec<UserView>,
    csrf_token: String,
    error: Option<String>,
    notice: Option<String>,
}

#[derive(Debug, Clone)]
struct TeamView {
    id: i64,
    name: String,
    description: String,
    member_count: i64,
    members: Vec<TeamMemberView>,
}

#[derive(Debug, Clone)]
struct TeamMemberView {
    user_id: i64,
    username: String,
    display_name: String,
    role: String,
    avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
struct UserView {
    id: i64,
    username: String,
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct TeamForm {
    csrf_token: String,
    name: String,
    description: String,
}

#[derive(Debug, Deserialize)]
struct TeamMemberForm {
    csrf_token: String,
    user_id: String,
    role: String,
}

async fn teams_page(
    jar: CookieJar,
    Query(query): Query<ProjectListQuery>,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    let mut team_stmt = db
        .prepare(
            "SELECT t.id, t.name, t.description, COUNT(m.user_id) as member_count
             FROM teams t LEFT JOIN team_members m ON m.team_id = t.id
             GROUP BY t.id ORDER BY t.name",
        )
        .unwrap();
    let teams: Vec<TeamView> = team_stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .map(|(id, name, description, member_count)| TeamView {
            id,
            name,
            description,
            member_count,
            members: Vec::new(),
        })
        .collect();

    let mut teams_with_members = Vec::new();
    for mut team in teams {
        let mut member_stmt = db
            .prepare(
                "SELECT u.id, u.username, u.display_name, m.role, u.avatar_url
                 FROM team_members m JOIN users u ON u.id = m.user_id
                 WHERE m.team_id = ? ORDER BY m.role DESC, u.display_name",
            )
            .unwrap();
        team.members = member_stmt
            .query_map([team.id], |row| {
                let avatar_url: Option<String> = row.get(4)?;
                Ok(TeamMemberView {
                    user_id: row.get(0)?,
                    username: row.get(1)?,
                    display_name: row.get(2)?,
                    role: row.get(3)?,
                    avatar_url: avatar_url.filter(|value| !value.trim().is_empty()),
                })
            })
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        teams_with_members.push(team);
    }

    let mut user_stmt = db
        .prepare("SELECT id, username, display_name FROM users ORDER BY display_name")
        .unwrap();
    let all_users: Vec<UserView> = user_stmt
        .query_map([], |row| {
            Ok(UserView {
                id: row.get(0)?,
                username: row.get(1)?,
                display_name: row.get(2)?,
            })
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    Html(
        TeamsTemplate {
            current_user: Some(user),
            teams: teams_with_members,
            all_users,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: task_error_message(query.error.as_deref()),
            notice: decoded_notice(query.notice.as_deref()),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn team_create(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<TeamForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    if !user_is_admin(&user) {
        return Redirect::to("/teams?error=permission").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/teams?error=csrf").into_response();
    }
    let name = form.name.trim().to_string();
    if name.is_empty() || name.len() > 100 {
        return Redirect::to("/teams?error=invalid").into_response();
    }
    let description = form.description.trim().chars().take(500).collect::<String>();
    if let Err(_) = db.execute(
        "INSERT INTO teams (name, description) VALUES (?1, ?2)",
        params![name, description],
    ) {
        return Redirect::to("/teams?error=invalid").into_response();
    }
    Redirect::to("/teams?notice=created").into_response()
}

async fn team_member_add(
    jar: CookieJar,
    Path(team_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TeamMemberForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    if !user_is_admin(&user) {
        return Redirect::to("/teams?error=permission").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/teams?error=csrf").into_response();
    }
    let Ok(user_id) = form.user_id.parse::<i64>() else {
        return Redirect::to("/teams?error=invalid").into_response();
    };
    let role = if form.role == "lead" { "lead" } else { "member" };
    if let Err(_) = db.execute(
        "INSERT INTO team_members (team_id, user_id, role) VALUES (?1, ?2, ?3)
         ON CONFLICT(team_id, user_id) DO UPDATE SET role=excluded.role",
        params![team_id, user_id, role],
    ) {
        return Redirect::to("/teams?error=invalid").into_response();
    }
    Redirect::to("/teams?notice=member_added").into_response()
}

async fn team_member_remove(
    jar: CookieJar,
    Path((team_id, user_id)): Path<(i64, i64)>,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    if !user_is_admin(&user) {
        return Redirect::to("/teams?error=permission").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
        return Redirect::to("/teams?error=csrf").into_response();
    }
    let _ = db.execute(
        "DELETE FROM team_members WHERE team_id = ?1 AND user_id = ?2",
        params![team_id, user_id],
    );
    Redirect::to("/teams?notice=member_removed").into_response()
}

#[derive(Template)]
#[template(path = "resources/list.html")]
struct ResourcesListTemplate {
    current_user: Option<User>,
    resources: Vec<resources::Resource>,
    providers: Vec<String>,
    filters: resources::ResourceFilters,
    csrf_token: String,
    error: Option<String>,
    notice: Option<String>,
}

#[derive(Template)]
#[template(path = "resources/detail.html")]
struct ResourceDetailTemplate {
    current_user: Option<User>,
    resource: resources::Resource,
    csrf_token: String,
    error: Option<String>,
    notice: Option<String>,
}

#[derive(Template)]
#[template(path = "resources/form.html")]
struct ResourceFormTemplate {
    current_user: Option<User>,
    resource: Option<resources::Resource>,
    csrf_token: String,
    error: Option<String>,
    resource_type: String,
    status: String,
}

#[derive(Debug, Deserialize)]
struct ResourceQuery {
    status: Option<String>,
    resource_type: Option<String>,
    provider: Option<String>,
    error: Option<String>,
    notice: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ResourceFormData {
    csrf_token: String,
    name: String,
    resource_type: Option<String>,
    os: Option<String>,
    os_version: Option<String>,
    kernel: Option<String>,
    arch: Option<String>,
    public_ip: Option<String>,
    private_ip: Option<String>,
    ssh_port: Option<String>,
    cpu: Option<String>,
    memory_gb: Option<String>,
    disk_gb: Option<String>,
    status: Option<String>,
    provider: Option<String>,
    region: Option<String>,
    role: Option<String>,
    notes: Option<String>,
}

async fn resources_page(
    jar: CookieJar,
    Query(query): Query<ResourceQuery>,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    let filters = resources::ResourceFilters {
        status: query.status.clone(),
        resource_type: query.resource_type.clone(),
        provider: query.provider.clone(),
    };

    let resources = resources::list_resources(&db, &filters).unwrap_or_default();
    let providers = resources::list_providers(&db).unwrap_or_default();

    Html(
        ResourcesListTemplate {
            current_user: Some(user),
            resources,
            providers,
            filters,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: task_error_message(query.error.as_deref()),
            notice: decoded_notice(query.notice.as_deref()),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn resource_new_page(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    Html(
        ResourceFormTemplate {
            current_user: Some(user),
            resource: None,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: None,
            resource_type: "server".to_string(),
            status: "active".to_string(),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn resource_create(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<ResourceFormData>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/resources?error=csrf").into_response();
    }

    let name = form.name.trim();
    if name.is_empty() {
        return Redirect::to("/resources/new?error=name_required").into_response();
    }

    let resource_type = form.resource_type.as_deref().unwrap_or("server");
    let status = form.status.as_deref().unwrap_or("active");
    let ssh_port = form
        .ssh_port
        .as_deref()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(22);
    let memory_gb = form.memory_gb.as_deref().and_then(|v| v.parse::<f64>().ok());
    let disk_gb = form.disk_gb.as_deref().and_then(|v| v.parse::<f64>().ok());

    match resources::create_resource(
        &db,
        name,
        resource_type,
        form.os.as_deref().unwrap_or(""),
        form.os_version.as_deref().unwrap_or(""),
        form.kernel.as_deref().unwrap_or(""),
        form.arch.as_deref().unwrap_or(""),
        form.public_ip.as_deref().unwrap_or(""),
        form.private_ip.as_deref().unwrap_or(""),
        ssh_port,
        form.cpu.as_deref().unwrap_or(""),
        memory_gb,
        disk_gb,
        status,
        form.provider.as_deref().unwrap_or(""),
        form.region.as_deref().unwrap_or(""),
        form.role.as_deref().unwrap_or(""),
        form.notes.as_deref().unwrap_or(""),
        Some(user.id),
    ) {
        Ok(_) => Redirect::to("/resources?notice=created").into_response(),
        Err(_) => Redirect::to("/resources/new?error=create_failed").into_response(),
    }
}

async fn resource_detail_page(
    jar: CookieJar,
    Path(id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    let Some(resource) = resources::get_resource(&db, id).unwrap_or(None) else {
        return Redirect::to("/resources?error=not_found").into_response();
    };

    Html(
        ResourceDetailTemplate {
            current_user: Some(user),
            resource,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: None,
            notice: None,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn resource_edit_page(
    jar: CookieJar,
    Path(id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());

    let Some(resource) = resources::get_resource(&db, id).unwrap_or(None) else {
        return Redirect::to("/resources?error=not_found").into_response();
    };

    let resource_type = resource.resource_type.clone();
    let status = resource.status.clone();

    Html(
        ResourceFormTemplate {
            current_user: Some(user),
            resource: Some(resource),
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            error: None,
            resource_type,
            status,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn resource_update(
    jar: CookieJar,
    Path(id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<ResourceFormData>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to(&format!("/resources/{}?error=csrf", id)).into_response();
    }

    let name = form.name.trim();
    if name.is_empty() {
        return Redirect::to(&format!("/resources/{}/edit?error=name_required", id)).into_response();
    }

    let resource_type = form.resource_type.as_deref().unwrap_or("server");
    let status = form.status.as_deref().unwrap_or("active");
    let ssh_port = form
        .ssh_port
        .as_deref()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(22);
    let memory_gb = form.memory_gb.as_deref().and_then(|v| v.parse::<f64>().ok());
    let disk_gb = form.disk_gb.as_deref().and_then(|v| v.parse::<f64>().ok());

    match resources::update_resource(
        &db,
        id,
        name,
        resource_type,
        form.os.as_deref().unwrap_or(""),
        form.os_version.as_deref().unwrap_or(""),
        form.kernel.as_deref().unwrap_or(""),
        form.arch.as_deref().unwrap_or(""),
        form.public_ip.as_deref().unwrap_or(""),
        form.private_ip.as_deref().unwrap_or(""),
        ssh_port,
        form.cpu.as_deref().unwrap_or(""),
        memory_gb,
        disk_gb,
        status,
        form.provider.as_deref().unwrap_or(""),
        form.region.as_deref().unwrap_or(""),
        form.role.as_deref().unwrap_or(""),
        form.notes.as_deref().unwrap_or(""),
    ) {
        Ok(true) => Redirect::to(&format!("/resources/{}?notice=updated", id)).into_response(),
        _ => Redirect::to(&format!("/resources/{}/edit?error=update_failed", id)).into_response(),
    }
}

async fn resource_delete(
    jar: CookieJar,
    Path(id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    if !user_is_admin(&user) {
        return Redirect::to("/resources?error=permission").into_response();
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
        return Redirect::to("/resources?error=csrf").into_response();
    }
    let _ = resources::delete_resource(&db, id);
    Redirect::to("/resources?notice=deleted").into_response()
}

async fn admin_update_settings(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<SettingsForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/admin/settings?error=csrf").into_response();
    }
    let protocol = match ai::AiProtocol::parse(form.ai_protocol.as_deref().unwrap_or("openai")) {
        Ok(protocol) => protocol,
        Err(_) => return Redirect::to("/admin/settings?error=invalid_protocol").into_response(),
    };
    let timeout_value = form
        .ai_timeout_seconds
        .unwrap_or_else(|| ai::DEFAULT_AI_TIMEOUT_SECONDS.to_string());
    let timeout_seconds = match ai::parse_timeout_seconds(&timeout_value) {
        Ok(seconds) => seconds,
        Err(_) => return Redirect::to("/admin/settings?error=invalid_timeout").into_response(),
    };
    if form
        .ai_classification_prompt
        .as_deref()
        .map(|value| value.chars().count() > 4000)
        .unwrap_or(false)
    {
        return Redirect::to("/admin/settings?error=invalid_prompt").into_response();
    }
    if let Some(url) = form.ai_api_url.as_deref() {
        if !url.trim().is_empty() && ai::validate_api_url(url).is_err() {
            return Redirect::to("/admin/settings?error=invalid_url").into_response();
        }
    }
    let site_title = form.site_title.trim();
    let site_title = if site_title.is_empty() {
        "企业知识库"
    } else {
        site_title
    };
    let _ = set_setting(&db, "site_title", site_title);
    let _ = set_setting(&db, "ai_protocol", protocol.as_str());
    if let Some(url) = form.ai_api_url {
        let _ = set_setting(&db, "ai_api_url", url.trim());
    }
    if form.clear_ai_api_key.as_deref() == Some("1") {
        let _ = db.execute("DELETE FROM settings WHERE key = 'ai_api_key'", []);
    } else if let Some(key) = form.ai_api_key {
        if !key.trim().is_empty() {
            let _ = set_setting(&db, "ai_api_key", key.trim());
        }
    }
    if let Some(model) = form.ai_model {
        let _ = set_setting(&db, "ai_model", model.trim());
    }
    let prompt = form
        .ai_classification_prompt
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ai::DEFAULT_CLASSIFICATION_PROMPT.to_string());
    let _ = set_setting(&db, "ai_classification_prompt", &prompt);
    let _ = set_setting(&db, "ai_timeout_seconds", &timeout_seconds.to_string());
    Redirect::to("/admin/settings").into_response()
}

// --- MCP Token Management ---

async fn admin_mcp_page(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }

    let user = current_user.unwrap();
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let mcp_token: Option<String> = db
        .query_row(
            "SELECT mcp_token FROM users WHERE id = ?",
            [user.id],
            |row| row.get(0),
        )
        .ok()
        .flatten();

    Html(
        AdminMcpTemplate {
            current_user: Some(user),
            mcp_token,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

// User-facing MCP page (same as admin, but accessible to all users)
async fn user_mcp_page(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }

    let user = current_user.unwrap();
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let mcp_token: Option<String> = db
        .query_row(
            "SELECT mcp_token FROM users WHERE id = ?",
            [user.id],
            |row| row.get(0),
        )
        .ok()
        .flatten();

    Html(
        ProfileMcpTemplate {
            current_user: Some(user),
            mcp_token,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

// User-facing MCP generate (same as admin)
async fn user_mcp_generate(jar: CookieJar, State(state): State<AppState>) -> Response {
    admin_mcp_generate(jar, State(state)).await
}

// User-facing MCP regenerate (same as admin)
async fn user_mcp_regenerate(jar: CookieJar, State(state): State<AppState>) -> Response {
    admin_mcp_regenerate(jar, State(state)).await
}

async fn admin_mcp_generate(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }

    let user = current_user.unwrap();
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let token = Uuid::new_v4().to_string();
    let _ = db.execute(
        "UPDATE users SET mcp_token = ? WHERE id = ?",
        (&token, user.id),
    );

    Redirect::to("/admin/mcp").into_response()
}

async fn admin_mcp_regenerate(jar: CookieJar, State(state): State<AppState>) -> Response {
    // Same as generate - creates a new token
    admin_mcp_generate(jar, State(state)).await
}

// --- MCP HTTP Endpoint (Bearer Token Auth) ---

fn get_user_by_mcp_token(db: &Connection, token: &str) -> Option<User> {
    db.query_row(
        "SELECT id, username, display_name, role, feishu_open_id, avatar_url, en_name, github_login FROM users WHERE mcp_token = ?",
        [token],
        |row| {
            Ok(User {
                id: row.get(0)?,
                username: row.get(1)?,
                display_name: row.get(2)?,
                role: row.get::<_, Option<String>>(3)?.unwrap_or_else(|| "user".to_string()),
                feishu_open_id: row.get(4)?,
                avatar_url: row.get(5)?,
                en_name: row.get(6)?,
                github_login: row.get(7)?,
            })
        },
    ).ok()
}

fn mcp_article_to_json(
    db: &Connection,
    id: i64,
    title: &str,
    content: &str,
    author: &str,
    created_at: &str,
    updated_at: &str,
) -> serde_json::Value {
    let (categories, tags) = get_article_categories(db, id);
    let images = extract_images_from_content(content);
    serde_json::json!({
        "id": id,
        "title": title,
        "content": content,
        "author": author,
        "created_at": created_at,
        "updated_at": updated_at,
        "categories": categories,
        "tags": tags,
        "images": images,
    })
}

fn handle_mcp_tool(
    db: &Connection,
    user: &User,
    name: &str,
    arguments: Option<serde_json::Value>,
) -> serde_json::Value {
    let args = arguments.unwrap_or(serde_json::json!({}));
    let is_admin = user.role == "admin";

    match name {
        "list_articles" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20);
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);

            let mut stmt = db.prepare(
                "SELECT id, title, content, author, created_at, updated_at FROM articles ORDER BY updated_at DESC LIMIT ? OFFSET ?"
            ).unwrap();

            let articles: Vec<serde_json::Value> = stmt
                .query_map(rusqlite::params![limit as i64, offset as i64], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })
                .unwrap()
                .filter_map(|r| r.ok())
                .map(|(id, title, content, author, created_at, updated_at)| {
                    mcp_article_to_json(db, id, &title, &content, &author, &created_at, &updated_at)
                })
                .collect();

            serde_json::json!({ "articles": articles, "count": articles.len() })
        }

        "get_article" => {
            let id = match args.get("id").and_then(|v| v.as_u64()) {
                Some(id) => id as i64,
                None => return serde_json::json!({ "error": "Missing required parameter: id" }),
            };

            match db.query_row(
                "SELECT id, title, content, author, created_at, updated_at FROM articles WHERE id = ?",
                [id],
                |row| Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                )),
            ) {
                Ok((id, title, content, author, created_at, updated_at)) => {
                    mcp_article_to_json(db, id, &title, &content, &author, &created_at, &updated_at)
                }
                Err(_) => serde_json::json!({ "error": format!("Article {} not found", id) }),
            }
        }

        "create_article" => {
            let title = match args.get("title").and_then(|v| v.as_str()) {
                Some(t) => t.to_string(),
                None => return serde_json::json!({ "error": "Missing required parameter: title" }),
            };
            let content = match args.get("content").and_then(|v| v.as_str()) {
                Some(c) => c.to_string(),
                None => {
                    return serde_json::json!({ "error": "Missing required parameter: content" })
                }
            };
            let author = user.display_name.clone();
            let categories_str = args
                .get("categories")
                .and_then(|v| v.as_str())
                .unwrap_or("");

            db.execute(
                "INSERT INTO articles (title, content, author) VALUES (?, ?, ?)",
                (&title, &content, &author),
            )
            .unwrap();

            let article_id = db.last_insert_rowid();

            if !categories_str.is_empty() {
                for cat_name in categories_str.split(',') {
                    let cat_name = cat_name.trim();
                    if cat_name.is_empty() {
                        continue;
                    }

                    let cat_id: i64 = match db.query_row(
                        "SELECT id FROM categories WHERE name = ?",
                        [cat_name],
                        |row| row.get(0),
                    ) {
                        Ok(id) => id,
                        Err(_) => {
                            db.execute("INSERT INTO categories (name) VALUES (?)", [cat_name])
                                .unwrap();
                            db.last_insert_rowid()
                        }
                    };
                    let _ = db.execute("INSERT OR IGNORE INTO article_categories (article_id, category_id) VALUES (?, ?)", (article_id, cat_id));
                }
            }

            match db.query_row(
                "SELECT id, title, content, author, created_at, updated_at FROM articles WHERE id = ?",
                [article_id],
                |row| Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                )),
            ) {
                Ok((id, title, content, author, created_at, updated_at)) => {
                    serde_json::json!({ "success": true, "article": mcp_article_to_json(db, id, &title, &content, &author, &created_at, &updated_at) })
                }
                Err(_) => serde_json::json!({ "success": true, "message": "Article created", "id": article_id }),
            }
        }

        "update_article" => {
            let id = match args.get("id").and_then(|v| v.as_u64()) {
                Some(id) => id as i64,
                None => return serde_json::json!({ "error": "Missing required parameter: id" }),
            };

            // Check permission: admin can edit any, user can only edit their own
            let existing: Result<(String, String, String), _> = db.query_row(
                "SELECT title, content, author FROM articles WHERE id = ?",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            );

            match existing {
                Ok((old_title, old_content, old_author)) => {
                    if !is_admin && old_author != user.display_name {
                        return serde_json::json!({ "error": "Permission denied: you can only edit your own articles" });
                    }

                    let title = args
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or(old_title);
                    let content = args
                        .get("content")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or(old_content);
                    let author = args
                        .get("author")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or(old_author);
                    let categories_str = args.get("categories").and_then(|v| v.as_str());

                    db.execute(
                        "UPDATE articles SET title = ?, content = ?, author = ? WHERE id = ?",
                        (&title, &content, &author, id),
                    )
                    .unwrap();

                    if let Some(cats) = categories_str {
                        let _ =
                            db.execute("DELETE FROM article_categories WHERE article_id = ?", [id]);
                        for cat_name in cats.split(',') {
                            let cat_name = cat_name.trim();
                            if cat_name.is_empty() {
                                continue;
                            }
                            let cat_id: i64 = match db.query_row(
                                "SELECT id FROM categories WHERE name = ?",
                                [cat_name],
                                |row| row.get(0),
                            ) {
                                Ok(id) => id,
                                Err(_) => {
                                    db.execute(
                                        "INSERT INTO categories (name) VALUES (?)",
                                        [cat_name],
                                    )
                                    .unwrap();
                                    db.last_insert_rowid()
                                }
                            };
                            let _ = db.execute("INSERT OR IGNORE INTO article_categories (article_id, category_id) VALUES (?, ?)", (id, cat_id));
                        }
                    }

                    match db.query_row(
                        "SELECT id, title, content, author, created_at, updated_at FROM articles WHERE id = ?",
                        [id],
                        |row| Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
                        )),
                    ) {
                        Ok((id, title, content, author, created_at, updated_at)) => {
                            serde_json::json!({ "success": true, "article": mcp_article_to_json(db, id, &title, &content, &author, &created_at, &updated_at) })
                        }
                        Err(_) => serde_json::json!({ "success": true, "message": "Article updated" }),
                    }
                }
                Err(_) => serde_json::json!({ "error": format!("Article {} not found", id) }),
            }
        }

        "delete_article" => {
            let id = match args.get("id").and_then(|v| v.as_u64()) {
                Some(id) => id as i64,
                None => return serde_json::json!({ "error": "Missing required parameter: id" }),
            };

            // Check permission
            let article_author: Result<String, _> =
                db.query_row("SELECT author FROM articles WHERE id = ?", [id], |row| {
                    row.get(0)
                });

            match article_author {
                Ok(author) => {
                    if !is_admin && author != user.display_name {
                        return serde_json::json!({ "error": "Permission denied: you can only delete your own articles" });
                    }

                    let _ = db.execute("DELETE FROM article_categories WHERE article_id = ?", [id]);
                    let _ = db.execute("DELETE FROM article_tags WHERE article_id = ?", [id]);
                    let changes = db
                        .execute("DELETE FROM articles WHERE id = ?", [id])
                        .unwrap();
                    if changes > 0 {
                        serde_json::json!({ "success": true, "message": format!("Article {} deleted", id) })
                    } else {
                        serde_json::json!({ "error": format!("Article {} not found", id) })
                    }
                }
                Err(_) => serde_json::json!({ "error": format!("Article {} not found", id) }),
            }
        }

        "search_articles" => {
            let query = match args.get("query").and_then(|v| v.as_str()) {
                Some(q) => q,
                None => return serde_json::json!({ "error": "Missing required parameter: query" }),
            };
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20);

            let pattern = format!("%{}%", query);
            let mut stmt = db.prepare(
                "SELECT id, title, content, author, created_at, updated_at FROM articles WHERE title LIKE ? OR content LIKE ? ORDER BY updated_at DESC LIMIT ?"
            ).unwrap();

            let articles: Vec<serde_json::Value> = stmt
                .query_map(rusqlite::params![&pattern, &pattern, limit as i64], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })
                .unwrap()
                .filter_map(|r| r.ok())
                .map(|(id, title, content, author, created_at, updated_at)| {
                    mcp_article_to_json(db, id, &title, &content, &author, &created_at, &updated_at)
                })
                .collect();

            serde_json::json!({ "articles": articles, "count": articles.len() })
        }

        "list_categories" => {
            let mut stmt = db.prepare(
                "SELECT c.name, COUNT(ac.article_id) as article_count FROM categories c LEFT JOIN article_categories ac ON c.id = ac.category_id GROUP BY c.id, c.name ORDER BY c.name"
            ).unwrap();

            let categories: Vec<serde_json::Value> = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .unwrap()
                .filter_map(|r| r.ok())
                .map(|(name, count)| serde_json::json!({ "name": name, "article_count": count }))
                .collect();

            serde_json::json!({ "categories": categories })
        }

        "upload_image" => {
            use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};

            let filename = match args.get("filename").and_then(|v| v.as_str()) {
                Some(f) => f,
                None => {
                    return serde_json::json!({ "error": "Missing required parameter: filename" })
                }
            };
            let data_b64 = match args.get("data").and_then(|v| v.as_str()) {
                Some(d) => d,
                None => return serde_json::json!({ "error": "Missing required parameter: data" }),
            };
            let content_type = args
                .get("content_type")
                .and_then(|v| v.as_str())
                .unwrap_or("image/png");

            // Decode base64
            let image_data = match BASE64.decode(data_b64) {
                Ok(d) => d,
                Err(e) => {
                    return serde_json::json!({ "error": format!("Invalid base64 data: {}", e) })
                }
            };

            // Determine media type
            let media_type = if content_type.starts_with("image/") {
                "image"
            } else if content_type.starts_with("video/") {
                "video"
            } else if content_type.starts_with("audio/") {
                "audio"
            } else {
                "file"
            };

            let now = chrono::Utc::now();
            let year = now.format("%Y").to_string();
            let month = now.format("%m").to_string();

            // Create directory
            let dir_path = format!("static/media/{}/{}", year, month);
            if std::fs::create_dir_all(&dir_path).is_err() {
                return serde_json::json!({ "error": "Failed to create media directory" });
            }

            // Process image: convert to WebP and generate thumbnail
            let mut final_name = filename.to_string();
            let mut final_data = image_data.clone();
            let mut thumbnail_name: Option<String> = None;
            let mut thumbnail_data: Option<Vec<u8>> = None;

            if media_type == "image" {
                // Convert to WebP
                let webp_name = std::path::Path::new(filename)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("image")
                    .to_string()
                    + ".webp";

                if let Ok(img) = image::load_from_memory(&image_data) {
                    // Save main image as WebP
                    let mut buffer = std::io::Cursor::new(Vec::new());
                    if img.write_to(&mut buffer, image::ImageFormat::WebP).is_ok() {
                        final_name = webp_name.clone();
                        final_data = buffer.into_inner();
                    }

                    // Generate thumbnail (max 300x300)
                    let thumb = img.thumbnail(300, 300);
                    let mut thumb_buffer = std::io::Cursor::new(Vec::new());
                    let thumb_name = format!("thumb_{}", webp_name);
                    let has_thumbnail = thumb
                        .write_to(&mut thumb_buffer, image::ImageFormat::WebP)
                        .is_ok();
                    if has_thumbnail {
                        thumbnail_name = Some(thumb_name);
                        thumbnail_data = Some(thumb_buffer.into_inner());
                    }
                }
            }

            let file_path = format!("{}/{}", year, month);
            let full_path = format!("{}/{}", dir_path, final_name);

            // Save main file
            if std::fs::write(&full_path, &final_data).is_err() {
                return serde_json::json!({ "error": "Failed to save image" });
            }

            // Check if we have thumbnail before moving
            let has_thumbnail = thumbnail_name.is_some() && thumbnail_data.is_some();

            // Save thumbnail if generated
            if let (Some(thumb_name), Some(thumb_data)) = (thumbnail_name, thumbnail_data) {
                let thumb_path = format!("{}/{}", dir_path, thumb_name);
                let _ = std::fs::write(&thumb_path, &thumb_data);
            }

            // Insert into database
            let _ = db.execute(
                "INSERT INTO media (path, name, size, media_type, uploaded_at) VALUES (?, ?, ?, ?, ?)",
                (&file_path, &final_name, final_data.len() as i64, media_type, now.to_rfc3339()),
            );

            let image_url = format!("/media/{}/{}", file_path, final_name);
            let markdown = format!("![{}]({})", final_name, image_url);

            serde_json::json!({
                "success": true,
                "url": image_url,
                "markdown": markdown,
                "filename": final_name,
                "size": final_data.len(),
                "has_thumbnail": has_thumbnail
            })
        }

        _ => serde_json::json!({ "error": format!("Unknown tool: {}", name) }),
    }
}

async fn mcp_http_handler(
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    body: String,
) -> Response {
    // Extract Bearer token from Authorization header
    let auth_header = headers.get("authorization").and_then(|v| v.to_str().ok());
    let token = match auth_header {
        Some(h) if h.starts_with("Bearer ") => &h[7..],
        _ => {
            return (
                axum::http::StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "error": { "code": -32000, "message": "Missing or invalid Authorization header. Use: Bearer <token>" }
                })),
            ).into_response();
        }
    };

    // Authenticate user by token
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let user = match get_user_by_mcp_token(&db, token) {
        Some(u) => u,
        None => {
            return (
                axum::http::StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({
                    "jsonrpc": "2.0",
                    "error": { "code": -32000, "message": "Invalid MCP token" }
                })),
            )
                .into_response();
        }
    };
    drop(db);

    // Parse JSON-RPC request
    let request: serde_json::Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            return Json(serde_json::json!({
                "jsonrpc": "2.0",
                "error": { "code": -32700, "message": format!("Parse error: {}", e) }
            }))
            .into_response();
        }
    };

    let id = request.get("id").cloned();
    let method = request.get("method").and_then(|v| v.as_str()).unwrap_or("");

    let result = match method {
        "initialize" => serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "kb-mcp", "version": "0.1.0" }
        }),
        "initialized" => serde_json::json!({}),
        "tools/list" => serde_json::json!({
            "tools": [
                { "name": "list_articles", "description": "List all articles (supports pagination)", "inputSchema": { "type": "object", "properties": { "limit": { "type": "number", "description": "Max articles to return (default: 20)" }, "offset": { "type": "number", "description": "Pagination offset (default: 0)" } } } },
                { "name": "get_article", "description": "Get a single article by ID", "inputSchema": { "type": "object", "properties": { "id": { "type": "number", "description": "Article ID" } }, "required": ["id"] } },
                { "name": "create_article", "description": "Create a new article. Author will be set to your display name.", "inputSchema": { "type": "object", "properties": { "title": { "type": "string", "description": "Article title" }, "content": { "type": "string", "description": "Article content in Markdown" }, "categories": { "type": "string", "description": "Comma-separated categories" } }, "required": ["title", "content"] } },
                { "name": "update_article", "description": "Update an existing article (only your own articles, or any if admin)", "inputSchema": { "type": "object", "properties": { "id": { "type": "number", "description": "Article ID" }, "title": { "type": "string" }, "content": { "type": "string" }, "categories": { "type": "string" } }, "required": ["id"] } },
                { "name": "delete_article", "description": "Delete an article (only your own, or any if admin)", "inputSchema": { "type": "object", "properties": { "id": { "type": "number" } }, "required": ["id"] } },
                { "name": "search_articles", "description": "Search articles by title or content", "inputSchema": { "type": "object", "properties": { "query": { "type": "string" }, "limit": { "type": "number" } }, "required": ["query"] } },
                { "name": "list_categories", "description": "List all categories with article counts", "inputSchema": { "type": "object", "properties": {} } },
                { "name": "upload_image", "description": "Upload an image to the media library. Returns the image URL for use in articles.", "inputSchema": { "type": "object", "properties": { "filename": { "type": "string", "description": "Original filename" }, "data": { "type": "string", "description": "Base64 encoded image data" }, "content_type": { "type": "string", "description": "MIME type (e.g., image/png, image/jpeg)" } }, "required": ["filename", "data"] } }
            ]
        }),
        "tools/call" => {
            let params = request
                .get("params")
                .cloned()
                .unwrap_or(serde_json::json!({}));
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let arguments = params.get("arguments").cloned();
            let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
            let result = handle_mcp_tool(&db, &user, name, arguments);
            serde_json::json!({ "content": [{ "type": "text", "text": result.to_string() }] })
        }
        _ => {
            return Json(serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {}", method) }
            }))
            .into_response();
        }
    };

    Json(serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    }))
    .into_response()
}

async fn admin_create_role(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<RoleForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let permissions_str = form.permissions.join(",");
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let _ = db.execute(
        "INSERT INTO roles (name, description, permissions) VALUES (?, ?, ?)",
        (&form.name, &form.description, &permissions_str),
    );
    Redirect::to("/admin/roles").into_response()
}

async fn admin_delete_role(
    jar: CookieJar,
    Path(role_id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    // Don't delete default roles
    let role_name: String = db
        .query_row("SELECT name FROM roles WHERE id = ?", [role_id], |row| {
            row.get(0)
        })
        .unwrap_or_default();
    if role_name != "admin" && role_name != "editor" && role_name != "viewer" {
        let _ = db.execute("DELETE FROM roles WHERE id = ?", [role_id]);
    }
    Redirect::to("/admin/roles").into_response()
}

async fn admin_assign_role(
    jar: CookieJar,
    Path((user_id, role_id)): Path<(i64, i64)>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let role_name: String = db
        .query_row("SELECT name FROM roles WHERE id = ?", [role_id], |row| {
            row.get(0)
        })
        .unwrap_or_default();
    let _ = db.execute(
        "UPDATE users SET role_id = ?, role = ? WHERE id = ?",
        (&role_id, role_name.as_str(), &user_id),
    );
    Redirect::to("/admin/users").into_response()
}

async fn admin_delete_category(
    jar: CookieJar,
    Path(category_name): Path<String>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let _ = db.execute("DELETE FROM article_categories WHERE category_id IN (SELECT id FROM categories WHERE name = ?)", [&category_name]);
    let _ = db.execute("DELETE FROM categories WHERE name = ?", [&category_name]);
    Redirect::to("/admin/categories").into_response()
}

// Project directory for the task module: any signed-in member sees their own
// projects, administrators see all of them.
#[derive(Template)]
#[template(path = "tasks/projects.html")]
struct ProjectsTemplate {
    current_user: Option<User>,
    projects: Vec<tasks::ProjectDirectoryRow>,
    csrf_token: String,
    is_admin: bool,
    showing_archived: bool,
    notice: Option<String>,
    error: Option<String>,
}

async fn projects_page(
    jar: CookieJar,
    Query(query): Query<ProjectListQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user.clone() else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let is_admin = user_is_admin(&user);
    let showing_archived = query.archived.as_deref() == Some("1");
    let projects =
        tasks::project_directory(&db, user.id, is_admin, showing_archived).unwrap_or_default();

    Html(
        ProjectsTemplate {
            current_user,
            projects,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            is_admin,
            showing_archived,
            notice: decoded_notice(query.notice.as_deref()),
            error: project_error_message(query.error.as_deref()),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn create_project(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<ProjectForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/projects?error=csrf").into_response();
    }

    let project_name = form.name.trim();
    if project_name.is_empty() {
        return Redirect::to("/projects?error=name_required").into_response();
    }

    if db
        .execute(
            "INSERT INTO projects (name, description) VALUES (?, ?)",
            (project_name, &form.description),
        )
        .is_err()
    {
        return Redirect::to("/projects?error=create_failed").into_response();
    }

    let project_id = db.last_insert_rowid();
    if tasks::ensure_project_owner(&db, project_id, current_user.as_ref().unwrap().id).is_err() {
        let _ = db.execute("DELETE FROM projects WHERE id = ?", [project_id]);
        return Redirect::to("/projects?error=owner_failed").into_response();
    }
    let _ = tasks::add_feishu_members(&db, Some(project_id));

    Redirect::to("/projects").into_response()
}

async fn delete_project(
    jar: CookieJar,
    Path(project_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<ProjectDeleteForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return Redirect::to("/projects?error=csrf").into_response();
    }
    if tasks::count_tasks_for_project(&db, project_id).unwrap_or(1) > 0 {
        return Redirect::to("/projects?error=tasks_exist").into_response();
    }

    let _ = db.execute(
        "DELETE FROM article_projects WHERE project_id = ?",
        [project_id],
    );
    let _ = db.execute("DELETE FROM projects WHERE id = ?", [project_id]);
    Redirect::to("/projects").into_response()
}

#[derive(Debug, Deserialize)]
struct TaskListQuery {
    project_id: Option<String>,
    assignee_id: Option<String>,
    status: Option<String>,
    priority: Option<String>,
    q: Option<String>,
    overdue: Option<String>,
    unfinished: Option<String>,
    unassigned: Option<String>,
    source: Option<String>,
    label: Option<String>,
    mine: Option<String>,
    filter_applied: Option<String>,
    view: Option<String>,
    month: Option<String>,
    error: Option<String>,
    notice: Option<String>,
}

fn unfinished_filter_enabled(unfinished: Option<&str>, filter_applied: Option<&str>) -> bool {
    if filter_applied == Some("1") {
        unfinished == Some("1")
    } else {
        unfinished != Some("0")
    }
}

#[derive(Debug, Deserialize)]
struct TaskCreateForm {
    csrf_token: String,
    project_id: i64,
    title: String,
    description: Option<String>,
    status: Option<String>,
    priority: String,
    assignee_id: Option<String>,
    start_date: Option<String>,
    due_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TaskUpdateForm {
    csrf_token: String,
    project_id: i64,
    title: String,
    description: Option<String>,
    status: String,
    priority: String,
    assignee_id: Option<String>,
    start_date: Option<String>,
    due_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TaskStatusForm {
    csrf_token: String,
    status: String,
}

#[derive(Debug, Deserialize)]
struct TaskQuickUpdateForm {
    csrf_token: String,
    status: String,
    priority: String,
    assignee_id: Option<String>,
    due_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TaskClassificationApplyForm {
    csrf_token: String,
    status: String,
    priority: String,
    expected_fingerprint: String,
}

#[derive(Debug, Deserialize)]
struct TaskCommentForm {
    csrf_token: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct ProjectMemberForm {
    csrf_token: String,
    user_id: i64,
    role: String,
}

#[derive(Debug, Deserialize)]
struct ProjectMemberRemoveForm {
    csrf_token: String,
}

#[derive(Debug, Deserialize)]
struct ProjectMemberResponsibleForm {
    csrf_token: String,
    responsible: String,
}

#[derive(Template)]
#[template(path = "tasks/tasks.html")]
struct TasksTemplate {
    current_user: Option<User>,
    tasks: Vec<tasks::TaskView>,
    summary: tasks::TaskSummary,
    projects: Vec<tasks::ProjectOption>,
    assignees: Vec<tasks::UserOption>,
    labels: Vec<labels::Label>,
    filters: tasks::TaskFilters,
    project_filter: String,
    assignee_filter: String,
    label_filter: String,
    error: Option<String>,
    csrf_token: String,
}

#[derive(Template)]
#[template(path = "tasks/task_board.html")]
struct TaskBoardTemplate {
    current_user: Option<User>,
    columns: Vec<tasks::StatusColumn>,
    projects: Vec<tasks::ProjectOption>,
    assignees: Vec<tasks::UserOption>,
    filters: tasks::TaskFilters,
    project_filter: String,
    assignee_filter: String,
    error: Option<String>,
    csrf_token: String,
}

#[derive(Template)]
#[template(path = "tasks/task_calendar.html")]
struct TaskCalendarTemplate {
    current_user: Option<User>,
    weeks: Vec<Vec<tasks::CalendarDay>>,
    projects: Vec<tasks::ProjectOption>,
    assignees: Vec<tasks::UserOption>,
    filters: tasks::TaskFilters,
    project_filter: String,
    assignee_filter: String,
    month: String,
    previous_month: String,
    next_month: String,
    error: Option<String>,
}

#[derive(Template)]
#[template(path = "tasks/project_detail.html")]
struct ProjectDetailTemplate {
    current_user: Option<User>,
    project: tasks::ProjectDetail,
    members: Vec<tasks::ProjectMember>,
    users: Vec<tasks::UserOption>,
    tasks: Vec<tasks::TaskView>,
    summary: tasks::ProjectSummary,
    workloads: Vec<tasks::MemberWorkload>,
    activities: Vec<tasks::ProjectActivity>,
    can_manage_members: bool,
    can_create_task: bool,
    responsible_count: usize,
    repos: Vec<github::WatchedRepo>,
    runs: Vec<github::SyncRun>,
    notice: Option<String>,
    error: Option<String>,
    csrf_token: String,
}

#[derive(Template)]
#[template(path = "tasks/task_detail.html")]
struct TaskDetailTemplate {
    current_user: Option<User>,
    task: tasks::TaskRecord,
    project_name: String,
    assignee_name: String,
    assignees: Vec<tasks::UserOption>,
    label_groups: Vec<labels::LabelGroup>,
    task_labels: Vec<labels::Label>,
    comments: Vec<tasks::TaskComment>,
    activities: Vec<tasks::TaskActivity>,
    can_change_status: bool,
    can_edit_fields: bool,
    can_comment: bool,
    can_delete_task: bool,
    ai_classification_configured: bool,
    ai_guidance: String,
    ai_outputs: Vec<investigation::OutputRow>,
    latest_investigation: Option<investigation::OutputRow>,
    guidance_edits: Vec<investigation::GuidanceEditRow>,
    issue_analysis: Option<issue_intelligence::TaskAnalysisView>,
    github_comments: Vec<github::SyncedComment>,
    github_comment_total: i64,
    github_comments_truncated: bool,
    github_comments_synced_at: Option<String>,
    notice: Option<String>,
    error: Option<String>,
    csrf_token: String,
}

fn user_is_admin(user: &User) -> bool {
    user.role == "admin"
}

fn optional_id_to_i64(value: Option<String>) -> Result<Option<i64>, String> {
    let Some(value) = value
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
    else {
        return Ok(None);
    };
    value
        .parse::<i64>()
        .map(Some)
        .map_err(|_| "负责人 ID 无效".to_string())
}

fn task_error_message(error: Option<&str>) -> Option<String> {
    match error {
        Some("permission") => Some("无权限执行该操作".to_string()),
        Some("csrf") => Some("会话校验失败，请重新提交".to_string()),
        Some("not_found") => Some("任务不存在或已被删除".to_string()),
        Some("invalid") => Some("任务信息不完整或格式不正确".to_string()),
        Some("last_owner") => Some("项目必须保留至少一名负责人".to_string()),
        Some("create_failed") => Some("创建任务失败，请检查标题、日期和负责人".to_string()),
        Some("update_failed") => Some("更新任务失败，请检查标题、日期和负责人".to_string()),
        Some("comment_failed") => Some("评论提交失败，请检查内容长度".to_string()),
        Some("member_failed") => Some("成员保存失败，请选择有效用户".to_string()),
        Some("classification_changed") => {
            Some("任务内容已在生成建议后发生变化，请重新生成".to_string())
        }
        Some("classification_failed") => Some("AI 分类应用失败，请重试".to_string()),
        Some("label_invalid") => Some("标签名称或分组无效（名称需 1-40 个字符）".to_string()),
        Some("label_taken") => Some("同名标签已存在".to_string()),
        Some("label_missing") => Some("标签不存在或已被删除".to_string()),
        Some("label_failed") => Some("标签保存失败，请重试".to_string()),
        Some("label_ai_unavailable") => {
            Some("AI 供应商未配置或不可用，无法执行 AI 打标".to_string())
        }
        Some("feedback_failed") => {
            Some("反馈未保存：建议可能已处理、任务已变化，或当前账号无权限".to_string())
        }
        Some("stale") => Some("任务已在建议生成后发生变化，请重新运行分析".to_string()),
        Some("github_invalid") => {
            Some("GitHub 账号格式不正确（仅字母、数字和单个连字符，最长 39 位）".to_string())
        }
        Some("github_taken") => Some("该 GitHub 账号已绑定到其他成员".to_string()),
        Some("github_missing") => Some("该成员尚未绑定 GitHub 账号".to_string()),
        Some("ai_disabled") => {
            Some("画像 AI 分析未启用，请在智能分诊页的「分诊参数」中开启".to_string())
        }
        Some("ai_failed") => Some("画像 AI 分析失败，详情见成员卡片上的分析状态".to_string()),
        _ => None,
    }
}

fn redirect_to_error(path: &str, code: &str) -> Response {
    Redirect::to(&format!("{}?error={}", path, code)).into_response()
}

fn redirect_task_error(return_to: &str, code: &str) -> Response {
    let separator = if return_to.contains('?') { '&' } else { '?' };
    Redirect::to(&format!("{}{}error={}", return_to, separator, code)).into_response()
}

fn task_return_path(headers: &HeaderMap) -> String {
    let Some(referer) = headers
        .get(axum::http::header::REFERER)
        .and_then(|value| value.to_str().ok())
    else {
        return "/tasks".to_string();
    };
    let path = match referer.find("://") {
        Some(index) => {
            let rest = &referer[index + 3..];
            match rest.find('/') {
                Some(path_index) => &rest[path_index..],
                None => "/",
            }
        }
        None => referer,
    };
    let path = path.split('#').next().unwrap_or(path);
    let allowed = path == "/tasks"
        || path.starts_with("/tasks?")
        || path.starts_with("/tasks/")
        || path == "/projects"
        || path.starts_with("/projects?")
        || path.starts_with("/projects/");
    if allowed {
        path.to_string()
    } else {
        "/tasks".to_string()
    }
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

fn project_error_message(error: Option<&str>) -> Option<String> {
    match error {
        Some("name_required") => Some("请填写项目名称".to_string()),
        Some("owner_failed") => Some("创建项目负责人失败，项目已回滚".to_string()),
        Some("tasks_exist") => Some("项目下还有任务，请先处理任务再删除".to_string()),
        other => task_error_message(other),
    }
}

async fn tasks_page(
    jar: CookieJar,
    Query(query): Query<TaskListQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user.clone() else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let is_admin = user_is_admin(&user);
    let project_id = optional_id_to_i64(query.project_id.clone()).unwrap_or_default();
    let mine = query.mine.as_deref() == Some("1");
    let assignee_id = if mine {
        Some(user.id)
    } else {
        optional_id_to_i64(query.assignee_id.clone()).unwrap_or_default()
    };
    let unfinished =
        unfinished_filter_enabled(query.unfinished.as_deref(), query.filter_applied.as_deref());
    let filters = tasks::TaskFilters {
        project_id,
        assignee_id,
        status: query.status.unwrap_or_default(),
        priority: query.priority.unwrap_or_default(),
        keyword: query.q.unwrap_or_default(),
        overdue: query.overdue.as_deref() == Some("1"),
        unfinished,
        unassigned: query.unassigned.as_deref() == Some("1"),
        source: query.source.unwrap_or_default(),
        mine,
        label_id: optional_id_to_i64(query.label.clone()).unwrap_or_default(),
    };

    let task_list = tasks::list_tasks(&db, &filters, user.id, is_admin).unwrap_or_default();
    let summary = if filters.source == "github" {
        let summary_tasks = tasks::list_tasks(
            &db,
            &tasks::TaskFilters {
                source: "github".to_string(),
                ..tasks::TaskFilters::default()
            },
            user.id,
            is_admin,
        )
        .unwrap_or_default();
        tasks::summarize_tasks(&summary_tasks)
    } else {
        tasks::summarize_tasks(&task_list)
    };
    let projects = tasks::list_project_options(&db, user.id, is_admin).unwrap_or_default();
    let assignees = tasks::list_user_options(&db).unwrap_or_default();
    let project_filter = query.project_id.unwrap_or_default();
    let assignee_filter = if mine {
        user.id.to_string()
    } else {
        query.assignee_id.unwrap_or_default()
    };
    let error = task_error_message(query.error.as_deref());
    let view = query.view.unwrap_or_else(|| "list".to_string());
    let requested_month = query
        .month
        .filter(|month| !month.trim().is_empty())
        .unwrap_or_else(tasks::current_month);

    if view == "board" {
        let columns = tasks::tasks_by_status(task_list);
        return Html(
            TaskBoardTemplate {
                current_user,
                columns,
                projects,
                assignees,
                filters,
                project_filter,
                assignee_filter,
                error,
                csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            }
            .render()
            .unwrap(),
        )
        .into_response();
    }

    if view == "calendar" {
        let (weeks, month) = match tasks::build_calendar(&task_list, &requested_month) {
            Ok(weeks) => (weeks, requested_month),
            Err(_) => {
                let month = tasks::current_month();
                (
                    tasks::build_calendar(&task_list, &month).unwrap_or_default(),
                    month,
                )
            }
        };
        let previous_month = tasks::shift_month(&month, -1).unwrap_or_else(|_| month.clone());
        let next_month = tasks::shift_month(&month, 1).unwrap_or_else(|_| month.clone());
        return Html(
            TaskCalendarTemplate {
                current_user,
                weeks,
                projects,
                assignees,
                filters,
                project_filter,
                assignee_filter,
                month,
                previous_month,
                next_month,
                error,
            }
            .render()
            .unwrap(),
        )
        .into_response();
    }

    Html(
        TasksTemplate {
            current_user,
            tasks: task_list,
            summary,
            projects,
            assignees,
            labels: labels::list_labels(&db).unwrap_or_default(),
            filters,
            project_filter,
            assignee_filter,
            label_filter: query.label.unwrap_or_default(),
            error,
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn project_detail_page(
    jar: CookieJar,
    Path(project_id): Path<i64>,
    Query(query): Query<TaskListQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user.clone() else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let is_admin = user_is_admin(&user);
    let access = match tasks::build_project_access(&db, user.id, project_id, is_admin) {
        Ok(access) => access,
        Err(_) => return Redirect::to("/projects").into_response(),
    };
    if !access.can(tasks::ProjectAction::View) {
        return Redirect::to("/projects").into_response();
    }

    let project = match tasks::get_project_detail(&db, project_id) {
        Ok(Some(project)) => project,
        _ => return Redirect::to("/projects").into_response(),
    };
    let members = tasks::list_project_members(&db, project_id).unwrap_or_default();
    let responsible_count = members.iter().filter(|member| member.responsible).count();
    let users = tasks::list_user_options(&db).unwrap_or_default();
    let task_list =
        tasks::list_project_tasks(&db, project_id, user.id, is_admin).unwrap_or_default();
    let summary = tasks::project_summary(&db, project_id).unwrap_or(tasks::ProjectSummary {
        total_tasks: 0,
        todo_count: 0,
        in_progress_count: 0,
        in_review_count: 0,
        done_count: 0,
        cancelled_count: 0,
        overdue_count: 0,
        completion_percent: 0,
    });
    let workloads = tasks::project_member_load(&db, project_id).unwrap_or_default();
    let activities = tasks::project_recent_activities(&db, project_id, 20).unwrap_or_default();
    let repos = github::list_repos(&db, Some(project_id)).unwrap_or_default();
    let runs = github::list_project_runs(&db, project_id, 5).unwrap_or_default();

    Html(
        ProjectDetailTemplate {
            current_user,
            project,
            members,
            users,
            tasks: task_list,
            summary,
            workloads,
            activities,
            can_manage_members: access.can(tasks::ProjectAction::ManageMembers),
            can_create_task: access.can(tasks::ProjectAction::CreateTask),
            responsible_count,
            repos,
            runs,
            notice: decoded_notice(query.notice.as_deref()),
            error: task_error_message(query.error.as_deref()),
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn task_create(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<TaskCreateForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&format!("/projects/{}", form.project_id), "csrf");
    }

    let is_admin = user_is_admin(&user);
    let access = match tasks::build_project_access(&db, user.id, form.project_id, is_admin) {
        Ok(access) => access,
        Err(_) => return Redirect::to("/projects").into_response(),
    };
    let assignee_id = optional_id_to_i64(form.assignee_id).unwrap_or(None);
    let input = tasks::TaskInput {
        project_id: form.project_id,
        title: form.title,
        description: form.description.unwrap_or_default(),
        status: form.status.unwrap_or_else(|| "todo".to_string()),
        priority: form.priority,
        assignee_id,
        start_date: form.start_date.unwrap_or_default(),
        due_date: form.due_date.unwrap_or_default(),
    };

    match tasks::create_task(&db, input, &access) {
        Ok(task) => Redirect::to(&format!("/tasks/{}", task.id)).into_response(),
        Err(_) => redirect_to_error(&format!("/projects/{}", form.project_id), "create_failed"),
    }
}

async fn task_detail_page(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    Query(query): Query<TaskListQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user.clone() else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        match tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)) {
            Ok(access) => access,
            Err(_) => return redirect_to_error("/tasks", "permission"),
        };
    if !access.can(tasks::ProjectAction::View) {
        return redirect_to_error("/tasks", "permission");
    }

    let project_name = tasks::project_option(&db, task.project_id)
        .ok()
        .flatten()
        .map(|project| project.name)
        .unwrap_or_else(|| "未知项目".to_string());
    let assignee_name = task
        .assignee_id
        .and_then(|assignee_id| {
            db.query_row(
                "SELECT display_name FROM users WHERE id = ?1",
                [assignee_id],
                |row| row.get::<_, String>(0),
            )
            .ok()
        })
        .unwrap_or_else(|| "未分配".to_string());

    let all_outputs = investigation::latest_outputs(&db, task_id, 10).unwrap_or_default();
    let latest_investigation = all_outputs
        .iter()
        .find(|o| o.kind == "investigation" && o.status == "ok")
        .cloned();
    let selected_label_ids = labels::task_label_ids(&db, task_id).unwrap_or_default();
    let task_labels = labels::list_labels(&db)
        .unwrap_or_default()
        .into_iter()
        .filter(|label| selected_label_ids.contains(&label.id))
        .collect();
    let (github_comment_total, github_comments_synced_at) = github::comment_sync_meta(&db, task_id);
    let github_comments = if task.github_url.is_some() {
        github::list_issue_comments(&db, task_id).unwrap_or_default()
    } else {
        Vec::new()
    };
    let github_comments_truncated = github_comment_total > github_comments.len() as i64;

    Html(
        TaskDetailTemplate {
            current_user,
            assignee_name,
            project_name,
            label_groups: labels::label_groups(&db, &selected_label_ids).unwrap_or_default(),
            task_labels,
            assignees: tasks::assignee_options_for_task(
                &db,
                task.project_id,
                task.github_url.as_deref(),
                task.assignee_id,
                tasks::list_user_options(&db).unwrap_or_default(),
            )
            .unwrap_or_default(),
            comments: tasks::list_comments(&db, task_id).unwrap_or_default(),
            activities: tasks::list_activities(&db, task_id).unwrap_or_default(),
            can_change_status: tasks::can_update_task_status(&access, task.assignee_id),
            can_edit_fields: access.can(tasks::ProjectAction::EditTask),
            can_comment: access.can(tasks::ProjectAction::Comment),
            can_delete_task: access.can(tasks::ProjectAction::DeleteTask),
            ai_classification_configured: ai::AiConfig::is_configured(&db),
            ai_guidance: investigation::get_guidance(&db, task_id).unwrap_or_default(),
            ai_outputs: all_outputs,
            latest_investigation,
            guidance_edits: investigation::latest_guidance_edits(&db, task_id, 10)
                .unwrap_or_default(),
            issue_analysis: issue_intelligence::latest_for_task(
                &db,
                task_id,
                user.id,
                user_is_admin(&user),
            )
            .unwrap_or(None),
            github_comments,
            github_comment_total,
            github_comments_truncated,
            github_comments_synced_at,
            notice: decoded_notice(query.notice.as_deref()),
            error: task_error_message(query.error.as_deref()),
            csrf_token: get_or_create_csrf_token(&db, &jar).unwrap_or_default(),
            task,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn task_update(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TaskUpdateForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&format!("/tasks/{}", task_id), "csrf");
    }

    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)).unwrap();
    let assignee_id = optional_id_to_i64(form.assignee_id).unwrap_or(None);
    let input = tasks::TaskInput {
        project_id: form.project_id,
        title: form.title,
        description: form.description.unwrap_or_default(),
        status: form.status,
        priority: form.priority,
        assignee_id,
        start_date: form.start_date.unwrap_or_default(),
        due_date: form.due_date.unwrap_or_default(),
    };

    match tasks::update_task_fields(&db, task_id, input, &access) {
        Ok(_) => Redirect::to(&format!("/tasks/{}", task_id)).into_response(),
        Err(_) => redirect_to_error(&format!("/tasks/{}", task_id), "update_failed"),
    }
}

async fn task_status(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TaskStatusForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&format!("/tasks/{}", task_id), "csrf");
    }

    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)).unwrap();

    match tasks::update_task_status(&db, task_id, &form.status, &access) {
        Ok(_) => Redirect::to(&format!("/tasks/{}", task_id)).into_response(),
        Err(_) => redirect_to_error(&format!("/tasks/{}", task_id), "update_failed"),
    }
}

async fn task_quick_update(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<TaskQuickUpdateForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let return_to = task_return_path(&headers);
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_task_error(&return_to, "csrf");
    }

    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)).unwrap();

    let status = form.status.trim().to_string();
    let priority = form.priority.trim().to_string();
    let assignee_id = optional_id_to_i64(form.assignee_id).unwrap_or(None);
    let due_date = form.due_date.unwrap_or_default().trim().to_string();

    let status_changed = task.status.as_str() != status;
    let priority_changed = task.priority.as_str() != priority;
    let assignee_changed = task.assignee_id != assignee_id;
    let due_date_changed = task.due_date.as_deref().unwrap_or("") != due_date;

    if !status_changed && !priority_changed && !assignee_changed && !due_date_changed {
        return Redirect::to(&return_to).into_response();
    }

    if status_changed && !priority_changed && !assignee_changed && !due_date_changed {
        if !tasks::can_update_task_status(&access, task.assignee_id) {
            return redirect_task_error(&return_to, "permission");
        }
        return match tasks::update_task_status(&db, task_id, &status, &access) {
            Ok(_) => Redirect::to(&return_to).into_response(),
            Err(_) => redirect_task_error(&return_to, "update_failed"),
        };
    }

    if !access.can(tasks::ProjectAction::EditTask) {
        return redirect_task_error(&return_to, "permission");
    }

    let input = tasks::TaskInput {
        project_id: task.project_id,
        title: task.title.clone(),
        description: task.description.clone(),
        status,
        priority,
        assignee_id,
        start_date: task.start_date.clone().unwrap_or_default(),
        due_date,
    };

    match tasks::update_task_fields(&db, task_id, input, &access) {
        Ok(_) => Redirect::to(&return_to).into_response(),
        Err(error) if error.contains("无权限") => redirect_task_error(&return_to, "permission"),
        Err(_) => redirect_task_error(&return_to, "update_failed"),
    }
}

async fn task_ai_classify(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return json_error(StatusCode::UNAUTHORIZED, "未登录");
    };

    let (task, config) = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
            return json_error(StatusCode::FORBIDDEN, "CSRF 校验失败，请重新打开任务页面");
        }
        let task = match tasks::get_task(&db, task_id) {
            Ok(Some(task)) => task,
            _ => return json_error(StatusCode::NOT_FOUND, "任务不存在或已被删除"),
        };
        let access = match tasks::build_project_access(
            &db,
            user.id,
            task.project_id,
            user_is_admin(&user),
        ) {
            Ok(access) => access,
            Err(_) => return json_error(StatusCode::FORBIDDEN, "无权限执行该操作"),
        };
        if !access.can(tasks::ProjectAction::EditTask) {
            return json_error(
                StatusCode::FORBIDDEN,
                "只有项目负责人或管理员可以使用 AI 分类",
            );
        }
        let config = match ai::AiConfig::load(&db) {
            Ok(config) => config,
            Err(error) => return json_error(StatusCode::SERVICE_UNAVAILABLE, &error),
        };
        (task, config)
    };

    match ai::classify_task(&task, config).await {
        Ok(classification) => Json(serde_json::json!({
            "status": classification.status.as_str(),
            "priority": classification.priority.as_str(),
            "reason": classification.reason,
            "expected_fingerprint": tasks::classification_fingerprint(&task),
        }))
        .into_response(),
        Err(error) => json_error(StatusCode::BAD_GATEWAY, &error),
    }
}

async fn task_assignee_suggestion(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return json_error(StatusCode::UNAUTHORIZED, "未登录");
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return json_error(StatusCode::NOT_FOUND, "任务不存在或已被删除"),
    };
    let access =
        match tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)) {
            Ok(access) => access,
            Err(_) => return json_error(StatusCode::FORBIDDEN, "无权限查看该任务"),
        };
    if !access.can(tasks::ProjectAction::View) {
        return json_error(StatusCode::FORBIDDEN, "无权限查看该任务");
    }

    let hours_per_task = get_setting(&db, "developer_hours_per_task")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(4);

    match developer_matching::suggest_for_task(&db, task_id, hours_per_task, 3) {
        Ok(candidates) => Json(serde_json::json!({
            "candidates": candidates,
        }))
        .into_response(),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &error),
    }
}

async fn task_ai_classification_apply(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TaskClassificationApplyForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let path = format!("/tasks/{}", task_id);
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&path, "csrf");
    }
    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        match tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)) {
            Ok(access) => access,
            Err(_) => return redirect_to_error(&path, "permission"),
        };
    if tasks::TaskStatus::parse(&form.status).is_err()
        || tasks::TaskPriority::parse(&form.priority).is_err()
    {
        return redirect_to_error(&path, "invalid");
    }

    match tasks::apply_task_classification(
        &db,
        task_id,
        &form.status,
        &form.priority,
        &form.expected_fingerprint,
        &access,
    ) {
        Ok(updated) => redirect_to_notice(
            &path,
            &format!(
                "已应用 AI 分类建议：{}，优先级{}",
                updated.status, updated.priority
            ),
        ),
        Err(error) if error == "任务内容已在生成建议后发生变化，请重新生成" => {
            redirect_to_error(&path, "classification_changed")
        }
        Err(error) if error == "无权限编辑任务" => redirect_to_error(&path, "permission"),
        Err(_) => redirect_to_error(&path, "classification_failed"),
    }
}

#[derive(Debug, Deserialize)]
struct TaskAiGuidanceForm {
    csrf_token: String,
    guidance: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TaskAiInvestigateForm {
    csrf_token: String,
    deep: Option<String>,
}

async fn task_ai_guidance(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TaskAiGuidanceForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let path = format!("/tasks/{}", task_id);
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&path, "csrf");
    }
    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        match tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)) {
            Ok(access) => access,
            Err(_) => return redirect_to_error(&path, "permission"),
        };
    if !access.can(tasks::ProjectAction::EditTask) {
        return redirect_to_error(&path, "permission");
    }
    match investigation::save_guidance(&db, task_id, Some(user.id), form.guidance.as_deref().unwrap_or("")) {
        Ok(_) => redirect_to_notice(&path, "引导说明已保存，AI 动作会重点参考这段内容"),
        Err(_) => redirect_to_error(&path, "invalid"),
    }
}

#[derive(Debug, Deserialize)]
struct TaskAnalysisUpdateForm {
    csrf_token: String,
    analysis_id: i64,
    action: String,
    suggested_priority: String,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct TaskAnalysisDeleteForm {
    csrf_token: String,
    analysis_id: i64,
}

async fn task_analysis_update(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TaskAnalysisUpdateForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let path = format!("/tasks/{}", task_id);
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&path, "csrf");
    }
    let analysis_task: i64 = db
        .query_row(
            "SELECT task_id FROM ai_issue_analyses WHERE id=?1",
            [form.analysis_id],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or(None)
        .unwrap_or(0);
    if analysis_task != task_id {
        return redirect_to_error(&path, "not_found");
    }
    match feedback::update_issue_analysis(
        &db,
        form.analysis_id,
        &form.action,
        &form.suggested_priority,
        &form.reason,
        user.id,
        user_is_admin(&user),
    ) {
        Ok(_) => redirect_to_notice(&path, "建议已修改"),
        Err(error) => redirect_to_error(&path, &error),
    }
}

async fn task_analysis_delete(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TaskAnalysisDeleteForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let path = format!("/tasks/{}", task_id);
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&path, "csrf");
    }
    let analysis_task: i64 = db
        .query_row(
            "SELECT task_id FROM ai_issue_analyses WHERE id=?1",
            [form.analysis_id],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or(None)
        .unwrap_or(0);
    if analysis_task != task_id {
        return redirect_to_error(&path, "not_found");
    }
    match feedback::delete_issue_analysis(&db, form.analysis_id, user.id, user_is_admin(&user)) {
        Ok(_) => redirect_to_notice(&path, "建议已删除"),
        Err(error) => redirect_to_error(&path, &error),
    }
}

async fn task_ai_reply(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return json_error(StatusCode::UNAUTHORIZED, "未登录");
    };
    let (task, config, credential, guidance, target) = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
            return json_error(StatusCode::FORBIDDEN, "CSRF 校验失败，请重新打开任务页面");
        }
        let task = match tasks::get_task(&db, task_id) {
            Ok(Some(task)) => task,
            _ => return json_error(StatusCode::NOT_FOUND, "任务不存在或已被删除"),
        };
        let access = match tasks::build_project_access(
            &db,
            user.id,
            task.project_id,
            user_is_admin(&user),
        ) {
            Ok(access) => access,
            Err(_) => return json_error(StatusCode::FORBIDDEN, "无权限执行该操作"),
        };
        if !access.can(tasks::ProjectAction::EditTask) {
            return json_error(StatusCode::FORBIDDEN, "只有项目负责人或管理员可以使用 AI 动作");
        }
        let config = match ai::AiConfig::load(&db) {
            Ok(config) => config,
            Err(error) => return json_error(StatusCode::SERVICE_UNAVAILABLE, &error),
        };
        let picked = match profile_analysis::pick_credential(&db) {
            Ok(picked) => picked,
            Err(error) => return json_error(StatusCode::SERVICE_UNAVAILABLE, &error),
        };
        let guidance = investigation::get_guidance(&db, task_id).unwrap_or_default();
        let target = investigation::task_github_target(&db, task_id).ok().flatten();
        (task, config, picked.credential, guidance, target)
    };
    let Some((full_name, issue_number, issue_url)) = target else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "该任务未关联 GitHub 仓库或 Issue，无法生成回复建议",
        );
    };
    if issue_number <= 0 {
        return json_error(StatusCode::BAD_REQUEST, "该任务缺少 GitHub Issue 编号");
    }

    match investigation::generate_reply(
        &config,
        &credential,
        &task.title,
        &full_name,
        issue_number,
        &issue_url,
        &task.description,
        &guidance,
    )
    .await
    {
        Ok((reply, requests)) => {
            let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
            let saved = investigation::create_output(&conn, task_id, Some(user.id), "reply", &guidance, 0)
                .and_then(|output_id| {
                    investigation::finish_output(&conn, output_id, &reply, 0, requests)
                        .map(|_| output_id)
                });
            match saved {
                Ok(_) => Json(serde_json::json!({ "reply": reply })).into_response(),
                Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &error),
            }
        }
        Err(error) => json_error(StatusCode::BAD_GATEWAY, &error),
    }
}

async fn task_ai_investigate(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TaskAiInvestigateForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return json_error(StatusCode::UNAUTHORIZED, "未登录");
    };
    let deep = matches!(form.deep.as_deref(), Some("1") | Some("true") | Some("deep"));
    let (task, config, credential, guidance, target, steps_total) = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, &form.csrf_token) {
            return json_error(StatusCode::FORBIDDEN, "CSRF 校验失败，请重新打开任务页面");
        }
        let task = match tasks::get_task(&db, task_id) {
            Ok(Some(task)) => task,
            _ => return json_error(StatusCode::NOT_FOUND, "任务不存在或已被删除"),
        };
        let access = match tasks::build_project_access(
            &db,
            user.id,
            task.project_id,
            user_is_admin(&user),
        ) {
            Ok(access) => access,
            Err(_) => return json_error(StatusCode::FORBIDDEN, "无权限执行该操作"),
        };
        if !access.can(tasks::ProjectAction::EditTask) {
            return json_error(StatusCode::FORBIDDEN, "只有项目负责人或管理员可以使用 AI 动作");
        }
        if investigation::running_for_task(&db, task_id).unwrap_or(true) {
            return json_error(StatusCode::CONFLICT, "该任务已有 AI 调研在运行，请等待完成");
        }
        let config = match ai::AiConfig::load(&db) {
            Ok(config) => config,
            Err(error) => return json_error(StatusCode::SERVICE_UNAVAILABLE, &error),
        };
        let picked = match profile_analysis::pick_credential(&db) {
            Ok(picked) => picked,
            Err(error) => return json_error(StatusCode::SERVICE_UNAVAILABLE, &error),
        };
        let guidance = investigation::get_guidance(&db, task_id).unwrap_or_default();
        let key = if deep {
            "ai_deep_investigation_steps"
        } else {
            "ai_investigation_steps"
        };
        let default_steps = if deep {
            investigation::DEFAULT_DEEP_INVESTIGATION_STEPS
        } else {
            investigation::DEFAULT_INVESTIGATION_STEPS
        };
        let steps_total = investigation::clamp_steps(
            get_setting(&db, key)
                .and_then(|value| value.trim().parse::<i64>().ok())
                .unwrap_or(default_steps),
        );
        let target = investigation::task_github_target(&db, task_id).ok().flatten();
        (task, config, picked.credential, guidance, target, steps_total)
    };
    let Some((full_name, issue_number, issue_url)) = target else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "该任务未关联 GitHub 仓库或 Issue，无法调研代码",
        );
    };
    if issue_number <= 0 {
        return json_error(StatusCode::BAD_REQUEST, "该任务缺少 GitHub Issue 编号");
    }

    let db = state.db.clone();
    let output_id = {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        match investigation::create_output(
            &conn,
            task_id,
            Some(user.id),
            "investigation",
            &guidance,
            steps_total,
        ) {
            Ok(output_id) => output_id,
            Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &error),
        }
    };
    tokio::spawn(investigation::run_investigation(
        db,
        output_id,
        config,
        credential,
        full_name,
        issue_number,
        issue_url,
        task.title.clone(),
        task.description.clone(),
        guidance,
        steps_total,
    ));
    Json(serde_json::json!({
        "started": true,
        "output_id": output_id,
        "steps_total": steps_total,
    }))
    .into_response()
}

async fn task_ai_status(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return json_error(StatusCode::UNAUTHORIZED, "未登录");
    };
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return json_error(StatusCode::NOT_FOUND, "任务不存在或已被删除"),
    };
    let access =
        match tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)) {
            Ok(access) => access,
            Err(_) => return json_error(StatusCode::FORBIDDEN, "无权限执行该操作"),
        };
    if !access.can(tasks::ProjectAction::EditTask) {
        return json_error(StatusCode::FORBIDDEN, "无权限查看 AI 动作结果");
    }
    let running = investigation::running_for_task(&db, task_id).unwrap_or(false);
    let outputs = investigation::latest_outputs(&db, task_id, 10).unwrap_or_default();
    Json(serde_json::json!({
        "running": running,
        "outputs": outputs
            .iter()
            .map(|output| {
                serde_json::json!({
                    "id": output.id,
                    "kind": output.kind,
                    "status": output.status,
                    "content": output.content,
                    "steps_total": output.steps_total,
                    "steps_used": output.steps_used,
                    "requests_used": output.requests_used,
                    "message": output.message,
                    "created_at": output.created_at,
                    "finished_at": output.finished_at,
                })
            })
            .collect::<Vec<_>>(),
    }))
    .into_response()
}

/// Imported issues accumulate, so an owner needs a way to remove one without
/// reaching into the database. The notice names what disappeared, because the row
/// takes its comments and activities with it.
async fn task_delete(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
        return redirect_to_error(&format!("/tasks/{}", task_id), "csrf");
    }
    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        match tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)) {
            Ok(access) => access,
            Err(_) => return Redirect::to("/projects").into_response(),
        };

    match tasks::delete_task(&db, task_id, &access) {
        Ok(removed) => {
            let origin = if removed.github_url.is_some() {
                "（来自 GitHub）"
            } else {
                ""
            };
            redirect_to_notice(
                &format!("/projects/{}", removed.project_id),
                &format!("已删除任务「{}」{}", removed.title, origin),
            )
        }
        Err(_) => redirect_to_error(&format!("/tasks/{}", task_id), "permission"),
    }
}

async fn task_comment(
    jar: CookieJar,
    Path(task_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<TaskCommentForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&format!("/tasks/{}", task_id), "csrf");
    }

    let task = match tasks::get_task(&db, task_id) {
        Ok(Some(task)) => task,
        _ => return redirect_to_error("/tasks", "not_found"),
    };
    let access =
        tasks::build_project_access(&db, user.id, task.project_id, user_is_admin(&user)).unwrap();

    match tasks::add_task_comment(&db, task_id, &form.content, &access) {
        Ok(_) => Redirect::to(&format!("/tasks/{}", task_id)).into_response(),
        Err(_) => redirect_to_error(&format!("/tasks/{}", task_id), "comment_failed"),
    }
}

async fn project_member_add(
    jar: CookieJar,
    Path(project_id): Path<i64>,
    State(state): State<AppState>,
    Form(form): Form<ProjectMemberForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&format!("/projects/{}", project_id), "csrf");
    }

    let access =
        tasks::build_project_access(&db, user.id, project_id, user_is_admin(&user)).unwrap();
    if !access.can(tasks::ProjectAction::ManageMembers) {
        return redirect_to_error(&format!("/projects/{}", project_id), "permission");
    }

    let role = match tasks::ProjectMemberRole::parse(&form.role) {
        Ok(role) => role,
        Err(_) => return redirect_to_error(&format!("/projects/{}", project_id), "member_failed"),
    };

    match tasks::add_project_member(&db, project_id, form.user_id, role) {
        Ok(_) => Redirect::to(&format!("/projects/{}", project_id)).into_response(),
        Err(_) => redirect_to_error(&format!("/projects/{}", project_id), "member_failed"),
    }
}

async fn project_member_remove(
    jar: CookieJar,
    Path((project_id, user_id)): Path<(i64, i64)>,
    State(state): State<AppState>,
    Form(form): Form<ProjectMemberRemoveForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&format!("/projects/{}", project_id), "csrf");
    }

    let access =
        tasks::build_project_access(&db, user.id, project_id, user_is_admin(&user)).unwrap();
    if !access.can(tasks::ProjectAction::ManageMembers) {
        return redirect_to_error(&format!("/projects/{}", project_id), "permission");
    }

    match tasks::remove_project_member(&db, project_id, user_id) {
        Ok(_) => Redirect::to(&format!("/projects/{}", project_id)).into_response(),
        Err(_) => redirect_to_error(&format!("/projects/{}", project_id), "last_owner"),
    }
}

async fn project_member_responsible(
    jar: CookieJar,
    Path((project_id, user_id)): Path<(i64, i64)>,
    State(state): State<AppState>,
    Form(form): Form<ProjectMemberResponsibleForm>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    let Some(user) = current_user else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, &jar, &form.csrf_token) {
        return redirect_to_error(&format!("/projects/{}", project_id), "csrf");
    }

    let access =
        tasks::build_project_access(&db, user.id, project_id, user_is_admin(&user)).unwrap();
    if !access.can(tasks::ProjectAction::ManageMembers) {
        return redirect_to_error(&format!("/projects/{}", project_id), "permission");
    }

    let responsible = form.responsible.trim() == "1";
    match tasks::set_project_member_responsible(&db, project_id, user_id, responsible) {
        Ok(_) => Redirect::to(&format!("/projects/{}", project_id)).into_response(),
        Err(_) => redirect_to_error(&format!("/projects/{}", project_id), "member_failed"),
    }
}

/// Archiving, not deleting: imported history and article links stay intact, the
/// project just leaves the default list until somebody restores it.
async fn set_project_archive(
    jar: &CookieJar,
    state: &AppState,
    project_id: i64,
    archive: bool,
    submitted: Option<&str>,
) -> Response {
    let Some(user) = get_current_user(jar, state) else {
        return Redirect::to("/login").into_response();
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, jar, submitted.unwrap_or("")) {
        return redirect_to_notice("/projects", "CSRF 校验失败，请重新打开项目列表");
    }
    let access = match tasks::build_project_access(&db, user.id, project_id, user_is_admin(&user)) {
        Ok(access) => access,
        Err(_) => return Redirect::to("/projects").into_response(),
    };
    if !access.can(tasks::ProjectAction::ManageMembers) {
        return redirect_to_error(&format!("/projects/{}", project_id), "permission");
    }
    let name = tasks::project_option(&db, project_id)
        .ok()
        .flatten()
        .map(|project| project.name)
        .unwrap_or_default();

    match tasks::set_project_archived(&db, project_id, archive) {
        Ok(_) if archive => redirect_to_notice(
            "/projects",
            &format!("已归档项目「{}」，点列表上方的「显示已归档」可找回", name),
        ),
        Ok(_) => redirect_to_notice("/projects", &format!("已恢复项目「{}」", name)),
        Err(error) => redirect_to_notice("/projects", &error),
    }
}

async fn project_archive(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    set_project_archive(&jar, &state, project_id, true, form.csrf_token.as_deref()).await
}

async fn project_unarchive(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    set_project_archive(&jar, &state, project_id, false, form.csrf_token.as_deref()).await
}

// --- GitHub connector administration ---

#[derive(Debug, Deserialize)]
struct CsrfForm {
    csrf_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubPageQuery {
    notice: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubConnectorForm {
    name: Option<String>,
    base_url: Option<String>,
    token: Option<String>,
    csrf_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubTokenForm {
    token: Option<String>,
    csrf_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubRepoForm {
    connector_id: Option<String>,
    project_id: Option<String>,
    full_name: Option<String>,
    labels: Option<String>,
    csrf_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubIntervalForm {
    interval_minutes: Option<String>,
    csrf_token: Option<String>,
}

#[derive(Template)]
#[template(path = "admin/github.html")]
struct AdminGitHubTemplate {
    current_user: Option<User>,
    csrf_token: Option<String>,
    notice: Option<String>,
    interval_minutes: i64,
    can_add_repo: bool,
    connectors: Vec<github::Connector>,
    repos: Vec<github::WatchedRepo>,
    projects: Vec<tasks::ProjectOption>,
    runs: Vec<github::SyncRun>,
}

fn admin_only(jar: &CookieJar, state: &AppState) -> Result<User, Response> {
    match get_current_user(jar, state) {
        None => Err(Redirect::to("/login").into_response()),
        Some(user) if user_is_admin(&user) => Ok(user),
        Some(_) => Err(Redirect::to("/").into_response()),
    }
}

/// GitHub answers carry the detail an administrator needs (bad scope, missing
/// repository), so the outcome travels back as a URL-encoded banner message.
fn redirect_to_notice(path: &str, notice: &str) -> Response {
    Redirect::to(&format!("{}?notice={}", path, urlencoding::encode(notice))).into_response()
}

fn redirect_with_notice(notice: &str) -> Response {
    redirect_to_notice("/admin/github", notice)
}

fn decoded_notice(value: Option<&str>) -> Option<String> {
    value
        .and_then(|raw| urlencoding::decode(raw).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn github_sync_interval(db: &Connection) -> i64 {
    get_setting(db, "github_sync_interval_minutes")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0)
        .clamp(0, 1440)
}

async fn admin_github_page(
    jar: CookieJar,
    State(state): State<AppState>,
    Query(query): Query<GitHubPageQuery>,
) -> Response {
    let user = match admin_only(&jar, &state) {
        Ok(user) => user,
        Err(response) => return response,
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let notice = decoded_notice(query.notice.as_deref());

    let connectors = github::list_connectors(&db).unwrap_or_default();
    let repos = github::list_repos(&db, None).unwrap_or_default();
    let projects = tasks::list_project_options(&db, user.id, true).unwrap_or_default();
    let runs = github::list_runs(&db, 20).unwrap_or_default();
    let can_add_repo = !connectors.is_empty() && !projects.is_empty();

    Html(
        AdminGitHubTemplate {
            current_user: Some(user.clone()),
            csrf_token: get_or_create_csrf_token(&db, &jar),
            notice,
            interval_minutes: github_sync_interval(&db),
            can_add_repo,
            connectors,
            repos,
            projects,
            runs,
        }
        .render()
        .unwrap(),
    )
    .into_response()
}

async fn probe_connector(state: &AppState, connector_id: i64) -> Result<String, String> {
    let credential = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        github::connector_credential(&db, connector_id)
            .ok()
            .flatten()
    };
    let Some(credential) = credential else {
        return Err("连接器不存在".to_string());
    };

    let client = reqwest::Client::new();
    let result = github::verify_credential(&client, &credential).await;
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    match &result {
        Ok(login) => {
            let _ = github::record_connector_check(&db, connector_id, Some(login), None);
        }
        Err(error) => {
            let _ = github::record_connector_check(&db, connector_id, None, Some(error));
        }
    }
    result
}

async fn admin_github_connector_add(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<GitHubConnectorForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let created = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        github::add_connector(
            &db,
            form.name.as_deref().unwrap_or(""),
            form.base_url.as_deref().unwrap_or(""),
            form.token.as_deref().unwrap_or(""),
        )
    };
    let connector_id = match created {
        Ok(connector_id) => connector_id,
        Err(error) => return redirect_with_notice(&error),
    };

    let message = match probe_connector(&state, connector_id).await {
        Ok(login) => format!("连接器已保存，GitHub 账号：{}", login),
        Err(error) => format!("连接器已保存，但连接失败：{}", error),
    };
    redirect_with_notice(&message)
}

async fn admin_github_connector_test(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(connector_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }
    match probe_connector(&state, connector_id).await {
        Ok(login) => redirect_with_notice(&format!("连接成功，GitHub 账号：{}", login)),
        Err(error) => redirect_with_notice(&format!("连接失败：{}", error)),
    }
}

async fn admin_github_connector_token(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(connector_id): Path<i64>,
    Form(form): Form<GitHubTokenForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let replaced = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        github::update_connector_token(&db, connector_id, form.token.as_deref().unwrap_or(""))
    };
    match replaced {
        Ok(false) => redirect_with_notice("没有填写新令牌，原令牌保持不变"),
        Ok(true) => match probe_connector(&state, connector_id).await {
            Ok(login) => redirect_with_notice(&format!("令牌已更新，GitHub 账号：{}", login)),
            Err(error) => redirect_with_notice(&format!("令牌已保存，但连接失败：{}", error)),
        },
        Err(error) => redirect_with_notice(&error),
    }
}

async fn admin_github_connector_toggle(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(connector_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let next_enabled = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = github::list_connectors(&db)
            .unwrap_or_default()
            .into_iter()
            .find(|connector| connector.id == connector_id)
            .map(|connector| !connector.enabled);
        if let Some(enabled) = enabled {
            let _ = github::set_connector_enabled(&db, connector_id, enabled);
        }
        enabled
    };
    match next_enabled {
        Some(true) => redirect_with_notice("连接器已启用，定时同步会重新覆盖它下面的仓库"),
        Some(false) => redirect_with_notice("连接器已停用，已导入的任务保留不变"),
        None => redirect_with_notice("连接器不存在"),
    }
}

async fn admin_github_connector_delete(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(connector_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    match github::delete_connector(&db, connector_id) {
        Ok(_) => redirect_with_notice("连接器及其观察列表已删除，已导入的任务保留在项目里"),
        Err(error) => redirect_with_notice(&error),
    }
}

async fn admin_github_repo_add(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<GitHubRepoForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }
    let connector_id = match optional_id_to_i64(form.connector_id) {
        Ok(Some(connector_id)) => connector_id,
        _ => return redirect_with_notice("请选择 GitHub 连接器"),
    };
    let project_id = match optional_id_to_i64(form.project_id) {
        Ok(Some(project_id)) => project_id,
        _ => return redirect_with_notice("请选择目标任务项目"),
    };
    let canonical = match github::parse_repo_full_name(form.full_name.as_deref().unwrap_or("")) {
        Ok(canonical) => canonical,
        Err(error) => return redirect_with_notice(&error),
    };

    let added = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let project_name = tasks::list_project_options(&db, project_id, true)
            .unwrap_or_default()
            .into_iter()
            .find(|project| project.id == project_id)
            .map(|project| project.name);
        github::add_repo(
            &db,
            connector_id,
            project_id,
            &canonical,
            form.labels.as_deref().unwrap_or(""),
        )
        .map(|_| project_name)
    };
    match added {
        Ok(project_name) => redirect_with_notice(&format!(
            "已加入观察：{}，下次同步会写入「{}」",
            canonical,
            project_name.unwrap_or_else(|| "目标任务项目".to_string())
        )),
        Err(error) => redirect_with_notice(&error),
    }
}

async fn admin_github_repo_toggle(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(repo_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let next_enabled = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = github::list_repos(&db, None)
            .unwrap_or_default()
            .into_iter()
            .find(|repo| repo.id == repo_id)
            .map(|repo| !repo.enabled);
        if let Some(enabled) = enabled {
            let _ = github::set_repo_enabled(&db, repo_id, enabled);
        }
        enabled
    };
    match next_enabled {
        Some(true) => redirect_with_notice("已恢复观察该仓库"),
        Some(false) => redirect_with_notice("已暂停观察该仓库，已导入的任务保留不变"),
        None => redirect_with_notice("观察仓库不存在"),
    }
}

async fn admin_github_repo_delete(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(repo_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    match github::delete_repo(&db, repo_id) {
        Ok(_) => redirect_with_notice("已停止观察，已导入的任务保留在项目里"),
        Err(error) => redirect_with_notice(&error),
    }
}

async fn admin_github_repo_sync(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(repo_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let summary = sync_repo(&state, repo_id, "manual").await;
    redirect_with_notice(&summary.message())
}

async fn admin_github_sync_all(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let plans = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        github::list_sync_plans(&db).unwrap_or_default()
    };
    if plans.is_empty() {
        return redirect_with_notice("没有可同步的仓库，请先添加连接器和观察仓库");
    }

    let total = run_sync_plans(&state, plans, "manual").await;
    redirect_with_notice(&total.message())
}

/// Project owners refresh the issues they imported without reaching the backend.
async fn project_github_sync(
    jar: CookieJar,
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Some(user) = get_current_user(&jar, &state) else {
        return Redirect::to("/login").into_response();
    };
    let project_path = format!("/projects/{}", project_id);

    let plans = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if !verify_csrf(&db, &jar, form.csrf_token.as_deref().unwrap_or("")) {
            return redirect_to_notice(&project_path, "CSRF 校验失败，请重新打开项目页面");
        }
        let Ok(access) =
            tasks::build_project_access(&db, user.id, project_id, user_is_admin(&user))
        else {
            return Redirect::to("/projects").into_response();
        };
        if !access.can(tasks::ProjectAction::CreateTask) {
            return redirect_to_error(&project_path, "permission");
        }
        github::project_sync_plans(&db, project_id).unwrap_or_default()
    };

    if plans.is_empty() {
        return redirect_to_notice(
            &project_path,
            "这个项目还没有观察中的 GitHub 仓库，请联系管理员在后台添加",
        );
    }
    let total = run_sync_plans(&state, plans, "manual").await;
    redirect_to_notice(&project_path, &total.message())
}

async fn admin_github_settings(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<GitHubIntervalForm>,
) -> Response {
    if let Err(response) = github_guard(&jar, &state, form.csrf_token.as_deref()) {
        return response;
    }

    let minutes = match form
        .interval_minutes
        .as_deref()
        .and_then(|value| value.trim().parse::<i64>().ok())
    {
        Some(minutes) => minutes.clamp(0, 1440),
        None => return redirect_with_notice("请填写同步间隔分钟数，0 到 1440"),
    };
    {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = set_setting(&db, "github_sync_interval_minutes", &minutes.to_string());
    }
    let message = if minutes == 0 {
        "定时同步已关闭，仍可手动点「同步」".to_string()
    } else {
        format!("定时同步已设为每 {} 分钟一轮", minutes)
    };
    redirect_with_notice(&message)
}

/// Every GitHub mutation is administrator-only and CSRF protected, and both
/// failures land back on the connector page with a readable message.
fn github_guard(
    jar: &CookieJar,
    state: &AppState,
    submitted: Option<&str>,
) -> Result<(), Response> {
    if let Err(response) = admin_only(jar, state) {
        return Err(response);
    }
    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if !verify_csrf(&db, jar, submitted.unwrap_or("")) {
        return Err(redirect_with_notice("CSRF 校验失败，请重新打开后台页面"));
    }
    Ok(())
}

async fn run_sync_plans(
    state: &AppState,
    plans: Vec<github::SyncPlan>,
    trigger: &str,
) -> github::SyncSummary {
    let mut total = github::SyncSummary::default();
    let mut failures = 0;
    for plan in plans {
        let mut summary = run_sync_plan(state, plan, trigger).await;
        total.created += summary.created;
        total.updated += summary.updated;
        total.unchanged += summary.unchanged;
        total.local_newer += summary.local_newer;
        total.ignored += summary.ignored;
        total.comments += summary.comments;
        total.comment_errors += summary.comment_errors;
        total.truncated |= summary.truncated;
        if !summary.succeeded() {
            failures += 1;
        }
        total.errors.append(&mut summary.errors);
    }
    if failures > 0 {
        total.error = Some(format!("{} 个仓库同步失败", failures));
    }
    total.errors.truncate(3);
    total
}

/// Comment refreshes issue one API request each, so a run only takes the most
/// recently updated issues; the rest are picked up by later syncs.
const MAX_COMMENT_SYNCS_PER_RUN: usize = 20;

/// Fetches one watched repository and writes the tasks. The database lock is
/// released before every await so a slow GitHub answer never blocks the site.
async fn run_sync_plan(
    state: &AppState,
    plan: github::SyncPlan,
    trigger: &str,
) -> github::SyncSummary {
    let started_at = github::sql_now();
    let client = reqwest::Client::new();
    let summary = match github::fetch_issues(&client, &plan).await {
        Ok((issues, truncated)) => {
            let mut summary = github::SyncSummary {
                truncated,
                ..github::SyncSummary::default()
            };
            let candidates = {
                let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
                for issue in &issues {
                    match github::upsert_issue(&db, &plan, issue) {
                        Ok(outcome) => summary.count(outcome),
                        Err(error) => summary.reject(error),
                    }
                }
                github::comment_sync_candidates(&db, &plan, &issues).unwrap_or_default()
            };
            for candidate in candidates.into_iter().take(MAX_COMMENT_SYNCS_PER_RUN) {
                let fetched = github::fetch_issue_comments_for_storage(
                    &client,
                    &plan.credential,
                    &plan.full_name,
                    candidate.issue_number,
                )
                .await;
                match fetched {
                    Ok(comments) => {
                        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        match github::replace_issue_comments(
                            &db,
                            candidate.task_id,
                            candidate.github_total,
                            &comments,
                        ) {
                            Ok(()) => summary.comments += 1,
                            Err(error) => {
                                eprintln!(
                                    "GitHub comments of {}#{} failed: {}",
                                    plan.full_name, candidate.issue_number, error
                                );
                                summary.comment_errors += 1;
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "GitHub comments of {}#{} failed: {}",
                            plan.full_name, candidate.issue_number, error
                        );
                        summary.comment_errors += 1;
                    }
                }
            }
            summary
        }
        Err(error) => {
            eprintln!("GitHub sync of {} failed: {}", plan.full_name, error);
            github::SyncSummary::failed(error)
        }
    };

    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let _ = github::record_run(&db, plan.repo_id, trigger, &started_at, &summary);
    summary
}

async fn sync_repo(state: &AppState, repo_id: i64, trigger: &str) -> github::SyncSummary {
    let plan = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        github::sync_plan(&db, repo_id).ok().flatten()
    };
    match plan {
        Some(plan) => run_sync_plan(state, plan, trigger).await,
        None => github::SyncSummary::failed("观察仓库不存在或已被停用".to_string()),
    }
}

async fn github_auto_sync_loop(state: AppState) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;

    loop {
        ticker.tick().await;
        let plans = {
            let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
            let last_run = get_setting(&db, "github_last_auto_sync");
            if !github::auto_sync_due(github_sync_interval(&db), last_run.as_deref()) {
                Vec::new()
            } else {
                let _ = set_setting(&db, "github_last_auto_sync", &github::sql_now());
                github::list_sync_plans(&db).unwrap_or_default()
            }
        };

        for plan in plans {
            let full_name = plan.full_name.clone();
            let summary = run_sync_plan(&state, plan, "auto").await;
            eprintln!(
                "Automatic GitHub sync of {}: {}",
                full_name,
                summary.message()
            );
        }

        maybe_label_new_issues(&state).await;
    }
}

/// Catch-up pass for issues that arrived without labels (new syncs or a manual
/// deletion). Runs at most once per tick and backs off for ten minutes after
/// any pass so a failing AI service is not retried every minute.
async fn maybe_label_new_issues(state: &AppState) {
    if state
        .issue_label_running
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    let ready = {
        let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
        labels::auto_enabled(&db)
            && labels::auto_due(&db)
            && labels::ai_ready(&db)
            && labels::missing_candidates_exist(&db).unwrap_or(false)
    };
    if !ready {
        return;
    }
    if state
        .issue_label_running
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    let summary = labels::run_batch(
        state.db.clone(),
        "missing".to_string(),
        state.issue_label_running.clone(),
    )
    .await;
    if summary.done > 0 || summary.errors > 0 {
        eprintln!("Automatic issue labeling: {}", summary.message);
    }
}

async fn triage_auto_loop(state: AppState) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;

    loop {
        ticker.tick().await;
        let due = {
            let db = state.db.lock().unwrap_or_else(|error| error.into_inner());
            let config = triage::TriageConfig::load(&db);
            let last_run = get_setting(&db, "ai_triage_last_run");
            triage::auto_due(
                &config,
                chrono::Local::now().naive_local(),
                last_run.as_deref(),
            )
        };
        if due {
            let run_date = feishu_report::today();
            let summary =
                triage::run_for_date(state.db.clone(), triage::TriageTrigger::Auto, &run_date)
                    .await;
            if summary.run_id > 0 {
                let completed_date = feishu_report::today();
                let recorded = {
                    let mut db = state.db.lock().unwrap_or_else(|error| error.into_inner());
                    feishu_report::record_completed_auto_run(
                        &mut db,
                        summary.run_id,
                        &summary.report_date,
                        &completed_date,
                    )
                };
                match recorded {
                    Ok(feishu_report::EnqueueOutcome::Queued) => {
                        eprintln!("Feishu daily report queued for run {}", summary.run_id);
                    }
                    Ok(_) => {}
                    Err(error) => eprintln!("Failed to record AI triage completion: {}", error),
                }
            }
            eprintln!("Automatic AI triage: {}", summary.message);
        }
        if let Err(error) = feishu_report::deliver_pending(&state.db, &state.feishu_config).await {
            eprintln!("Failed to deliver Feishu daily reports: {}", error);
        }
    }
}

async fn investigation_auto_loop(state: AppState) {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;

    loop {
        ticker.tick().await;
        let (due, config, steps_total) = {
            let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
            let enabled = get_setting(&db, "investigation_auto_enabled")
                .map(|value| value == "1")
                .unwrap_or(false);
            let schedule_time = get_setting(&db, "investigation_auto_schedule_time")
                .unwrap_or_else(|| investigation::DEFAULT_AUTO_SCHEDULE_TIME.to_string());
            let last_run = get_setting(&db, "investigation_auto_last_run");
            let due = investigation::auto_due(enabled, &schedule_time, last_run.as_deref());
            let ai_config = if due { ai::AiConfig::load(&db).ok() } else { None };
            let steps = investigation::clamp_steps(
                get_setting(&db, "ai_investigation_steps")
                    .and_then(|value| value.trim().parse::<i64>().ok())
                    .unwrap_or(investigation::DEFAULT_INVESTIGATION_STEPS),
            );
            (ai_config.is_some(), ai_config, steps)
        };
        if due {
            let run_date = feishu_report::today();
            let tasks = {
                let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
                investigation::pending_tasks(&db).unwrap_or_default()
            };
            let total = tasks.len();
            let mut completed = 0usize;
            let mut failed = 0usize;
            for task in tasks {
                let config = match config.as_ref() {
                    Some(config) => config.clone(),
                    None => break,
                };
                let output_id = {
                    let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    match investigation::create_output(
                        &db,
                        task.task_id,
                        None,
                        "investigation",
                        &task.guidance,
                        steps_total,
                    ) {
                        Ok(id) => id,
                        Err(error) => {
                            eprintln!(
                                "Auto-investigation: failed to create output for task {}: {}",
                                task.task_id, error
                            );
                            failed += 1;
                            continue;
                        }
                    }
                };
                eprintln!(
                    "Auto-investigation: starting task {} ({}#{})",
                    task.task_id, task.full_name, task.issue_number
                );
                investigation::run_investigation(
                    state.db.clone(),
                    output_id,
                    config,
                    task.credential,
                    task.full_name,
                    task.issue_number,
                    task.issue_url,
                    task.title,
                    task.description,
                    task.guidance,
                    steps_total,
                )
                .await;
                completed += 1;
            }
            {
                let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
                let _ = set_setting(&db, "investigation_auto_last_run", &run_date);
            }
            eprintln!(
                "Auto-investigation complete: {} tasks processed, {} succeeded, {} failed",
                total, completed, failed
            );
        }
    }
}

// Backup management
#[derive(Debug, Clone)]
struct BackupFile {
    filename: String,
    date: String,
    file_type: String,
    size: String,
}

#[derive(Debug, Clone, Template)]
#[template(path = "admin/backups.html")]
struct BackupsTemplate {
    current_user: Option<User>,
    backups: Vec<BackupFile>,
    total_backups: usize,
    total_size: String,
}

async fn admin_backups_page(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let backup_dir = "backups";
    let mut backups = Vec::new();

    if let Ok(entries) = std::fs::read_dir(backup_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if let Some(filename) = path.file_name().and_then(|n| n.to_str()) {
                    let metadata = std::fs::metadata(&path).ok();
                    let size = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
                    let modified = metadata.and_then(|m| m.modified().ok());
                    let date = modified
                        .map(|t| {
                            let datetime: chrono::DateTime<chrono::Local> = t.into();
                            datetime.format("%Y-%m-%d %H:%M:%S").to_string()
                        })
                        .unwrap_or_else(|| "Unknown".to_string());

                    let file_type = if filename.starts_with("kb_db_") {
                        "database"
                    } else if filename.starts_with("media_") {
                        "media"
                    } else {
                        "data"
                    };

                    let size_str = if size < 1024 {
                        format!("{} B", size)
                    } else if size < 1024 * 1024 {
                        format!("{:.1} KB", size as f64 / 1024.0)
                    } else {
                        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
                    };

                    backups.push(BackupFile {
                        filename: filename.to_string(),
                        date,
                        file_type: file_type.to_string(),
                        size: size_str,
                    });
                }
            }
        }
    }

    // Sort by date descending
    backups.sort_by(|a, b| b.date.cmp(&a.date));

    let total_backups = backups.len();
    let total_size_bytes: u64 = std::fs::read_dir(backup_dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0);

    let total_size = if total_size_bytes < 1024 {
        format!("{} B", total_size_bytes)
    } else if total_size_bytes < 1024 * 1024 {
        format!("{:.1} KB", total_size_bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", total_size_bytes as f64 / (1024.0 * 1024.0))
    };

    let template = BackupsTemplate {
        current_user,
        backups,
        total_backups,
        total_size,
    };

    Html(template.render().unwrap()).into_response()
}

async fn admin_run_backup(jar: CookieJar, State(state): State<AppState>) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    // Run backup script
    let output = tokio::process::Command::new("./backup.sh").output().await;

    match output {
        Ok(_) => Redirect::to("/admin/backups?success=true").into_response(),
        Err(_) => Redirect::to("/admin/backups?error=true").into_response(),
    }
}

async fn admin_delete_backup(
    jar: CookieJar,
    Path(filename): Path<String>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let backup_path = format!("backups/{}", filename);
    let _ = std::fs::remove_file(&backup_path);

    Redirect::to("/admin/backups").into_response()
}

async fn admin_download_backup(
    jar: CookieJar,
    Path(filename): Path<String>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let backup_path = format!("backups/{}", filename);
    match tokio::fs::read(&backup_path).await {
        Ok(data) => {
            let content_type = if filename.ends_with(".gz") {
                "application/gzip"
            } else {
                "application/octet-stream"
            };
            (
                [
                    (axum::http::header::CONTENT_TYPE, content_type),
                    (
                        axum::http::header::CONTENT_DISPOSITION,
                        &format!("attachment; filename=\"{}\"", filename),
                    ),
                ],
                data,
            )
                .into_response()
        }
        Err(_) => Redirect::to("/admin/backups?error=not_found").into_response(),
    }
}

#[tokio::main]
async fn main() {
    let mut conn = Connection::open("kb.db").expect("Failed to open SQLite database");
    match db::initialize(&mut conn) {
        Ok(report) => {
            println!(
                "Database ready: version={}, users={}, articles={}, projects={}, tasks={}",
                report.schema_version,
                report.user_count,
                report.article_count,
                report.project_count,
                report.task_count
            );
        }
        Err(error) => {
            eprintln!("Database migration failed: {}", error);
            std::process::exit(1);
        }
    }

    // A run still marked "running" at boot belongs to a process that died mid-run.
    if let Ok(interrupted) = triage::mark_interrupted_runs(&conn) {
        if interrupted > 0 {
            eprintln!("Marked {} interrupted AI triage run(s) as error", interrupted);
        }
    }
    if let Ok(interrupted) = issue_intelligence::mark_interrupted_reports(&conn) {
        if interrupted > 0 {
            eprintln!(
                "Marked {} interrupted issue analysis report(s) as error",
                interrupted
            );
        }
    }
    if let Ok(interrupted) = investigation::mark_interrupted_investigations(&conn) {
        if interrupted > 0 {
            eprintln!(
                "Marked {} interrupted task AI investigation(s) as error",
                interrupted
            );
        }
    }

    // 飞书配置 - 请替换为你的实际配置
    let feishu_config = FeishuConfig {
        app_id: std::env::var("FEISHU_APP_ID").unwrap_or_else(|_| "your_app_id".to_string()),
        app_secret: std::env::var("FEISHU_APP_SECRET")
            .unwrap_or_else(|_| "your_app_secret".to_string()),
        redirect_uri: std::env::var("FEISHU_REDIRECT_URI")
            .unwrap_or_else(|_| "http://localhost:8080/auth/feishu/callback".to_string()),
        base_url: feishu_base_url(&std::env::var("FEISHU_BASE_URL").unwrap_or_default()),
    };

    let state = AppState {
        db: Arc::new(Mutex::new(conn)),
        feishu_config,
        triage_manual_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        analysis_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        issue_label_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };

    let app = Router::new()
        .route("/", get(list))
        .route("/article/:id", get(view))
        .route("/new", get(new))
        .route("/article", post(create))
        .route("/edit/:id", get(edit))
        .route("/update/:id", post(update))
        .route("/delete/:id", post(delete))
        .route("/media/upload", post(upload_media))
        .route("/media/api/list", get(api_list_media))
        .route("/search", get(search))
        .route("/author/:author", get(list_by_author))
        .route("/login", get(login_page).post(login_submit))
        .route("/register", get(register_page).post(register_submit))
        .route("/logout", post(logout))
        .route("/admin", get(admin_dashboard))
        .route("/admin/legacy", get(admin_panel))
        .route("/admin/users", get(admin_users_page))
        .route("/admin/feishu", get(admin_feishu_page).post(admin_feishu_save))
        .route("/admin/feishu/automation", post(admin_feishu_automation_save))
        .route("/admin/feishu/report/test", post(admin_feishu_report_test))
        .route("/admin/feishu/test", post(admin_feishu_test))
        .route("/admin/feishu/sync", post(admin_feishu_sync))
        .route("/admin/roles", get(admin_roles_page))
        .route("/admin/articles", get(admin_articles_page))
        .route("/admin/categories", get(admin_categories_page))
        .route("/projects", get(projects_page))
        .route("/projects/create", post(create_project))
        .route("/projects/:id/delete", post(delete_project))
        .route("/projects/:id", get(project_detail_page))
        .route("/projects/:id/members/add", post(project_member_add))
        .route("/projects/:id/members/:user_id/remove", post(project_member_remove))
        .route(
            "/projects/:id/members/:user_id/responsible",
            post(project_member_responsible),
        )
        .route("/projects/:id/github/sync", post(project_github_sync))
        .route("/projects/:id/archive", post(project_archive))
        .route("/projects/:id/unarchive", post(project_unarchive))
        .route("/tasks", get(tasks_page))
        .route("/tasks/intelligence", get(intelligence_page))
        .route("/tasks/intelligence/run", post(intelligence_run))
        .route("/tasks/intelligence/status", get(intelligence_status))
        .route("/tasks/intelligence/settings", post(intelligence_settings))
        .route(
            "/tasks/intelligence/batch-review",
            post(intelligence_batch_review),
        )
        .route("/tasks/intelligence/:id/review", post(intelligence_review))
        .route("/tasks/intelligence/:id/assignment", post(assignment_decision))
        .route("/tasks/calibration", get(calibration_page))
        .route("/tasks/calibration/run", post(calibration_run))
        .route("/tasks/labels/run", post(task_labels_run))
        .route("/tasks/labels/status", get(task_labels_status))
        .route("/tasks/labels/library", post(task_labels_library))
        .route("/tasks/labels/auto", post(task_labels_auto))
        .route("/tasks/triage/:id/review", post(triage_review))
        .route("/tasks/developers", get(developers_page).post(developer_profile_save))
        .route("/tasks/developers/:user_id/ai-analyze", post(developer_ai_analyze))
        .route("/tasks/developers/analyses/:id/apply", post(developer_ai_apply))
        .route(
            "/tasks/developers/analyses/:id/dismiss",
            post(developer_ai_dismiss),
        )
        .route("/teams", get(teams_page).post(team_create))
        .route("/teams/:id/members/add", post(team_member_add))
        .route("/teams/:id/members/:user_id/remove", post(team_member_remove))
        .route("/resources", get(resources_page))
        .route("/resources/new", get(resource_new_page))
        .route("/resources/create", post(resource_create))
        .route("/resources/:id", get(resource_detail_page))
        .route("/resources/:id/edit", get(resource_edit_page))
        .route("/resources/:id/update", post(resource_update))
        .route("/resources/:id/delete", post(resource_delete))
        .route("/tasks/create", post(task_create))
        .route("/tasks/:id", get(task_detail_page))
        .route("/tasks/:id/update", post(task_update))
        .route("/tasks/:id/status", post(task_status))
        .route("/tasks/:id/labels", post(task_labels_update))
        .route("/tasks/:id/quick-update", post(task_quick_update))
        .route("/tasks/:id/classify", post(task_ai_classify))
        .route("/tasks/:id/assignee-suggestion", get(task_assignee_suggestion))
        .route("/tasks/:id/classification", post(task_ai_classification_apply))
        .route("/tasks/:id/guidance", post(task_ai_guidance))
        .route("/tasks/:id/ai-reply", post(task_ai_reply))
        .route("/tasks/:id/ai-investigate", post(task_ai_investigate))
        .route("/tasks/:id/ai/status", get(task_ai_status))
        .route("/tasks/:id/analysis-update", post(task_analysis_update))
        .route("/tasks/:id/analysis-delete", post(task_analysis_delete))
        .route("/tasks/:id/comment", post(task_comment))
        .route("/tasks/:id/delete", post(task_delete))
        .route("/admin/ai", get(admin_ai_page).post(admin_ai_save))
        .route("/admin/ai/:id/delete", post(admin_ai_delete))
        .route("/admin/ai/:id/test", post(admin_ai_test))
        .route("/admin/settings", get(admin_settings_page).post(admin_update_settings))
        .route("/admin/mcp", get(admin_mcp_page))
        .route("/admin/mcp/generate", post(admin_mcp_generate))
        .route("/admin/mcp/regenerate", post(admin_mcp_regenerate))
        .route("/profile/mcp", get(user_mcp_page))
        .route("/profile/password", get(profile_password_page).post(profile_password_submit))
        .route("/profile/mcp/generate", post(user_mcp_generate))
        .route("/profile/mcp/regenerate", post(user_mcp_regenerate))
        .route("/api/mcp", post(mcp_http_handler))
        .route("/admin/user/:id/promote", post(admin_promote_user))
        .route("/admin/user/:id/demote", post(admin_demote_user))
        .route("/admin/user/:id/delete", post(admin_delete_user))
        .route("/admin/user/:user_id/role/:role_id", post(admin_assign_role))
        .route("/admin/role", post(admin_create_role))
        .route("/admin/role/:id/delete", post(admin_delete_role))
        .route("/admin/category/:name/delete", post(admin_delete_category))
        .route("/admin/media", get(admin_media_page))
        .route("/admin/media/upload", post(admin_upload_media))
        .route("/admin/media/:id/delete", post(admin_delete_media))
        .route("/admin/backups", get(admin_backups_page))
        .route("/admin/backups/run", post(admin_run_backup))
        .route("/admin/backups/:filename/delete", post(admin_delete_backup))
        .route("/admin/backups/:filename/download", get(admin_download_backup))
        .route("/admin/github", get(admin_github_page))
        .route("/admin/github/connectors", post(admin_github_connector_add))
        .route("/admin/github/connectors/:id/test", post(admin_github_connector_test))
        .route("/admin/github/connectors/:id/token", post(admin_github_connector_token))
        .route("/admin/github/connectors/:id/toggle", post(admin_github_connector_toggle))
        .route("/admin/github/connectors/:id/delete", post(admin_github_connector_delete))
        .route("/admin/github/repos", post(admin_github_repo_add))
        .route("/admin/github/repos/:id/sync", post(admin_github_repo_sync))
        .route("/admin/github/repos/:id/toggle", post(admin_github_repo_toggle))
        .route("/admin/github/repos/:id/delete", post(admin_github_repo_delete))
        .route("/admin/github/sync", post(admin_github_sync_all))
        .route("/admin/github/settings", post(admin_github_settings))
        .route("/api/beautify", post(|jar: CookieJar, State(state): State<AppState>, Json(form): Json<BeautifyForm>| async move {
            let current_user = get_current_user(&jar, &state);
            if current_user.is_none() {
                return Json(serde_json::json!({"error": "未登录"}));
            }

            let config = {
                let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
                match ai::AiConfig::load(&db) {
                    Ok(config) => config,
                    Err(error) => return Json(serde_json::json!({ "error": error })),
                }
            };

            let prompt = form.prompt.unwrap_or_else(|| "请美化以下 Markdown 文章内容，改善排版、语法和表达，保持原意不变。只返回美化后的 Markdown 内容，不要添加任何解释。".to_string());
            let full_prompt = format!("{}\n\n{}", prompt, form.content);

            match config.complete(None, &full_prompt, 4096).await {
                Ok(content) => Json(serde_json::json!({ "content": content })),
                Err(error) => Json(serde_json::json!({ "error": error })),
            }
        }))
        .route("/auth/feishu", get(feishu_login))
        .route("/auth/feishu/callback", get(feishu_callback))
        .nest_service("/assets", ServeDir::new("static/assets"))
        .nest_service("/media", ServeDir::new("static/media"))
        .with_state(state.clone());

    // Synchronization runs off the request path so a slow GitHub answer cannot
    // stall a page render.
    {
        let mut db = state.db.lock().unwrap_or_else(|error| error.into_inner());
        if let Err(error) = feishu_report::reconcile_completed_auto_run(&mut db) {
            eprintln!("Failed to reconcile Feishu daily report: {}", error);
        }
    }
    tokio::spawn(github_auto_sync_loop(state.clone()));
    tokio::spawn(triage_auto_loop(state.clone()));
    tokio::spawn(investigation_auto_loop(state));

    let port = std::env::var("KB_PORT").unwrap_or_else(|_| "8080".to_string());
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", port))
        .await
        .unwrap();
    println!("Knowledge base running at http://localhost:{}", port);
    println!("Feishu login: http://localhost:{}/auth/feishu", port);
    axum::serve(listener, app).await.unwrap();
}

#[cfg(test)]
mod task_filter_tests {
    use super::unfinished_filter_enabled;

    #[test]
    fn unfinished_is_the_default_unless_the_filter_form_opts_out() {
        assert!(unfinished_filter_enabled(None, None));
        assert!(unfinished_filter_enabled(Some("1"), None));
        assert!(!unfinished_filter_enabled(Some("0"), None));
        assert!(!unfinished_filter_enabled(None, Some("1")));
        assert!(unfinished_filter_enabled(Some("1"), Some("1")));
    }
}

#[cfg(test)]
mod feishu_log_tests {
    use super::feishu_response_status;

    #[test]
    fn token_bodies_reduce_to_status_fields() {
        let body = r#"{"code":0,"msg":"ok","app_access_token":"t-secret","tenant_access_token":"t-secret","expire":7200}"#;
        let line = feishu_response_status(body);
        assert_eq!(line, format!("code=0 msg=ok bytes={}", body.len()));
        assert!(!line.contains("secret"));
    }

    #[test]
    fn nested_user_token_response_hides_access_token() {
        let body = r#"{"code":0,"message":"success","data":{"access_token":"u-secret","refresh_token":"ur-secret"}}"#;
        let line = feishu_response_status(body);
        assert_eq!(line, format!("code=0 msg=success bytes={}", body.len()));
        assert!(!line.contains("secret"));
    }

    #[test]
    fn error_responses_stay_readable() {
        let body = r#"{"code":10003,"msg":"invalid app_id"}"#;
        assert_eq!(
            feishu_response_status(body),
            format!("code=10003 msg=invalid app_id bytes={}", body.len())
        );
    }

    #[test]
    fn unparsable_bodies_only_report_length() {
        assert_eq!(
            feishu_response_status("plain text body"),
            "unparsable body bytes=15"
        );
    }
}

#[cfg(test)]
mod password_policy_tests {
    use super::password_change_error;

    #[test]
    fn a_generated_password_passes_every_rule() {
        assert_eq!(
            password_change_error(
                "admin",
                "old-password-1",
                "I4o=j0A~@ND~R3vg@yW#&m",
                "I4o=j0A~@ND~R3vg@yW#&m"
            ),
            None
        );
        assert_eq!(
            password_change_error("admin", "old-password-1", "Rotate2026!kb", "Rotate2026!kb"),
            None
        );
    }

    #[test]
    fn typos_and_reuse_are_reported_before_strength() {
        assert_eq!(
            password_change_error("admin", "old", "Rotate2026!kb", "Rotate2026!kc"),
            Some("两次输入的新密码不一致")
        );
        assert_eq!(
            password_change_error("admin", "Rotate2026!kb", "Rotate2026!kb", "Rotate2026!kb"),
            Some("新密码不能与当前密码相同")
        );
    }

    #[test]
    fn weak_shapes_are_rejected() {
        assert_eq!(
            password_change_error("admin", "old", "Ab1!", "Ab1!"),
            Some("新密码至少 10 位")
        );
        assert_eq!(
            password_change_error("admin", "old", "abcdefghij1", "abcdefghij1"),
            Some("新密码需要包含大写、小写、数字、符号中的至少三类")
        );
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        // Eleven CJK characters are 33 bytes; the length rule has passed by then,
        // so the character classes are what is left to complain about.
        assert_eq!(
            password_change_error(
                "admin",
                "old",
                "知识库密码修改功能测试",
                "知识库密码修改功能测试"
            ),
            Some("新密码需要包含大写、小写、数字、符号中的至少三类")
        );
    }

    #[test]
    fn long_usernames_cannot_be_reused_as_the_password() {
        // The generated Feishu names are long enough to clear the length and class
        // rules, so this check has to stand on its own.
        assert_eq!(
            password_change_error(
                "feishu_ou_ca614",
                "old",
                "FEISHU_OU_CA614",
                "FEISHU_OU_CA614"
            ),
            Some("新密码不能与用户名相同")
        );
    }
}

#[cfg(test)]
mod feishu_config_tests {
    use super::{
        effective_feishu_config, feishu_api_url, feishu_base_url, feishu_env_value, FeishuConfig,
        DEFAULT_FEISHU_BASE_URL,
    };
    use rusqlite::Connection;

    #[test]
    fn base_url_is_forced_to_https_without_a_trailing_slash() {
        assert_eq!(feishu_base_url(""), DEFAULT_FEISHU_BASE_URL);
        assert_eq!(feishu_base_url("   "), DEFAULT_FEISHU_BASE_URL);
        assert_eq!(
            feishu_base_url("https://open.feishu.cn/"),
            "https://open.feishu.cn"
        );
        assert_eq!(
            feishu_base_url("http://open.feishu.cn"),
            "https://open.feishu.cn"
        );
        assert_eq!(
            feishu_base_url("open.larksuite.com"),
            "https://open.larksuite.com"
        );
    }

    #[test]
    fn api_urls_are_built_from_the_configured_host() {
        assert_eq!(
            feishu_api_url(
                "open.larksuite.com",
                "/open-apis/auth/v3/tenant_access_token/internal"
            ),
            "https://open.larksuite.com/open-apis/auth/v3/tenant_access_token/internal"
        );
        // A blank stored value falls back to the Feishu host rather than producing "/open-apis...".
        assert_eq!(
            feishu_api_url("", "/open-apis/authen/v1/user_info"),
            "https://open.feishu.cn/open-apis/authen/v1/user_info"
        );
    }

    #[test]
    fn environment_base_url_is_used_without_a_database_override() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .unwrap();
        let from_env = FeishuConfig {
            app_id: "cli_env".to_string(),
            app_secret: "secret_env".to_string(),
            redirect_uri: "https://example.test/auth/feishu/callback".to_string(),
            base_url: "https://open.larksuite.com/".to_string(),
        };
        let effective = effective_feishu_config(&conn, &from_env);
        assert_eq!(effective.base_url, "https://open.larksuite.com");
        assert_eq!(effective.app_id, "cli_env");
    }

    #[test]
    fn env_placeholders_count_as_unset() {
        assert_eq!(
            feishu_env_value("cli_real_id"),
            Some("cli_real_id".to_string())
        );
        assert_eq!(feishu_env_value("  "), None);
        assert_eq!(feishu_env_value("your_app_id"), None);
        assert_eq!(feishu_env_value("your_app_secret"), None);
    }
}
