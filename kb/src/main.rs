use askama::Template;
use axum::{
    extract::{Form, Multipart, Path, Query, State},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use bcrypt::{hash, verify, DEFAULT_COST};
use pulldown_cmark::{html, Parser};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tower_http::services::ServeDir;
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    db: Arc<Mutex<Connection>>,
    feishu_config: FeishuConfig,
}

#[derive(Clone)]
struct FeishuConfig {
    app_id: String,
    app_secret: String,
    redirect_uri: String,
}

#[derive(Debug, Deserialize)]
struct ArticleForm {
    title: String,
    content: String,
    author: String,
    categories: Option<String>,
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
}

#[derive(Debug, Clone)]
struct User {
    id: i64,
    username: String,
    display_name: String,
    role: String,
    feishu_open_id: Option<String>,
    avatar_url: Option<String>,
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
    db.query_row(
        "SELECT value FROM settings WHERE key = ?",
        [key],
        |row| row.get::<_, String>(0),
    )
    .ok()
}

fn set_setting(db: &Connection, key: &str, value: &str) -> Result<(), rusqlite::Error> {
    db.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)",
        (key, value),
    )?;
    Ok(())
}

fn get_author_avatar(db: &Connection, feishu_open_id: Option<&str>, author: &str) -> Option<String> {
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
    if let Ok(mut stmt) = db.prepare("SELECT id, name, description, permissions FROM roles ORDER BY id") {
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

fn render_markdown(content: &str) -> String {
    let parser = Parser::new(content);
    let mut html_output = String::new();
    html::push_html(&mut html_output, parser);
    html_output
}

fn get_current_user(jar: &CookieJar, state: &AppState) -> Option<User> {
    let token = jar.get("session_token")?.value();
    let db = state.db.lock().unwrap();
    let result = db.query_row(
        "SELECT user_id FROM sessions WHERE token = ?",
        [token],
        |row| row.get::<_, i64>(0),
    );

    if let Ok(user_id) = result {
        let user_result = db.query_row(
            "SELECT id, username, display_name, role, feishu_open_id, avatar_url FROM users WHERE id = ?",
            [user_id],
            |row| {
                Ok(User {
                    id: row.get(0)?,
                    username: row.get(1)?,
                    display_name: row.get(2).unwrap_or_default(),
                    role: row.get(3)?,
                    feishu_open_id: row.get(4)?,
                    avatar_url: row.get(5).unwrap_or_default(),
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

async fn list(
    jar: CookieJar,
    Query(query): Query<CategoryQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap();
    let categories = get_all_categories(&db);
    let selected_category = query.category.clone();

    let articles: Vec<Article> = if let Some(ref cat_name) = selected_category {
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
        .map(|(id, title, content, author, feishu_open_id, created_at, updated_at)| {
            let (cats, tags) = get_article_categories(&db, id);
            let summary = generate_summary(&content, 100);
            let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
            let images = extract_images_from_content(&content);
            Article { id, title, content, summary, author, author_avatar_url, created_at, updated_at, categories: cats, tags, images }
        })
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
        .map(|(id, title, content, author, feishu_open_id, created_at, updated_at)| {
            let (cats, tags) = get_article_categories(&db, id);
            let summary = generate_summary(&content, 100);
            let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
            let images = extract_images_from_content(&content);
            Article { id, title, content, summary, author, author_avatar_url, created_at, updated_at, categories: cats, tags, images }
        })
        .collect()
    };

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(ListTemplate { articles, current_user, categories, selected_category, site_title }.render().unwrap()).into_response()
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

    let db = state.db.lock().unwrap();
    let mut stmt = db.prepare(
        "SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles WHERE author = ? ORDER BY updated_at DESC"
    ).unwrap();
    let articles: Vec<Article> = stmt.query_map([&author], |row| {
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
    .map(|(id, title, content, author, feishu_open_id, created_at, updated_at)| {
        let (cats, tags) = get_article_categories(&db, id);
        let summary = generate_summary(&content, 100);
        let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
        let images = extract_images_from_content(&content);
        Article { id, title, content, summary, author, author_avatar_url, created_at, updated_at, categories: cats, tags, images }
    })
    .collect();

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(ListTemplate { articles, current_user, categories: vec![], selected_category: None, site_title }.render().unwrap()).into_response()
}

async fn view(
    jar: CookieJar,
    Path(id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap();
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
    };
    let html_content = render_markdown(&article.content);
    let can_edit = if let Some(ref user) = current_user {
        user.role == "admin" || article.author == user.display_name
    } else {
        false
    };
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(ViewTemplate { article, html_content, current_user, can_edit, site_title }.render().unwrap()).into_response()
}

async fn new(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap();
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    let all_categories = get_all_categories(&db);
    Html(EditTemplate { article: None, current_user, site_title, all_categories }.render().unwrap()).into_response()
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
    let db = state.db.lock().unwrap();
    db.execute(
        "INSERT INTO articles (title, content, author) VALUES (?, ?, ?)",
        (&form.title, &form.content, &form.author),
    )
    .unwrap();

    // Get the article ID
    let article_id: i64 = db.query_row(
        "SELECT id FROM articles WHERE title = ? AND author = ? ORDER BY id DESC LIMIT 1",
        [&form.title, &form.author],
        |row| row.get(0),
    ).unwrap();

    // Handle categories
    if let Some(categories_str) = form.categories {
        let categories: Vec<&str> = categories_str.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        for category_name in categories {
            // Insert category if not exists
            db.execute(
                "INSERT OR IGNORE INTO categories (name) VALUES (?)",
                [category_name],
            ).unwrap();

            // Get category ID
            let category_id: i64 = db.query_row(
                "SELECT id FROM categories WHERE name = ?",
                [category_name],
                |row| row.get(0),
            ).unwrap();

            // Link article to category
            db.execute(
                "INSERT OR IGNORE INTO article_categories (article_id, category_id) VALUES (?, ?)",
                [article_id, category_id],
            ).unwrap();
        }
    }

    Redirect::to("/").into_response()
}

async fn edit(
    jar: CookieJar,
    Path(id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap();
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
    };

    let user = current_user.as_ref().unwrap();
    if user.role != "admin" && article.author != user.display_name {
        return Redirect::to("/").into_response();
    }

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    let all_categories = get_all_categories(&db);
    Html(EditTemplate { article: Some(article), current_user, site_title, all_categories }.render().unwrap()).into_response()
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
    let db = state.db.lock().unwrap();
    let article_author: String = db.query_row(
        "SELECT author FROM articles WHERE id = ?",
        [id],
        |row| row.get(0),
    ).unwrap();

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
    db.execute("DELETE FROM article_categories WHERE article_id = ?", [id]).unwrap();

    // Add new categories
    if let Some(categories_str) = form.categories {
        let categories: Vec<&str> = categories_str.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        for category_name in categories {
            // Insert category if not exists
            db.execute(
                "INSERT OR IGNORE INTO categories (name) VALUES (?)",
                [category_name],
            ).unwrap();

            // Get category ID
            let category_id: i64 = db.query_row(
                "SELECT id FROM categories WHERE name = ?",
                [category_name],
                |row| row.get(0),
            ).unwrap();

            // Link article to category
            db.execute(
                "INSERT OR IGNORE INTO article_categories (article_id, category_id) VALUES (?, ?)",
                [id, category_id],
            ).unwrap();
        }
    }

    Redirect::to(&format!("/article/{}", id)).into_response()
}

async fn delete(
    jar: CookieJar,
    Path(id): Path<i64>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap();

    // Check if article exists and get author
    let article_author: Result<String, _> = db.query_row(
        "SELECT author FROM articles WHERE id = ?",
        [id],
        |row| row.get(0),
    );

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

async fn search(
    jar: CookieJar,
    Query(query): Query<SearchQuery>,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() {
        return Redirect::to("/login").into_response();
    }
    let db = state.db.lock().unwrap();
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
        .map(|(id, title, content, author, feishu_open_id, created_at, updated_at)| {
            let (categories, tags) = get_article_categories(&db, id);
            let summary = generate_summary(&content, 100);
            let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
            let images = extract_images_from_content(&content);
            Article { id, title, content, summary, author, author_avatar_url, created_at, updated_at, categories, tags, images }
        })
        .collect();
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(SearchTemplate {
        query: query.q,
        articles,
        current_user,
        site_title,
    }
    .render()
    .unwrap()).into_response()
}

async fn login_page() -> impl IntoResponse {
    let db = get_db_connection();
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(LoginTemplate { error: None, site_title }.render().unwrap())
}

fn get_db_connection() -> rusqlite::Connection {
    rusqlite::Connection::open("kb.db").unwrap()
}

async fn login_submit(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<LoginForm>,
) -> Response {
    let db = state.db.lock().unwrap();
    let result = db.query_row(
        "SELECT id, password_hash FROM users WHERE username = ?",
        [&form.username],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
    );

    match result {
        Ok((user_id, password_hash)) => {
            if verify(&form.password, &password_hash).unwrap_or(false) {
                let token = Uuid::new_v4().to_string();
                db.execute(
                    "INSERT INTO sessions (token, user_id) VALUES (?, ?)",
                    (&token, user_id),
                ).unwrap();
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
    Html(LoginTemplate { error: Some("用户名或密码错误".to_string()), site_title }.render().unwrap()).into_response()
}

async fn register_page() -> impl IntoResponse {
    let db = get_db_connection();
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(RegisterTemplate { error: None, site_title }.render().unwrap())
}

async fn register_submit(
    jar: CookieJar,
    State(state): State<AppState>,
    Form(form): Form<RegisterForm>,
) -> Response {
    let db = state.db.lock().unwrap();

    // Check if username exists
    let exists: bool = db.query_row(
        "SELECT COUNT(*) FROM users WHERE username = ?",
        [&form.username],
        |row| Ok(row.get::<_, i64>(0)? > 0),
    ).unwrap_or(false);

    if exists {
        let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
        return Html(RegisterTemplate { error: Some("用户名已存在".to_string()), site_title }.render().unwrap()).into_response();
    }

    let password_hash = hash(&form.password, DEFAULT_COST).unwrap();
    let role = if form.username == "admin" { "admin" } else { "user" };

    db.execute(
        "INSERT INTO users (username, password_hash, display_name, role) VALUES (?, ?, ?, ?)",
        (&form.username, &password_hash, &form.display_name, role),
    ).unwrap();

    let user_id = db.last_insert_rowid();
    let token = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO sessions (token, user_id) VALUES (?, ?)",
        (&token, user_id),
    ).unwrap();

    let cookie = Cookie::build(("session_token", token))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax);
    (jar.add(cookie), Redirect::to("/")).into_response()
}

async fn logout(
    jar: CookieJar,
    State(state): State<AppState>,
) -> impl IntoResponse {
    if let Some(cookie) = jar.get("session_token") {
        let token = cookie.value();
        let db = state.db.lock().unwrap();
        let _ = db.execute("DELETE FROM sessions WHERE token = ?", [token]);
    }
    let cookie = Cookie::build(("session_token", ""))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax);
    jar.remove(cookie)
}

// 飞书 OAuth 处理函数
async fn feishu_login(State(state): State<AppState>) -> impl IntoResponse {
    let config = &state.feishu_config;
    let auth_url = format!(
        "https://open.feishu.cn/open-apis/authen/v1/authorize?app_id={}&redirect_uri={}&state={}",
        config.app_id,
        urlencoding::encode(&config.redirect_uri),
        Uuid::new_v4()
    );
    Redirect::to(&auth_url)
}

async fn feishu_callback(
    jar: CookieJar,
    State(state): State<AppState>,
    Query(query): Query<FeishuAuthCodeQuery>,
) -> Response {
    let config = &state.feishu_config;

    // 1. 用 code 换取 access_token
    let client = reqwest::Client::new();

    // 先获取 tenant_access_token
    let token_resp = client
        .post("https://open.feishu.cn/open-apis/auth/v3/app_access_token/internal")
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
    eprintln!("Feishu app_access_token response: {}", token_text);

    let token_data: serde_json::Value = match serde_json::from_str(&token_text) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("Failed to parse token response: {:?}, raw: {}", e, token_text);
            return Redirect::to("/login?error=feishu_token_parse_failed").into_response();
        }
    };

    let app_access_token = match token_data["app_access_token"].as_str() {
        Some(token) => token,
        None => return Redirect::to("/login?error=feishu_no_token").into_response(),
    };

    // 2. 用 user_access_token 获取用户信息
    let user_token_resp = client
        .post("https://open.feishu.cn/open-apis/authen/v1/oidc/access_token")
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
    eprintln!("Feishu user_access_token response: {}", user_token_text);

    let user_token_data: FeishuTokenResponse = match serde_json::from_str(&user_token_text) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("Failed to parse user token response: {:?}, raw: {}", e, user_token_text);
            return Redirect::to("/login?error=feishu_user_token_parse_failed").into_response();
        }
    };

    let user_access_token = match user_token_data.data {
        Some(data) => data.access_token,
        None => return Redirect::to("/login?error=feishu_no_user_token").into_response(),
    };

    // 3. 获取用户信息
    let user_info_resp = client
        .get("https://open.feishu.cn/open-apis/authen/v1/user_info")
        .header("Authorization", format!("Bearer {}", user_access_token))
        .send()
        .await;

    let user_info_resp = match user_info_resp {
        Ok(resp) => resp,
        Err(_) => return Redirect::to("/login?error=feishu_user_info_failed").into_response(),
    };

    let user_info: FeishuUserInfo = match user_info_resp.json().await {
        Ok(data) => data,
        Err(_) => return Redirect::to("/login?error=feishu_user_info_parse_failed").into_response(),
    };

    let feishu_user = match user_info.data {
        Some(data) => data,
        None => return Redirect::to("/login?error=feishu_no_user_info").into_response(),
    };

    // 4. 创建或更新本地用户
    let db = state.db.lock().unwrap();

    // 检查是否已存在该飞书用户
    let existing_user: Option<i64> = db.query_row(
        "SELECT id FROM users WHERE feishu_open_id = ?",
        [&feishu_user.open_id],
        |row| row.get(0),
    ).ok();

    let user_id = if let Some(id) = existing_user {
        // 更新现有用户
        db.execute(
            "UPDATE users SET display_name = ? WHERE id = ?",
            (&feishu_user.name, id),
        ).unwrap();
        id
    } else {
        // 创建新用户
        let username = format!("feishu_{}", &feishu_user.open_id[..8.min(feishu_user.open_id.len())]);
        let password_hash = hash(&Uuid::new_v4().to_string(), DEFAULT_COST).unwrap();

        db.execute(
            "INSERT INTO users (username, password_hash, display_name, role, feishu_open_id) VALUES (?, ?, ?, 'user', ?)",
            (&username, &password_hash, &feishu_user.name, &feishu_user.open_id),
        ).unwrap();

        db.last_insert_rowid()
    };

    // 5. 创建 session
    let token = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO sessions (token, user_id) VALUES (?, ?)",
        (&token, user_id),
    ).unwrap();

    let cookie = Cookie::build(("session_token", token))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax);
    (jar.add(cookie), Redirect::to("/")).into_response()
}

async fn admin_panel(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap();

    let mut stmt = db.prepare("SELECT id, username, display_name, role, feishu_open_id, avatar_url FROM users ORDER BY id").unwrap();
    let users = stmt.query_map([], |row| {
        Ok(User {
            id: row.get(0)?,
            username: row.get(1)?,
            display_name: row.get(2)?,
            role: row.get(3)?,
            feishu_open_id: row.get(4)?,
            avatar_url: row.get(5)?,
        })
    }).unwrap().filter_map(|r| r.ok()).collect();

    let mut stmt = db.prepare("SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles ORDER BY updated_at DESC").unwrap();
    let articles: Vec<Article> = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
        ))
    }).unwrap().filter_map(|r| r.ok())
    .map(|(id, title, content, author, feishu_open_id, created_at, updated_at)| {
        let (categories, tags) = get_article_categories(&db, id);
        let summary = generate_summary(&content, 100);
        let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
        let images = extract_images_from_content(&content);
        Article { id, title, content, summary, author, author_avatar_url, created_at, updated_at, categories, tags, images }
    }).collect();

    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());
    Html(AdminTemplate { users, articles, current_user, site_title }.render().unwrap()).into_response()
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

    let db = state.db.lock().unwrap();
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

    let db = state.db.lock().unwrap();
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

    let db = state.db.lock().unwrap();
    let _ = db.execute("DELETE FROM sessions WHERE user_id = ?", [user_id]);
    let _ = db.execute("DELETE FROM users WHERE id = ?", [user_id]);
    Redirect::to("/admin").into_response()
}

// New professional admin panel routes
async fn admin_dashboard(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap();
    let user_count: i64 = db.query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0)).unwrap_or(0);
    let article_count: i64 = db.query_row("SELECT COUNT(*) FROM articles", [], |row| row.get(0)).unwrap_or(0);
    let category_count: i64 = db.query_row("SELECT COUNT(*) FROM categories", [], |row| row.get(0)).unwrap_or(0);
    let role_count: i64 = db.query_row("SELECT COUNT(*) FROM roles", [], |row| row.get(0)).unwrap_or(0);

    Html(AdminDashboardTemplate {
        current_user,
        user_count,
        article_count,
        category_count,
        role_count,
    }.render().unwrap()).into_response()
}

async fn admin_users_page(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap();
    let mut stmt = db.prepare("SELECT id, username, display_name, role, feishu_open_id, avatar_url FROM users ORDER BY id").unwrap();
    let users = stmt.query_map([], |row| {
        Ok(User {
            id: row.get(0)?,
            username: row.get(1)?,
            display_name: row.get(2)?,
            role: row.get(3)?,
            feishu_open_id: row.get(4)?,
            avatar_url: row.get(5)?,
        })
    }).unwrap().filter_map(|r| r.ok()).collect();

    let roles = get_all_roles(&db);

    Html(AdminUsersTemplate { current_user, users, roles }.render().unwrap()).into_response()
}

// Sync Feishu organization users with local users
async fn admin_sync_feishu_users(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let config = &state.feishu_config;
    let client = reqwest::Client::new();

    // 1. Get tenant_access_token
    let tenant_resp = client
        .post("https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal")
        .json(&serde_json::json!({
            "app_id": config.app_id,
            "app_secret": config.app_secret
        }))
        .send()
        .await;

    let tenant_resp = match tenant_resp {
        Ok(resp) => resp,
        Err(_) => return Redirect::to("/admin/users?error=feishu_token_failed").into_response(),
    };

    let tenant_data: serde_json::Value = match tenant_resp.json().await {
        Ok(data) => data,
        Err(_) => return Redirect::to("/admin/users?error=feishu_token_parse_failed").into_response(),
    };

    let tenant_access_token = match tenant_data["tenant_access_token"].as_str() {
        Some(token) => token,
        None => return Redirect::to("/admin/users?error=feishu_no_token").into_response(),
    };

    // 2. Get all departments
    let depts_resp = client
        .get("https://open.feishu.cn/open-apis/contact/v3/departments/0/children")
        .header("Authorization", format!("Bearer {}", tenant_access_token))
        .query(&[("page_size", "50")])
        .send()
        .await;

    let depts_resp = match depts_resp {
        Ok(resp) => resp,
        Err(_) => return Redirect::to("/admin/users?error=feishu_depts_failed").into_response(),
    };

    let depts_data: serde_json::Value = match depts_resp.json().await {
        Ok(data) => data,
        Err(_) => return Redirect::to("/admin/users?error=feishu_depts_parse_failed").into_response(),
    };

    let mut feishu_users: Vec<(String, String, Option<String>)> = Vec::new(); // (name, open_id, avatar_url)

    // 3. Get users from each department
    if let Some(items) = depts_data["data"]["items"].as_array() {
        for dept in items {
            let dept_id = match dept["open_department_id"].as_str() {
                Some(id) => id,
                None => continue,
            };

            let users_resp = client
                .get("https://open.feishu.cn/open-apis/contact/v3/users/find_by_department")
                .header("Authorization", format!("Bearer {}", tenant_access_token))
                .query(&[
                    ("department_id", dept_id),
                    ("page_size", "50"),
                    ("user_id_type", "open_id"),
                    ("department_id_type", "open_department_id"),
                ])
                .send()
                .await;

            if let Ok(users_resp) = users_resp {
                if let Ok(users_data) = users_resp.json::<serde_json::Value>().await {
                    if let Some(user_items) = users_data["data"]["items"].as_array() {
                        for user in user_items {
                            if let (Some(name), Some(open_id)) = (
                                user["name"].as_str(),
                                user["open_id"].as_str(),
                            ) {
                                let avatar_url = user["avatar"]["avatar_origin"].as_str().map(|s| s.to_string());
                                feishu_users.push((name.to_string(), open_id.to_string(), avatar_url));
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Update local users with feishu_open_id and avatar_url
    let db = state.db.lock().unwrap();
    let mut updated_count = 0;

    for (name, open_id, avatar_url) in &feishu_users {
        let result = db.execute(
            "UPDATE users SET feishu_open_id = ?, avatar_url = ? WHERE display_name = ? AND feishu_open_id IS NULL",
            (open_id, avatar_url, name),
        );
        if let Ok(count) = result {
            updated_count += count;
        }
    }

    // 5. Update avatar_url for users who already have feishu_open_id
    for (name, open_id, avatar_url) in &feishu_users {
        let result = db.execute(
            "UPDATE users SET avatar_url = ? WHERE feishu_open_id = ? AND avatar_url IS NULL",
            (avatar_url, open_id),
        );
        if let Ok(count) = result {
            updated_count += count;
        }
    }

    println!("Synced {} Feishu users, updated {} local users", feishu_users.len(), updated_count);
    Redirect::to("/admin/users?sync_success=true").into_response()
}

async fn admin_roles_page(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap();
    let roles = get_all_roles(&db);

    Html(AdminRolesTemplate { current_user, roles }.render().unwrap()).into_response()
}

async fn admin_articles_page(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap();
    let mut stmt = db.prepare("SELECT id, title, content, author, feishu_open_id, created_at, updated_at FROM articles ORDER BY updated_at DESC").unwrap();
    let articles: Vec<Article> = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
        ))
    }).unwrap().filter_map(|r| r.ok())
    .map(|(id, title, content, author, feishu_open_id, created_at, updated_at)| {
        let (categories, tags) = get_article_categories(&db, id);
        let summary = generate_summary(&content, 100);
        let author_avatar_url = get_author_avatar(&db, feishu_open_id.as_deref(), &author);
        let images = extract_images_from_content(&content);
        Article { id, title, content, summary, author, author_avatar_url, created_at, updated_at, categories, tags, images }
    }).collect();

    Html(AdminArticlesTemplate { current_user, articles }.render().unwrap()).into_response()
}

async fn admin_categories_page(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap();
    let categories = get_all_categories(&db);

    Html(AdminCategoriesTemplate { current_user, categories }.render().unwrap()).into_response()
}

async fn admin_media_page(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap();

    // Get all media files
    let mut stmt = db.prepare("SELECT id, name, path, size, media_type, uploaded_at FROM media ORDER BY uploaded_at DESC").unwrap();
    let all_media: Vec<(i64, String, String, i64, String, String)> = stmt.query_map([], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        ))
    }).unwrap().filter_map(|r| r.ok()).collect();

    // Separate original images from thumbnails
    // Thumbnail pattern: filename-WIDTHxHEIGHT.ext
    let mut originals: Vec<MediaFile> = Vec::new();
    let mut thumbnails_map: std::collections::HashMap<String, Vec<MediaThumbnail>> = std::collections::HashMap::new();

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
            });
        }
    }

    // Attach thumbnails to their originals
    for original in &mut originals {
        if let Some(thumbnails) = thumbnails_map.get(&original.name) {
            original.thumbnails = thumbnails.clone();
        }
    }

    let total_count = originals.len() as i64;
    let total_size: i64 = originals.iter().map(|m| m.size).sum();

    let total_size_formatted = if total_size < 1024 * 1024 {
        format!("{:.1} MB", total_size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", total_size as f64 / (1024.0 * 1024.0 * 1024.0))
    };

    Html(AdminMediaTemplate {
        current_user,
        media_files: originals,
        total_count,
        total_size_formatted,
    }.render().unwrap()).into_response()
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

    let db = state.db.lock().unwrap();

    // Get media file info
    if let Ok((path, name)) = db.query_row(
        "SELECT path, name FROM media WHERE id = ?",
        [media_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ) {
        // Get all thumbnails for this original file
        let thumbnail_pattern = format!("{}%", name.replace(&['.', 'w', 'e', 'b', 'p'][..], "-"));
        // Actually, let's find thumbnails by checking files that match the pattern
        // Thumbnail format: original_name-WIDTHxHEIGHT.ext
        let base_name = name.trim_end_matches(".webp").trim_end_matches(".jpg").trim_end_matches(".png").trim_end_matches(".gif");

        let mut stmt = db.prepare(
            "SELECT id, path FROM media WHERE name LIKE ? AND id != ?"
        ).unwrap();

        let thumb_pattern = format!("{}%", base_name);
        let thumbnails: Vec<(i64, String)> = stmt.query_map([&thumb_pattern, &media_id.to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        }).unwrap().filter_map(|r| r.ok()).collect();

        // Filter actual thumbnails (contains -WIDTHxHEIGHT pattern)
        let actual_thumbnails: Vec<(i64, String)> = thumbnails.into_iter()
            .filter(|(_, thumb_name)| {
                let is_thumb = thumb_name.contains('-') &&
                    thumb_name.split('-').last()
                        .map(|s| s.contains('x') && s.contains('.'))
                        .unwrap_or(false);
                is_thumb
            })
            .collect();

        // Delete thumbnail physical files
        for (_, thumb_path) in &actual_thumbnails {
            let file_path = format!("static/media/{}", thumb_path);
            let _ = std::fs::remove_file(&file_path);
        }

        // Delete thumbnail database records
        for (thumb_id, _) in &actual_thumbnails {
            let _ = db.execute("DELETE FROM media WHERE id = ?", [thumb_id]);
        }

        // Delete original file
        let file_path = format!("static/media/{}", path);
        let _ = std::fs::remove_file(&file_path);

        // Delete original database record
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
        let content_type = field.content_type().unwrap_or("application/octet-stream").to_string();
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
                .to_string() + ".webp";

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
        let db = state.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO media (path, name, size, media_type, uploaded_at) VALUES (?, ?, ?, ?, ?)",
            (file_path, final_name, final_data.len() as i64, media_type_final, now.to_rfc3339()),
        );
    }

    Redirect::to("/admin/media").into_response()
}

#[derive(Template)]
#[template(path = "admin/settings.html")]
struct AdminSettingsTemplate {
    current_user: Option<User>,
    site_title: String,
}

#[derive(Debug, Deserialize)]
struct SettingsForm {
    site_title: String,
}

async fn admin_settings_page(
    jar: CookieJar,
    State(state): State<AppState>,
) -> Response {
    let current_user = get_current_user(&jar, &state);
    if current_user.is_none() || current_user.as_ref().unwrap().role != "admin" {
        return Redirect::to("/").into_response();
    }

    let db = state.db.lock().unwrap();
    let site_title = get_setting(&db, "site_title").unwrap_or_else(|| "企业知识库".to_string());

    Html(AdminSettingsTemplate { current_user, site_title }.render().unwrap()).into_response()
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

    let db = state.db.lock().unwrap();
    let _ = set_setting(&db, "site_title", &form.site_title);
    Redirect::to("/admin/settings").into_response()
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
    let db = state.db.lock().unwrap();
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

    let db = state.db.lock().unwrap();
    // Don't delete default roles
    let role_name: String = db.query_row("SELECT name FROM roles WHERE id = ?", [role_id], |row| row.get(0)).unwrap_or_default();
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

    let db = state.db.lock().unwrap();
    let role_name: String = db.query_row("SELECT name FROM roles WHERE id = ?", [role_id], |row| row.get(0)).unwrap_or_default();
    let _ = db.execute("UPDATE users SET role_id = ?, role = ? WHERE id = ?", (&role_id, role_name.as_str(), &user_id));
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

    let db = state.db.lock().unwrap();
    let _ = db.execute("DELETE FROM article_categories WHERE category_id IN (SELECT id FROM categories WHERE name = ?)", [&category_name]);
    let _ = db.execute("DELETE FROM categories WHERE name = ?", [&category_name]);
    Redirect::to("/admin/categories").into_response()
}

#[tokio::main]
async fn main() {
    let conn = Connection::open("kb.db").unwrap();

    conn.execute(
        "CREATE TABLE IF NOT EXISTS users (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            username TEXT UNIQUE NOT NULL,
            password_hash TEXT NOT NULL,
            display_name TEXT NOT NULL,
            role TEXT NOT NULL DEFAULT 'user',
            feishu_open_id TEXT UNIQUE,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP
        )",
        [],
    )
    .unwrap();

    // 添加 feishu_open_id 列（如果不存在）
    let _ = conn.execute("ALTER TABLE users ADD COLUMN feishu_open_id TEXT", []);
    let _ = conn.execute("CREATE UNIQUE INDEX IF NOT EXISTS idx_feishu_open_id ON users(feishu_open_id) WHERE feishu_open_id IS NOT NULL", []);

    conn.execute(
        "CREATE TABLE IF NOT EXISTS articles (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            author TEXT,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
        )",
        [],
    )
    .unwrap();

    conn.execute(
        "CREATE TABLE IF NOT EXISTS sessions (
            token TEXT PRIMARY KEY,
            user_id INTEGER NOT NULL,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (user_id) REFERENCES users(id)
        )",
        [],
    )
    .unwrap();

    // Categories and tags tables
    conn.execute(
        "CREATE TABLE IF NOT EXISTS categories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL
        )",
        [],
    ).unwrap();

    conn.execute(
        "CREATE TABLE IF NOT EXISTS tags (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL
        )",
        [],
    ).unwrap();

    conn.execute(
        "CREATE TABLE IF NOT EXISTS article_categories (
            article_id INTEGER,
            category_id INTEGER,
            PRIMARY KEY (article_id, category_id),
            FOREIGN KEY (article_id) REFERENCES articles(id),
            FOREIGN KEY (category_id) REFERENCES categories(id)
        )",
        [],
    ).unwrap();

    conn.execute(
        "CREATE TABLE IF NOT EXISTS article_tags (
            article_id INTEGER,
            tag_id INTEGER,
            PRIMARY KEY (article_id, tag_id),
            FOREIGN KEY (article_id) REFERENCES articles(id),
            FOREIGN KEY (tag_id) REFERENCES tags(id)
        )",
        [],
    ).unwrap();

    // Roles table
    conn.execute(
        "CREATE TABLE IF NOT EXISTS roles (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            description TEXT,
            permissions TEXT
        )",
        [],
    ).unwrap();

    // Media table
    conn.execute(
        "CREATE TABLE IF NOT EXISTS media (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            path TEXT NOT NULL,
            size INTEGER NOT NULL,
            media_type TEXT NOT NULL,
            uploaded_at DATETIME DEFAULT CURRENT_TIMESTAMP
        )",
        [],
    ).unwrap();

    // Add role_id to users if not exists
    let _ = conn.execute("ALTER TABLE users ADD COLUMN role_id INTEGER REFERENCES roles(id)", []);

    // Insert default roles if not exists
    let role_count: i64 = conn.query_row("SELECT COUNT(*) FROM roles", [], |row| row.get(0)).unwrap_or(0);
    if role_count == 0 {
        conn.execute(
            "INSERT INTO roles (name, description, permissions) VALUES (?, ?, ?)",
            ("admin", "系统管理员", "all"),
        ).unwrap();
        conn.execute(
            "INSERT INTO roles (name, description, permissions) VALUES (?, ?, ?)",
            ("editor", "内容编辑", "article:read,article:write,category:read"),
        ).unwrap();
        conn.execute(
            "INSERT INTO roles (name, description, permissions) VALUES (?, ?, ?)",
            ("viewer", "普通用户", "article:read"),
        ).unwrap();

        // Update admin user with role_id
        let admin_role_id: i64 = conn.query_row("SELECT id FROM roles WHERE name = 'admin'", [], |row| row.get(0)).unwrap();
        let _ = conn.execute("UPDATE users SET role_id = ? WHERE role = 'admin'", [admin_role_id]);
        let editor_role_id: i64 = conn.query_row("SELECT id FROM roles WHERE name = 'editor'", [], |row| row.get(0)).unwrap();
        let _ = conn.execute("UPDATE users SET role_id = ? WHERE role = 'user'", [editor_role_id]);
    }

    // Create default admin if not exists
    let admin_exists: bool = conn.query_row(
        "SELECT COUNT(*) FROM users WHERE username = 'admin'",
        [],
        |row| Ok(row.get::<_, i64>(0)? > 0),
    ).unwrap();

    if !admin_exists {
        let password_hash = hash("admin123", DEFAULT_COST).unwrap();
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role) VALUES ('admin', ?, 'Admin', 'admin')",
            [&password_hash],
        ).unwrap();
        println!("Created default admin user (username: admin, password: admin123)");
    }

    // 飞书配置 - 请替换为你的实际配置
    let feishu_config = FeishuConfig {
        app_id: std::env::var("FEISHU_APP_ID").unwrap_or_else(|_| "your_app_id".to_string()),
        app_secret: std::env::var("FEISHU_APP_SECRET").unwrap_or_else(|_| "your_app_secret".to_string()),
        redirect_uri: std::env::var("FEISHU_REDIRECT_URI").unwrap_or_else(|_| "http://localhost:8080/auth/feishu/callback".to_string()),
    };

    let state = AppState {
        db: Arc::new(Mutex::new(conn)),
        feishu_config,
    };

    let app = Router::new()
        .route("/", get(list))
        .route("/article/:id", get(view))
        .route("/new", get(new))
        .route("/article", post(create))
        .route("/edit/:id", get(edit))
        .route("/update/:id", post(update))
        .route("/delete/:id", post(delete))
        .route("/search", get(search))
        .route("/author/:author", get(list_by_author))
        .route("/login", get(login_page).post(login_submit))
        .route("/register", get(register_page).post(register_submit))
        .route("/logout", post(logout))
        .route("/admin", get(admin_dashboard))
        .route("/admin/legacy", get(admin_panel))
        .route("/admin/users", get(admin_users_page))
        .route("/admin/users/sync_feishu", post(admin_sync_feishu_users))
        .route("/admin/roles", get(admin_roles_page))
        .route("/admin/articles", get(admin_articles_page))
        .route("/admin/categories", get(admin_categories_page))
        .route("/admin/settings", get(admin_settings_page).post(admin_update_settings))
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
        .route("/auth/feishu", get(feishu_login))
        .route("/auth/feishu/callback", get(feishu_callback))
        .nest_service("/media", ServeDir::new("static/media"))
        .with_state(state);

    let port = std::env::var("KB_PORT").unwrap_or_else(|_| "8080".to_string());
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", port)).await.unwrap();
    println!("Knowledge base running at http://localhost:{}", port);
    println!("Default admin: username=admin, password=admin123");
    println!("Feishu login: http://localhost:{}/auth/feishu", port);
    axum::serve(listener, app).await.unwrap();
}
